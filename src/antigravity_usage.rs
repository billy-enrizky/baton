use anyhow::{Context, Result};
use serde::Deserialize;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use crate::types::{NamedRateLimitWindow, RateLimitInfo};

const USAGE_TIMEOUT: Duration = Duration::from_secs(20);
const MAX_OUTPUT_BYTES: usize = 256 * 1024;
const UPDATE_MESSAGE: &str =
    "Antigravity 1.5.22 or newer is required to read limits; run `agy update`";
const SIGN_IN_MESSAGE: &str = "sign in with a Google account to read Antigravity limits";

#[derive(Debug, Clone)]
pub struct AntigravityUsageProbe {
    argv: Vec<std::ffi::OsString>,
    profile_dir: PathBuf,
}

impl AntigravityUsageProbe {
    pub fn new(command: PathBuf, profile_dir: PathBuf) -> Self {
        Self::new_with_argv(vec![command.into_os_string()], profile_dir)
    }

    /// The probe runs the configured program and its leading arguments, then
    /// appends `usage --json`, so a wrapper override reaches the usage read.
    pub fn new_with_argv(argv: Vec<std::ffi::OsString>, profile_dir: PathBuf) -> Self {
        Self { argv, profile_dir }
    }

    /// Reads account quota through `agy usage --json`. API-key billing has no
    /// account quota, so it returns no snapshot instead of guessing.
    pub async fn read(&self, auth_env: &[(String, String)]) -> Result<Option<RateLimitInfo>> {
        if auth_env
            .iter()
            .any(|(key, _)| key == "GEMINI_API_KEY" || key == "GOOGLE_API_KEY")
        {
            return Ok(None);
        }
        let usage_home = self.profile_dir.join("usage-home");
        prepare_usage_home(&self.profile_dir, &usage_home).await?;
        let (program, leading) = self
            .argv
            .split_first()
            .ok_or_else(|| anyhow::anyhow!("Antigravity usage probe has no command"))?;
        let mut command = tokio::process::Command::new(program);
        command.args(leading);
        command.args(["usage", "--json"]);
        command.current_dir(&usage_home);
        command.env("HOME", &usage_home);
        command.env("USERPROFILE", &usage_home);
        command.env(
            "SSH_CONNECTION",
            std::env::var("SSH_CONNECTION").unwrap_or_else(|_| "127.0.0.1 0 127.0.0.1 0".into()),
        );
        command.env("AGY_ACP_FORCE_FILE_STORAGE", "1");
        command.env("AGY_CLI_DISABLE_AUTO_UPDATE", "true");
        for key in [
            "GEMINI_API_KEY",
            "GOOGLE_API_KEY",
            "GOOGLE_APPLICATION_CREDENTIALS",
            "GOOGLE_CLOUD_PROJECT",
            "GOOGLE_CLOUD_LOCATION",
            "GOOGLE_CLOUD_QUOTA_PROJECT",
            "GOOGLE_GENAI_USE_VERTEXAI",
            "GCLOUD_PROJECT",
            "CLOUDSDK_CORE_PROJECT",
            "AGY_ACP_CCPA_PROJECT",
            "AGY_ACP_ENABLE_OAUTH",
            "GEMINI_HOME",
            "BROWSER",
            "PYTHONUNBUFFERED",
            "ELECTRON_RUN_AS_NODE",
            "CHROME_CRASHPAD_PIPE_NAME",
        ] {
            command.env_remove(key);
        }
        command
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        crate::windows_path::bound_windows_child_path_tokio(&mut command);
        let output = tokio::time::timeout(USAGE_TIMEOUT, command.output())
            .await
            .map_err(|_| anyhow::anyhow!("Antigravity usage read timed out"))?
            .with_context(|| {
                format!(
                    "cannot run {} usage",
                    self.argv
                        .first()
                        .map(|program| program.to_string_lossy().into_owned())
                        .unwrap_or_default()
                )
            })?;
        if output.stdout.len() > MAX_OUTPUT_BYTES || output.stderr.len() > MAX_OUTPUT_BYTES {
            anyhow::bail!("Antigravity usage output exceeded the 256 KiB limit");
        }
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        if output.status.success() {
            return parse_usage(stdout.trim()).map(Some);
        }
        if stderr.to_ascii_lowercase().contains("please sign in") {
            anyhow::bail!(SIGN_IN_MESSAGE);
        }
        if stderr.contains("unexpected argument \"usage\"") {
            anyhow::bail!(UPDATE_MESSAGE);
        }
        anyhow::bail!(
            "Antigravity usage exited with {}",
            output
                .status
                .code()
                .map_or_else(|| "a signal".to_string(), |code| code.to_string())
        )
    }
}

