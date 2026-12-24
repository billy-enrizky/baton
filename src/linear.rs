//! A minimal Linear GraphQL client for starting a task from an issue.

use anyhow::{bail, Context, Result};
use serde_json::{json, Value};
use std::path::Path;
use std::time::Duration;

pub const DEFAULT_ENDPOINT: &str = "https://api.linear.app/graphql";
pub const DEFAULT_KEY_ENV: &str = "LINEAR_API_KEY";
const MAX_RESPONSE_BYTES: usize = 1024 * 1024;
const QUERY: &str = "query Issue($id: String!) { issue(id: $id) { identifier title description url state { name type } } }";
const QUERY_ISSUES: &str = "query Issues { viewer { assignedIssues(first: 25, orderBy: updatedAt, filter: { state: { type: { nin: [\"completed\", \"canceled\"] } } }) { nodes { identifier title description url state { name type } } } } }";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinearIssue {
    pub identifier: String,
    pub title: String,
    pub description: String,
    pub url: String,
    pub state_name: String,
    pub state_type: String,
}

impl LinearIssue {
    pub fn prompt(&self) -> String {
        let body = self.description.trim();
        let mut prompt = format!("Work on {}: {}\n", self.identifier, self.title);
        if !body.is_empty() {
            prompt.push('\n');
            prompt.push_str(body);
            prompt.push('\n');
        }
        if !self.url.trim().is_empty() {
            prompt.push('\n');
            prompt.push_str(self.url.trim());
            prompt.push('\n');
        }
        prompt
    }

    pub fn is_settled(&self) -> bool {
        matches!(self.state_type.as_str(), "completed" | "canceled")
    }
}

pub fn fetch_issue(home: &Path, identifier: &str) -> Result<LinearIssue> {
    validate_identifier(identifier)?;
    let (endpoint, key) = request_config(home)?;
    let identifier = identifier.to_string();
    // A blocking request runs on its own thread so it never nests a runtime
    // inside the TUI's async runtime.
    std::thread::spawn(move || fetch_with(&endpoint, &key, &identifier))
        .join()
        .map_err(|_| anyhow::anyhow!("Linear request thread panicked"))?
}

/// The issues assigned to the key's viewer, newest update first. Settled
/// issues are dropped before the picker sees them.
pub fn fetch_issues(home: &Path) -> Result<Vec<LinearIssue>> {
    let (endpoint, key) = request_config(home)?;
    std::thread::spawn(move || fetch_issues_with(&endpoint, &key))
        .join()
        .map_err(|_| anyhow::anyhow!("Linear request thread panicked"))?
}

/// True when a Linear key is available from the environment or a key command,
/// so callers can skip the network when Linear is not set up.
pub fn is_configured(home: &Path) -> bool {
    let config = crate::config::load_config_file_strict(home)
        .ok()
        .flatten()
        .map(|file| file.linear)
        .unwrap_or_default();
    let variable = config.api_key_env.as_deref().unwrap_or(DEFAULT_KEY_ENV);
    if std::env::var(variable).is_ok_and(|value| !value.trim().is_empty()) {
        return true;
    }
    !config.api_key_command.is_empty()
}

fn request_config(home: &Path) -> Result<(String, String)> {
    let config = crate::config::load_config_file_strict(home)?
        .map(|file| file.linear)
        .unwrap_or_default();
    let key = resolve_key(home, &config)?;
    let endpoint = validate_endpoint(config.endpoint.as_deref().unwrap_or(DEFAULT_ENDPOINT))?;
    Ok((endpoint, key))
}

fn resolve_key(home: &Path, config: &crate::config::LinearConfig) -> Result<String> {
    let variable = config.api_key_env.as_deref().unwrap_or(DEFAULT_KEY_ENV);
    if let Ok(value) = std::env::var(variable) {
        if !value.trim().is_empty() {
            return Ok(value);
        }
    }
    if !config.api_key_command.is_empty() {
        return crate::secret_command::run_cached(&config.api_key_command, "linear", variable)
            .with_context(|| "cannot read the Linear API key command");
    }
    let _ = home;
    bail!("Linear API key missing; set {variable} or linear.apiKeyCommand")
}

pub fn validate_endpoint(value: &str) -> Result<String> {
    let url = reqwest::Url::parse(value).context("linear.endpoint is not a URL")?;
    let loopback = url
        .host_str()
        .is_some_and(|host| matches!(host, "localhost" | "127.0.0.1" | "::1"));
    if url.scheme() != "https" && !(url.scheme() == "http" && loopback) {
        bail!("linear.endpoint must use HTTPS, or HTTP on loopback");
    }
    if !url.username().is_empty() || url.password().is_some() {
        bail!("linear.endpoint must not carry credentials");
    }
    Ok(url.to_string())
}

