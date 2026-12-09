//! End-to-end OAuth resource-server proof for `baton mcp --http`.

use base64::Engine;
use jsonwebtoken::{encode, Algorithm, EncodingKey, Header};
use rand::rngs::OsRng;
use rsa::pkcs1::EncodeRsaPrivateKey;
use rsa::traits::PublicKeyParts;
use rsa::RsaPrivateKey;
use serde_json::{json, Value};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

struct Issuer {
    port: u16,
    key: RsaPrivateKey,
    kid: String,
}

impl Issuer {
    fn start() -> Arc<Self> {
        let mut rng = OsRng;
        let key = RsaPrivateKey::new(&mut rng, 2048).unwrap();
        let engine = base64::engine::general_purpose::URL_SAFE_NO_PAD;
        let jwk = json!({
            "kty": "RSA",
            "kid": "integration-key",
            "alg": "RS256",
            "use": "sig",
            "n": engine.encode(key.n().to_bytes_be()),
            "e": engine.encode(key.e().to_bytes_be()),
        });
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let issuer = Arc::new(Self {
            port,
            key,
            kid: "integration-key".into(),
        });
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { break };
                let mut buffer = [0u8; 4096];
                let read = stream.read(&mut buffer).unwrap_or(0);
                let request = String::from_utf8_lossy(&buffer[..read]).to_string();
                let path = request.split_whitespace().nth(1).unwrap_or("");
                let body = if path.starts_with("/.well-known/oauth-authorization-server") {
                    json!({
                        "issuer": format!("http://127.0.0.1:{port}"),
                        "jwks_uri": format!("http://127.0.0.1:{port}/jwks.json"),
                    })
                    .to_string()
                } else if path == "/jwks.json" {
                    json!({"keys": [jwk]}).to_string()
                } else {
                    "{}".to_string()
                };
                let _ = write!(
                    stream,
                    "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
            }
        });
        issuer
    }

    fn token(&self, scope: &str, audience: &str, exp_offset: i64) -> String {
        let der = self.key.to_pkcs1_der().unwrap();
        let encoding = EncodingKey::from_rsa_der(der.as_bytes());
        let mut header = Header::new(Algorithm::RS256);
        header.kid = Some(self.kid.clone());
        encode(
            &header,
            &json!({
                "sub": "integration-user",
                "iss": format!("http://127.0.0.1:{}", self.port),
                "aud": audience,
                "exp": chrono::Utc::now().timestamp() + exp_offset,
                "scope": scope,
            }),
            &encoding,
        )
        .unwrap()
    }
}

fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

fn http(
    port: u16,
    method: &str,
    path: &str,
    token: Option<&str>,
    session: Option<&str>,
    body: Option<Value>,
) -> (u16, Option<String>, Value) {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    let payload = body.map(|value| value.to_string()).unwrap_or_default();
    let mut request = format!(
        "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n",
        payload.len()
    );
    if let Some(token) = token {
        request.push_str(&format!("Authorization: Bearer {token}\r\n"));
    }
    if let Some(session) = session {
        request.push_str(&format!("Mcp-Session-Id: {session}\r\n"));
    }
    request.push_str("\r\n");
    request.push_str(&payload);
    stream.write_all(request.as_bytes()).unwrap();
    let mut response = Vec::new();
    stream.read_to_end(&mut response).unwrap();
    let text = String::from_utf8_lossy(&response).to_string();
    let status = text
        .split_whitespace()
        .nth(1)
        .and_then(|value| value.parse().ok())
        .unwrap_or(0);
    let challenge = text
        .lines()
        .find(|line| line.to_ascii_lowercase().starts_with("www-authenticate:"))
        .map(str::to_string);
    let body = text
        .split("\r\n\r\n")
        .nth(1)
        .and_then(|body| serde_json::from_str(body).ok())
        .unwrap_or(Value::Null);
    (status, challenge, body)
}