async fn prepare_usage_home(profile_dir: &Path, usage_home: &Path) -> Result<()> {
    let source = profile_dir
        .join("antigravity-acp")
        .join("antigravity-oauth-token");
    let token = usage_home
        .join(".gemini")
        .join("antigravity-cli")
        .join("antigravity-oauth-token");
    let parent = token
        .parent()
        .ok_or_else(|| anyhow::anyhow!("Antigravity usage token has no parent"))?;
    tokio::fs::create_dir_all(parent)
        .await
        .context("create Antigravity usage profile")?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        for directory in [usage_home, parent] {
            tokio::fs::set_permissions(directory, std::fs::Permissions::from_mode(0o700))
                .await
                .context("protect Antigravity usage profile")?;
        }
    }
    match tokio::fs::metadata(&source).await {
        Ok(metadata) if metadata.is_file() => {
            tokio::fs::copy(&source, &token)
                .await
                .context("copy Antigravity usage credential")?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                tokio::fs::set_permissions(&token, std::fs::Permissions::from_mode(0o600))
                    .await
                    .context("protect Antigravity usage credential")?;
            }
            Ok(())
        }
        Ok(_) => {
            let _ = tokio::fs::remove_file(&token).await;
            anyhow::bail!(SIGN_IN_MESSAGE)
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            let _ = tokio::fs::remove_file(&token).await;
            anyhow::bail!(SIGN_IN_MESSAGE)
        }
        Err(error) => Err(error).context("read Antigravity usage credential"),
    }
}

#[derive(Debug, Deserialize)]
struct UsageOutput {
    status: String,
    command: UsageCommand,
}

#[derive(Debug, Deserialize)]
struct UsageCommand {
    #[allow(dead_code)]
    name: Option<String>,
    data: UsageData,
}

#[derive(Debug, Deserialize)]
struct UsageData {
    groups: Vec<UsageGroup>,
}

#[derive(Debug, Deserialize)]
struct UsageGroup {
    name: Option<String>,
    buckets: Option<Vec<UsageBucket>>,
}

#[derive(Debug, Deserialize)]
struct UsageBucket {
    id: String,
    name: Option<String>,
    window: Option<String>,
    remaining_fraction: Option<f64>,
    reset_time: Option<String>,
}