pub fn validate_identifier(value: &str) -> Result<()> {
    let value = value.trim();
    if value.len() > 64 {
        bail!("Linear issue identifier is longer than 64 characters");
    }
    let Some((team, number)) = value.split_once('-') else {
        bail!("Linear issue identifier must look like ENG-123");
    };
    if team.is_empty()
        || !team
            .chars()
            .all(|character| character.is_ascii_alphanumeric())
        || number.is_empty()
        || !number.chars().all(|character| character.is_ascii_digit())
    {
        bail!("Linear issue identifier must look like ENG-123");
    }
    Ok(())
}

fn fetch_with(endpoint: &str, key: &str, identifier: &str) -> Result<LinearIssue> {
    let data = post_graphql(endpoint, key, QUERY, &json!({ "id": identifier }))?;
    let issue = data
        .get("issue")
        .filter(|issue| !issue.is_null())
        .with_context(|| format!("Linear issue {identifier} was not found"))?;
    Ok(issue_from_value(issue))
}

fn fetch_issues_with(endpoint: &str, key: &str) -> Result<Vec<LinearIssue>> {
    let data = post_graphql(endpoint, key, QUERY_ISSUES, &json!({}))?;
    let nodes = data
        .pointer("/viewer/assignedIssues/nodes")
        .and_then(Value::as_array)
        .context("Linear returned no assigned issue list")?;
    Ok(nodes
        .iter()
        .map(issue_from_value)
        .filter(|issue| !issue.identifier.is_empty() && !issue.is_settled())
        .collect())
}

fn post_graphql(endpoint: &str, key: &str, query: &str, variables: &Value) -> Result<Value> {
    let client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(10))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .context("cannot build the Linear client")?;
    let response = client
        .post(endpoint)
        .header("Authorization", key)
        .json(&json!({ "query": query, "variables": variables }))
        .send()
        .context("cannot reach Linear")?;
    let status = response.status();
    let bytes = response
        .bytes()
        .context("cannot read the Linear response")?;
    if bytes.len() > MAX_RESPONSE_BYTES {
        bail!("Linear response is larger than {MAX_RESPONSE_BYTES} bytes");
    }
    let value: Value = serde_json::from_slice(&bytes).context("Linear returned invalid JSON")?;
    if !status.is_success() {
        if status == reqwest::StatusCode::UNAUTHORIZED {
            bail!("Linear rejected the API key (401)");
        }
        bail!("Linear returned HTTP {status}");
    }
    if let Some(message) = value
        .get("errors")
        .and_then(Value::as_array)
        .and_then(|errors| errors.first())
        .and_then(|error| error.get("message"))
        .and_then(Value::as_str)
    {
        bail!("Linear error: {message}");
    }
    value
        .get("data")
        .cloned()
        .context("Linear returned no data")
}

fn issue_from_value(issue: &Value) -> LinearIssue {
    let text = |name: &str| {
        issue
            .get(name)
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string()
    };
    let state = issue.get("state").cloned().unwrap_or(Value::Null);
    LinearIssue {
        identifier: text("identifier"),
        title: text("title"),
        description: text("description"),
        url: text("url"),
        state_name: state
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        state_type: state
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
    }
}

