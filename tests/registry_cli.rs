use std::io::{Read, Write};
use std::net::TcpListener;
use std::process::Command;
use std::thread;

const FIXTURE: &str = r#"{
  "agents": [
    {
      "id": "alpha-acp",
      "name": "Alpha",
      "version": "1.2.3",
      "description": "An alpha agent",
      "distribution": { "npx": { "package": "alpha@1.2.3", "args": ["--acp"] } }
    },
    {
      "id": "binary-only",
      "name": "Binary",
      "version": "2.0.0",
      "distribution": { "binary": { "darwin-aarch64": { "archive": "https://example.com/x.tar.gz" } } }
    }
  ]
}"#;

fn serve_once(body: &'static str) -> (String, thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let handle = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut request = [0u8; 1024];
        let _ = stream.read(&mut request);
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\nContent-Type: application/json\r\n\r\n{}",
            body.len(),
            body
        );
        let _ = stream.write_all(response.as_bytes());
    });
    (format!("http://{address}/registry.json"), handle)
}

#[test]
fn registry_json_reports_importable_and_binary_agents() {
    let (url, server) = serve_once(FIXTURE);
    let output = Command::new(env!("CARGO_BIN_EXE_baton"))
        .args(["registry", "--json", "--url", &url])
        .output()
        .unwrap();
    server.join().unwrap();
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value["schema_version"], 1);
    assert_eq!(value["registry"]["agents"], 2);
    assert_eq!(value["registry"]["skipped"], 0);
    assert_eq!(value["matches"], 2);
    let agents = value["agents"].as_array().unwrap();
    let alpha = agents
        .iter()
        .find(|agent| agent["id"] == "alpha-acp")
        .unwrap();
    assert_eq!(alpha["importable"], true);
    assert_eq!(alpha["distribution"], "npx");
    assert_eq!(alpha["command"], "npx");
    assert_eq!(alpha["args"][0], "-y");
    assert_eq!(alpha["args"][1], "alpha@1.2.3");
    assert_eq!(alpha["args"][2], "--acp");
    let binary = agents
        .iter()
        .find(|agent| agent["id"] == "binary-only")
        .unwrap();
    assert_eq!(binary["importable"], false);
    assert!(binary["problem"]
        .as_str()
        .unwrap()
        .contains("binary install is not supported"));
}

#[test]
fn registry_plain_search_filters_and_previews_the_command() {
    let (url, server) = serve_once(FIXTURE);
    let output = Command::new(env!("CARGO_BIN_EXE_baton"))
        .args(["registry", "alpha", "--url", &url])
        .output()
        .unwrap();
    server.join().unwrap();
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(
        stdout.contains("ACP Registry: 2 agents, 0 skipped"),
        "{stdout}"
    );
    assert!(stdout.contains("alpha-acp"), "{stdout}");
    assert!(stdout.contains("npx -y alpha@1.2.3 --acp"), "{stdout}");
    assert!(!stdout.contains("binary-only"), "{stdout}");
}

#[test]
fn registry_refuses_a_remote_http_url_without_fetching_it() {
    let output = Command::new(env!("CARGO_BIN_EXE_baton"))
        .args(["registry", "--url", "http://example.com/registry.json"])
        .output()
        .unwrap();
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("registry URL must use https"),
        "stderr: {stderr}"
    );
}