fn parse_usage(stdout: &str) -> Result<RateLimitInfo> {
    let output: UsageOutput =
        serde_json::from_str(stdout).context("parse Antigravity usage payload")?;
    if output.status != "SUCCESS" {
        anyhow::bail!("Antigravity usage status was {}", output.status);
    }
    let mut windows = Vec::new();
    for group in output.command.data.groups {
        let group_name = crate::sanitize::sanitize_single_line(
            group.name.as_deref().unwrap_or("Antigravity").trim(),
        );
        for bucket in group.buckets.unwrap_or_default() {
            let Some(fraction) = bucket.remaining_fraction.filter(|value| value.is_finite()) else {
                continue;
            };
            let (kind, length, minutes) = match bucket.window.as_deref().unwrap_or("") {
                "5h" => ("session", "5-hour", Some(300)),
                "weekly" => ("weekly", "Weekly", Some(10_080)),
                other => (other, bucket.name.as_deref().unwrap_or("Quota"), None),
            };
            let window_name = if matches!(length, "5-hour" | "Weekly") {
                length.to_string()
            } else {
                crate::sanitize::sanitize_single_line(
                    bucket.name.as_deref().unwrap_or(length).trim(),
                )
            };
            let mut label = format!("{group_name} {window_name}");
            label = label.chars().take(80).collect();
            let resets_at = bucket
                .reset_time
                .as_deref()
                .and_then(|value| chrono::DateTime::parse_from_rfc3339(value).ok())
                .map(|value| value.timestamp())
                .filter(|value| *value > 0);
            windows.push(NamedRateLimitWindow {
                id: bucket.id,
                label,
                kind: kind.to_string(),
                used_percent: ((1.0 - fraction) * 100.0).round().clamp(0.0, 100.0) as i64,
                window_duration_mins: minutes,
                resets_at,
            });
        }
    }
    if windows.is_empty() {
        anyhow::bail!("Antigravity did not return usable quota information");
    }
    Ok(RateLimitInfo {
        plan_type: Some("subscription".into()),
        primary: None,
        secondary: None,
        credits_balance: None,
        credits_unlimited: false,
        windows,
        spend: None,
        local_usage: None,
        reset_credits: None,
        reported_at: chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    const USAGE: &str = r#"{
      "status": "SUCCESS",
      "command": {
        "name": "usage",
        "data": {
          "groups": [
            {
              "name": "Gemini",
              "buckets": [
                {"id":"gemini-5h","window":"5h","remaining_fraction":0.9,"reset_time":"2026-12-03T20:00:00Z"},
                {"id":"gemini-weekly","window":"weekly","remaining_fraction":0.25,"reset_time":"1970-01-01T00:00:00Z"}
              ]
            },
            {
              "name": "Claude & GPT",
              "buckets": [
                {"id":"3p-weekly","window":"weekly","remaining_fraction":0.4}
              ]
            }
          ]
        }
      }
    }"#;

    #[test]
    fn parses_grouped_windows_and_ignores_the_epoch_reset() {
        let info = parse_usage(USAGE).unwrap();
        assert_eq!(info.plan_type.as_deref(), Some("subscription"));
        assert_eq!(info.windows.len(), 3);
        assert_eq!(info.windows[0].label, "Gemini 5-hour");
        assert_eq!(info.windows[0].used_percent, 10);
        assert_eq!(info.windows[0].window_duration_mins, Some(300));
        assert_eq!(info.windows[0].resets_at, Some(1_796_328_000));
        assert_eq!(info.windows[1].used_percent, 75);
        assert_eq!(info.windows[1].resets_at, None);
        assert_eq!(info.windows[2].label, "Claude & GPT Weekly");
        assert_eq!(info.windows[2].used_percent, 60);
    }

    #[test]
    fn an_api_key_has_no_account_quota() {
        let probe = AntigravityUsageProbe::new(
            PathBuf::from("/missing/agy"),
            PathBuf::from("/missing/profile"),
        );
        let rt = tokio::runtime::Runtime::new().unwrap();
        let result = rt
            .block_on(probe.read(&[("GEMINI_API_KEY".into(), "secret".into())]))
            .unwrap();
        assert!(result.is_none());
    }

    #[cfg(unix)]
    #[test]
    fn command_output_reaches_the_parser_and_an_old_cli_is_named() {
        use std::os::unix::fs::PermissionsExt;

        let root = tempfile::tempdir().unwrap();
        let profile = root.path().join("profile");
        fs::create_dir_all(profile.join("antigravity-acp")).unwrap();
        fs::write(
            profile.join("antigravity-acp/antigravity-oauth-token"),
            "token",
        )
        .unwrap();
        let script = root.path().join("agy");
        // Write beside the target and rename, so exec never races an open
        // writer and fails with ETXTBSY under a loaded runner.
        let staged = root.path().join("agy.new");
        fs::write(&staged, format!("#!/bin/sh\ncat <<'JSON'\n{USAGE}\nJSON\n")).unwrap();
        fs::set_permissions(&staged, fs::Permissions::from_mode(0o755)).unwrap();
        fs::rename(&staged, &script).unwrap();
        let probe = AntigravityUsageProbe::new(script.clone(), profile.clone());
        let rt = tokio::runtime::Runtime::new().unwrap();
        let info = rt.block_on(probe.read(&[])).unwrap().unwrap();
        assert_eq!(info.windows.len(), 3);

        let staged = root.path().join("agy.new");
        fs::write(
            &staged,
            "#!/bin/sh\necho 'Error: unexpected argument \"usage\".' >&2\nexit 2\n",
        )
        .unwrap();
        fs::set_permissions(&staged, fs::Permissions::from_mode(0o755)).unwrap();
        fs::rename(&staged, &script).unwrap();
        let error = rt.block_on(probe.read(&[])).unwrap_err().to_string();
        assert!(error.contains("1.5.22"), "{error}");
    }

    #[cfg(unix)]
    #[test]
    fn leading_arguments_reach_the_usage_command() {
        use std::os::unix::fs::PermissionsExt;

        let root = tempfile::tempdir().unwrap();
        let profile = root.path().join("profile");
        fs::create_dir_all(profile.join("antigravity-acp")).unwrap();
        fs::write(
            profile.join("antigravity-acp/antigravity-oauth-token"),
            "token",
        )
        .unwrap();
        let script = root.path().join("wrapper");
        let staged = root.path().join("wrapper.new");
        fs::write(
            &staged,
            format!("#!/bin/sh\n[ \"$1\" = lead ] || exit 9\ncat <<'JSON'\n{USAGE}\nJSON\n"),
        )
        .unwrap();
        fs::set_permissions(&staged, fs::Permissions::from_mode(0o755)).unwrap();
        fs::rename(&staged, &script).unwrap();
        let probe = AntigravityUsageProbe::new_with_argv(
            vec![script.into_os_string(), "lead".into()],
            profile,
        );
        let rt = tokio::runtime::Runtime::new().unwrap();
        let info = rt.block_on(probe.read(&[])).unwrap().unwrap();
        assert_eq!(info.windows.len(), 3);
    }
}