#[cfg(test)]
pub(crate) fn mock_server(status: &str, body: &str) -> (String, std::thread::JoinHandle<String>) {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let status = status.to_string();
    let body = body.to_string();
    let handle = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut request = Vec::new();
        let mut buffer = [0u8; 4096];
        loop {
            let read = stream.read(&mut buffer).unwrap();
            if read == 0 {
                break;
            }
            request.extend_from_slice(&buffer[..read]);
            if let Some(position) = request.windows(4).position(|window| window == b"\r\n\r\n") {
                let headers = String::from_utf8_lossy(&request[..position]).to_string();
                let length = headers
                    .lines()
                    .find_map(|line| {
                        line.split_once(':').and_then(|(name, value)| {
                            name.eq_ignore_ascii_case("content-length")
                                .then(|| value.trim().parse::<usize>().ok())
                                .flatten()
                        })
                    })
                    .unwrap_or(0);
                if request.len() >= position + 4 + length {
                    break;
                }
            }
        }
        let response = format!(
            "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        stream.write_all(response.as_bytes()).unwrap();
        String::from_utf8_lossy(&request).to_string()
    });
    (format!("http://{address}/graphql"), handle)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identifiers_and_endpoints_are_strict() {
        assert!(validate_identifier("ENG-123").is_ok());
        assert!(validate_identifier("eng-1").is_ok());
        assert!(validate_identifier("ENG").is_err());
        assert!(validate_identifier("ENG-12x").is_err());
        assert!(validate_identifier("E-G-1").is_err());
        assert!(validate_endpoint("https://api.linear.app/graphql").is_ok());
        assert!(validate_endpoint("http://127.0.0.1:1/graphql").is_ok());
        assert!(validate_endpoint("http://api.linear.app/graphql").is_err());
        assert!(validate_endpoint("https://user:pass@api.linear.app/graphql").is_err());
    }

    #[test]
    fn fetch_reads_an_issue_and_sends_the_key_once() {
        let (endpoint, server) = mock_server(
            "200 OK",
            r#"{"data":{"issue":{"identifier":"ENG-123","title":"Fix parser","description":"Body text","url":"https://linear.app/x/ENG-123","state":{"name":"In Progress","type":"started"}}}}"#,
        );
        let issue = fetch_with(&endpoint, "test-key", "ENG-123").unwrap();
        assert_eq!(issue.identifier, "ENG-123");
        assert_eq!(issue.title, "Fix parser");
        assert_eq!(issue.state_type, "started");
        assert!(!issue.is_settled());
        assert!(issue.prompt().contains("Work on ENG-123: Fix parser"));
        assert!(issue.prompt().contains("Body text"));
        let request = server.join().unwrap();
        assert!(request.starts_with("POST /graphql"));
        assert!(request
            .to_ascii_lowercase()
            .contains("authorization: test-key"));
        assert!(request.contains("ENG-123"));
    }

    #[test]
    fn fetch_list_reads_open_assigned_issues_and_drops_settled_ones() {
        let (endpoint, server) = mock_server(
            "200 OK",
            r#"{"data":{"viewer":{"assignedIssues":{"nodes":[
                {"identifier":"ENG-123","title":"Fix parser","description":"Body","url":"https://linear.app/x/ENG-123","state":{"name":"In Progress","type":"started"}},
                {"identifier":"ENG-124","title":"Already done","description":"","url":"https://linear.app/x/ENG-124","state":{"name":"Done","type":"completed"}},
                {"identifier":"ENG-125","title":"Write tests","description":"","url":"https://linear.app/x/ENG-125","state":{"name":"Todo","type":"unstarted"}}
            ]}}}}"#,
        );
        let issues = fetch_issues_with(&endpoint, "list-key").unwrap();
        assert_eq!(
            issues
                .iter()
                .map(|issue| issue.identifier.as_str())
                .collect::<Vec<_>>(),
            vec!["ENG-123", "ENG-125"]
        );
        let request = server.join().unwrap();
        assert!(request.contains("assignedIssues"));
        assert!(request
            .to_ascii_lowercase()
            .contains("authorization: list-key"));
    }

    #[test]
    fn fetch_list_reports_a_missing_viewer() {
        let (endpoint, server) = mock_server("200 OK", r#"{"data":{"viewer":null}}"#);
        let error = fetch_issues_with(&endpoint, "test-key")
            .unwrap_err()
            .to_string();
        assert!(error.contains("no assigned issue list"), "{error}");
        server.join().unwrap();
    }

    #[test]
    fn fetch_reports_auth_missing_and_graphql_errors() {
        let (endpoint, server) = mock_server("401 Unauthorized", "{}");
        let error = fetch_with(&endpoint, "bad", "ENG-1").unwrap_err();
        assert!(error.to_string().contains("401"), "{error}");
        server.join().unwrap();

        let (endpoint, server) = mock_server("200 OK", r#"{"data":{"issue":null}}"#);
        let error = fetch_with(&endpoint, "key", "ENG-1").unwrap_err();
        assert!(error.to_string().contains("not found"), "{error}");
        server.join().unwrap();

        let (endpoint, server) = mock_server("200 OK", r#"{"errors":[{"message":"bad query"}]}"#);
        let error = fetch_with(&endpoint, "key", "ENG-1").unwrap_err();
        assert!(error.to_string().contains("bad query"), "{error}");
        server.join().unwrap();
    }

    #[test]
    fn a_missing_key_is_named() {
        let home = tempfile::tempdir().unwrap();
        std::env::remove_var("BATON_TEST_LINEAR_MISSING");
        let config = crate::config::LinearConfig {
            api_key_env: Some("BATON_TEST_LINEAR_MISSING".into()),
            ..Default::default()
        };
        let error = resolve_key(home.path(), &config).unwrap_err();
        assert!(
            error.to_string().contains("BATON_TEST_LINEAR_MISSING"),
            "{error}"
        );
    }
}