fn wait_for_health(port: u16, child: &mut Child) -> bool {
    let deadline = Instant::now() + Duration::from_secs(15);
    while Instant::now() < deadline {
        if let Ok((status, _, _)) =
            std::panic::catch_unwind(|| http(port, "GET", "/health", None, None, None))
        {
            if status == 200 {
                return true;
            }
        }
        if let Ok(Some(status)) = child.try_wait() {
            panic!("baton mcp exited early with {status}");
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    false
}

#[test]
fn oauth_discovery_and_scoped_tokens_work_over_the_real_cli() {
    let issuer = Issuer::start();
    let second_issuer = Issuer::start();
    let port = free_port();
    let resource = format!("http://127.0.0.1:{port}/mcp");
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let binary = std::env::var("BATON_TEST_BINARY")
        .unwrap_or_else(|_| env!("CARGO_BIN_EXE_baton").to_string());
    let mut child = Command::new(binary)
        .args([
            "mcp",
            "--http",
            &format!("127.0.0.1:{port}"),
            "--oauth-issuer",
            &format!("http://127.0.0.1:{}", issuer.port),
            "--oauth-issuer",
            &format!("http://127.0.0.1:{}", second_issuer.port),
            "--oauth-resource",
            &resource,
        ])
        .current_dir(project.path())
        .env("BATON_HOME", home.path())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let started = wait_for_health(port, &mut child);
    if !started {
        let _ = child.kill();
        panic!("baton mcp did not answer /health");
    }
    let read = issuer.token("read", &resource, 300);
    let operate = issuer.token("operate", &resource, 300);
    let second_read = second_issuer.token("read", &resource, 300);

    let (status, _, discovery) = http(
        port,
        "GET",
        "/.well-known/oauth-protected-resource",
        None,
        None,
        None,
    );
    assert_eq!(status, 200);
    assert_eq!(discovery["resource"], resource.as_str());
    let servers = discovery["authorization_servers"].as_array().unwrap();
    assert_eq!(servers.len(), 2);
    assert_eq!(
        servers[0],
        json!(format!("http://127.0.0.1:{}", issuer.port))
    );
    assert_eq!(
        servers[1],
        json!(format!("http://127.0.0.1:{}", second_issuer.port))
    );

    let (status, challenge, _) = http(
        port,
        "POST",
        "/mcp",
        Some("not-a-token"),
        None,
        Some(json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{}})),
    );
    assert_eq!(status, 401);
    let challenge = challenge.expect("401 carries a challenge");
    assert!(challenge.contains("resource_metadata="), "{challenge}");

    let (status, _, initialize) = http(
        port,
        "POST",
        "/mcp",
        Some(&read),
        None,
        Some(json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{}})),
    );
    assert_eq!(status, 200, "{initialize}");
    assert_eq!(initialize["result"]["serverInfo"]["name"], "baton");
    let (status, _, second_initialize) = http(
        port,
        "POST",
        "/mcp",
        Some(&second_read),
        None,
        Some(json!({"jsonrpc":"2.0","id":10,"method":"initialize","params":{}})),
    );
    assert_eq!(
        status, 200,
        "a token from the second issuer was refused: {second_initialize}"
    );
    let session = initialize_session(port, &read);
    let (status, _, tools) = http(
        port,
        "POST",
        "/mcp",
        Some(&read),
        Some(&session),
        Some(json!({"jsonrpc":"2.0","id":2,"method":"tools/list"})),
    );
    assert_eq!(status, 200);
    let names: Vec<&str> = tools["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|tool| tool["name"].as_str())
        .collect();
    assert!(!names.contains(&"baton_fork"), "{names:?}");

    let operate_session = initialize_session(port, &operate);
    let (status, _, tools) = http(
        port,
        "POST",
        "/mcp",
        Some(&operate),
        Some(&operate_session),
        Some(json!({"jsonrpc":"2.0","id":3,"method":"tools/list"})),
    );
    assert_eq!(status, 200);
    let names: Vec<&str> = tools["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|tool| tool["name"].as_str())
        .collect();
    assert!(names.contains(&"baton_fork"), "{names:?}");

    let wrong_audience = issuer.token("read", "https://other.example/mcp", 300);
    let (status, _, _) = http(
        port,
        "POST",
        "/mcp",
        Some(&wrong_audience),
        None,
        Some(json!({"jsonrpc":"2.0","id":4,"method":"initialize","params":{}})),
    );
    assert_eq!(status, 401);
    let expired = issuer.token("read", &resource, -300);
    let (status, _, _) = http(
        port,
        "POST",
        "/mcp",
        Some(&expired),
        None,
        Some(json!({"jsonrpc":"2.0","id":5,"method":"initialize","params":{}})),
    );
    assert_eq!(status, 401);

    let _ = child.kill();
    let _ = child.wait();
}

fn initialize_session(port: u16, token: &str) -> String {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    let payload = json!({"jsonrpc":"2.0","id":10,"method":"initialize","params":{}}).to_string();
    let request = format!(
        "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\nContent-Type: application/json\r\nAuthorization: Bearer {token}\r\nContent-Length: {}\r\n\r\n{}",
        payload.len(),
        payload
    );
    stream.write_all(request.as_bytes()).unwrap();
    let mut response = Vec::new();
    stream.read_to_end(&mut response).unwrap();
    let text = String::from_utf8_lossy(&response);
    text.lines()
        .find_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.eq_ignore_ascii_case("mcp-session-id")
                .then(|| value.trim().to_string())
        })
        .expect("initialize returns a session id")
}
