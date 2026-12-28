//! Local OpenCode token and cost totals.
//!
//! OpenCode exposes no account quota, but `opencode stats` prints local totals
//! for every session it has recorded. The probe runs that command with the
//! same auth environment as a turn, bounds its output, and maps the table to a
//! `RateLimitInfo` with local usage.

use anyhow::{Context, Result};
use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;

use crate::types::{LocalUsage, RateLimitInfo};

const STATS_TIMEOUT: Duration = Duration::from_secs(20);
const MAX_OUTPUT_BYTES: usize = 256 * 1024;

#[derive(Debug, Clone)]
pub struct OpenCodeUsageProbe {
    argv: Vec<std::ffi::OsString>,
}

impl OpenCodeUsageProbe {
    pub fn new(command: PathBuf) -> Self {
        Self::new_with_argv(vec![command.into_os_string()])
    }

    /// The probe runs the configured program and its leading arguments, then
    /// appends `stats`, so a wrapper override reaches the usage read.
    pub fn new_with_argv(argv: Vec<std::ffi::OsString>) -> Self {
        Self { argv }
    }

    /// Reads local totals through `opencode stats`. Auth is forwarded because
    /// a configured provider can change which local records OpenCode selects.
    pub async fn read(&self, auth_env: &[(String, String)]) -> Result<Option<RateLimitInfo>> {
        let (program, leading) = self
            .argv
            .split_first()
            .ok_or_else(|| anyhow::anyhow!("OpenCode usage probe has no command"))?;
        let mut command = tokio::process::Command::new(program);
        command.args(leading);
        command.arg("stats");
        command.env("NO_COLOR", "1");
        for (key, value) in auth_env {
            command.env(key, value);
        }
        command
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        crate::windows_path::bound_windows_child_path_tokio(&mut command);
        let output = tokio::time::timeout(STATS_TIMEOUT, command.output())
            .await
            .map_err(|_| anyhow::anyhow!("OpenCode stats timed out"))?
            .with_context(|| {
                format!(
                    "cannot run {} stats",
                    self.argv
                        .first()
                        .map(|program| program.to_string_lossy().into_owned())
                        .unwrap_or_default()
                )
            })?;
        if output.stdout.len() > MAX_OUTPUT_BYTES || output.stderr.len() > MAX_OUTPUT_BYTES {
            anyhow::bail!("OpenCode stats output exceeded the 256 KiB limit");
        }
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            let detail = stderr.lines().next().unwrap_or("").trim();
            anyhow::bail!(
                "OpenCode stats exited with {}{}",
                output
                    .status
                    .code()
                    .map_or_else(|| "a signal".to_string(), |code| code.to_string()),
                if detail.is_empty() {
                    String::new()
                } else {
                    format!(": {detail}")
                }
            );
        }
        let stdout = String::from_utf8_lossy(&output.stdout);
        let local = parse_stats(&stdout).context("OpenCode stats output was not a stats table")?;
        Ok(Some(RateLimitInfo {
            plan_type: Some("local stats".to_string()),
            primary: None,
            secondary: None,
            credits_balance: None,
            credits_unlimited: false,
            windows: Vec::new(),
            spend: None,
            local_usage: Some(local),
            reset_credits: None,
            reported_at: chrono::Utc::now().to_rfc3339(),
        }))
    }
}

fn table_value<'a>(text: &'a str, label: &str) -> Option<&'a str> {
    text.lines().find_map(|line| {
        let start = line.find('│')?;
        let rest = &line[start + '│'.len_utf8()..];
        let end = rest.rfind('│')?;
        let cell = rest[..end].trim();
        let value = cell.strip_prefix(label)?;
        if value.starts_with(char::is_whitespace) {
            Some(value.trim())
        } else {
            None
        }
    })
}

fn parse_count(value: &str) -> Option<u64> {
    let value = value.trim().replace(',', "");
    let (number, scale) = match value.chars().last()? {
        'K' | 'k' => (&value[..value.len() - 1], 1_000.0),
        'M' | 'm' => (&value[..value.len() - 1], 1_000_000.0),
        'B' | 'b' => (&value[..value.len() - 1], 1_000_000_000.0),
        _ => (value.as_str(), 1.0),
    };
    number
        .parse::<f64>()
        .ok()
        .map(|number| (number * scale).round() as u64)
}

fn parse_stats(text: &str) -> Option<LocalUsage> {
    Some(LocalUsage {
        sessions: parse_count(table_value(text, "Sessions")?)?,
        messages: parse_count(table_value(text, "Messages")?)?,
        days: parse_count(table_value(text, "Days")?)?,
        input_tokens: parse_count(table_value(text, "Input")?)?,
        output_tokens: parse_count(table_value(text, "Output")?)?,
        cache_read_tokens: parse_count(table_value(text, "Cache Read")?)?,
        cache_write_tokens: parse_count(table_value(text, "Cache Write")?)?,
        total_cost: table_value(text, "Total Cost")?.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "┌────────────────────────────────────────────────────────┐\n\
│                       OVERVIEW                         │\n\
├────────────────────────────────────────────────────────┤\n\
│Sessions                                             20 │\n\
│Messages                                              4 │\n\
│Days                                                 13 │\n\
└────────────────────────────────────────────────────────┘\n\
\n\
┌────────────────────────────────────────────────────────┐\n\
│                    COST & TOKENS                       │\n\
├────────────────────────────────────────────────────────┤\n\
│Total Cost                                        $0.00 │\n\
│Avg Cost/Day                                      $0.00 │\n\
│Avg Tokens/Session                                 3.7K │\n\
│Median Tokens/Session                                 0 │\n\
│Input                                             71.6K │\n\
│Output                                               23 │\n\
│Cache Read                                         1.8K │\n\
│Cache Write                                           0 │\n\
└────────────────────────────────────────────────────────┘\n";

    #[test]
    fn parses_the_local_stats_table() {
        let usage = parse_stats(SAMPLE).unwrap();
        assert_eq!(usage.sessions, 20);
        assert_eq!(usage.messages, 4);
        assert_eq!(usage.days, 13);
        assert_eq!(usage.input_tokens, 71_600);
        assert_eq!(usage.output_tokens, 23);
        assert_eq!(usage.cache_read_tokens, 1_800);
        assert_eq!(usage.cache_write_tokens, 0);
        assert_eq!(usage.total_cost, "$0.00");
    }

    #[test]
    fn a_missing_table_is_refused() {
        assert!(parse_stats("opencode stats\n").is_none());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn reads_stats_from_the_command() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("opencode");
        std::fs::write(&script, format!("#!/bin/sh\ncat <<'EOF'\n{SAMPLE}EOF\n")).unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        let info = OpenCodeUsageProbe::new(script)
            .read(&[])
            .await
            .unwrap()
            .expect("local usage");
        assert_eq!(info.plan_type.as_deref(), Some("local stats"));
        let usage = info.local_usage.unwrap();
        assert_eq!(usage.input_tokens, 71_600);
        assert_eq!(usage.total_cost, "$0.00");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn leading_arguments_reach_the_stats_command() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("wrapper");
        std::fs::write(
            &script,
            format!("#!/bin/sh\n[ \"$1\" = lead ] || exit 9\ncat <<'EOF'\n{SAMPLE}EOF\n"),
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        let info = OpenCodeUsageProbe::new_with_argv(vec![script.into_os_string(), "lead".into()])
            .read(&[])
            .await
            .unwrap()
            .expect("local usage");
        assert_eq!(info.plan_type.as_deref(), Some("local stats"));
    }
}
