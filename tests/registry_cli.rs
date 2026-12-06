use sha2::{Digest, Sha256};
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
      "distribution": { "binary": { "darwin-aarch64": { "archive": "https://example.com/x.tar.gz", "cmd": "./agent", "sha256": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa" } } }
    }
  ]
}"#;

fn serve_once(body: &'static str) -> (String, thread::JoinHandle<()>) {
    serve_bytes_once(
        body.as_bytes().to_vec(),
        "application/json",
        "registry.json",
    )
}

fn serve_bytes_once(
    body: Vec<u8>,
    content_type: &'static str,
    name: &'static str,
) -> (String, thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let handle = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut request = [0u8; 1024];
        let _ = stream.read(&mut request);
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\nContent-Type: {content_type}\r\n\r\n",
            body.len()
        );
        let _ = stream.write_all(response.as_bytes());
        let _ = stream.write_all(&body);
    });
    (format!("http://{address}/{name}"), handle)
}

fn tar_gz(entries: &[(&str, &[u8], u32)]) -> Vec<u8> {
    let mut builder = tar::Builder::new(Vec::new());
    for (path, data, mode) in entries {
        let mut header = tar::Header::new_gnu();
        header.set_size(data.len() as u64);
        header.set_mode(*mode);
        header.set_cksum();
        builder.append_data(&mut header, path, *data).unwrap();
    }
    let tar = builder.into_inner().unwrap();
    let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    encoder.write_all(&tar).unwrap();
    encoder.finish().unwrap()
}

fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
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
        .contains("binary agents need the installer"));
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

#[test]
fn registry_install_adds_a_verified_binary_agent() {
    let target = baton::acp_registry::current_platform_target().unwrap();
    let archive = tar_gz(&[
        ("bin/agent", b"#!/bin/sh\necho installed\n", 0o644),
        ("README", b"installed by baton", 0o644),
    ]);
    let sha = sha256_hex(&archive);
    let (archive_url, archive_server) =
        serve_bytes_once(archive, "application/gzip", "agent.tar.gz");
    let registry = format!(
        r#"{{"agents":[{{"id":"binary-agent","name":"Binary Agent","version":"1.0.0","distribution":{{"binary":{{"{target}":{{"archive":"{archive_url}","cmd":"bin/agent","args":["--acp"],"env":{{"TOKEN":"value"}},"sha256":"{sha}"}}}}}}}}]}}"#
    );
    let (registry_url, registry_server) =
        serve_bytes_once(registry.into_bytes(), "application/json", "registry.json");
    let home = tempfile::tempdir().unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_baton"))
        .env("BATON_HOME", home.path())
        .args([
            "registry",
            "--install",
            "binary-agent",
            "--json",
            "--url",
            &registry_url,
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    registry_server.join().unwrap();
    archive_server.join().unwrap();
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value["action"], "install");
    assert_eq!(value["configured_agent"], "binary-agent");
    assert_eq!(value["target"], target);
    assert_eq!(value["args"], serde_json::json!(["--acp"]));
    assert_eq!(value["env"]["TOKEN"], "value");
    assert_eq!(value["restart_required"], true);
    let program = value["program"].as_str().unwrap();
    assert!(std::path::Path::new(program).is_file());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(program).unwrap().permissions().mode();
        assert_ne!(mode & 0o111, 0);
    }
    let config: serde_json::Value =
        serde_json::from_slice(&std::fs::read(home.path().join("config.json")).unwrap()).unwrap();
    assert_eq!(config["agents"]["binary-agent"]["command"], program);
    assert_eq!(config["agents"]["binary-agent"]["args"][0], "--acp");
    assert_eq!(config["agents"]["binary-agent"]["env"]["TOKEN"], "value");
}

#[test]
fn registry_install_refuses_npx_unknown_and_sha_less_agents() {
    let (url, server) = serve_once(FIXTURE);
    let output = Command::new(env!("CARGO_BIN_EXE_baton"))
        .args(["registry", "--install", "alpha-acp", "--url", &url])
        .output()
        .unwrap();
    server.join().unwrap();
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("npx or uvx"), "stderr: {stderr}");

    let (url, server) = serve_once(FIXTURE);
    let output = Command::new(env!("CARGO_BIN_EXE_baton"))
        .args(["registry", "--install", "missing-agent", "--url", &url])
        .output()
        .unwrap();
    server.join().unwrap();
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("no agent with id"), "stderr: {stderr}");

    let target = baton::acp_registry::current_platform_target().unwrap();
    let registry = format!(
        r#"{{"agents":[{{"id":"binary-agent","name":"Binary Agent","version":"1.0.0","distribution":{{"binary":{{"{target}":{{"archive":"https://example.com/agent.tar.gz","cmd":"bin/agent"}}}}}}}}]}}"#
    );
    let (url, server) =
        serve_bytes_once(registry.into_bytes(), "application/json", "registry.json");
    let output = Command::new(env!("CARGO_BIN_EXE_baton"))
        .args(["registry", "--install", "binary-agent", "--url", &url])
        .output()
        .unwrap();
    server.join().unwrap();
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("no sha256"), "stderr: {stderr}");
}
