//! OS keychain storage for provider API keys.
//!
//! macOS uses the `security` command and writes the password twice to stdin,
//! which avoids putting the secret in argv. Linux uses `secret-tool` and sends
//! the secret on stdin. A missing or failed keychain falls back to the inline
//! config field so an existing setup keeps working.

use anyhow::{bail, Context, Result};
use std::collections::HashMap;
use std::io::Write;
#[cfg(test)]
use std::path::Path;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};
use std::sync::{Mutex, OnceLock};

use crate::types::ProviderId;

pub const SERVICE: &str = "baton";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Security,
    SecretTool,
}

#[derive(Debug, Clone)]
pub struct Keychain {
    kind: Kind,
    command: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyWrite {
    pub inline: Option<String>,
    pub account: Option<String>,
    pub notice: Option<String>,
}

impl Keychain {
    /// `BATON_KEYCHAIN_COMMAND` and `BATON_KEYCHAIN_KIND` are the test seam.
    /// Production uses the platform command, not a shell lookup.
    pub fn system() -> Option<Self> {
        if let Some(command) = std::env::var_os("BATON_KEYCHAIN_COMMAND") {
            let kind = match std::env::var("BATON_KEYCHAIN_KIND").ok().as_deref() {
                Some("secret-tool") => Kind::SecretTool,
                _ => Kind::Security,
            };
            return Some(Self {
                kind,
                command: PathBuf::from(command),
            });
        }
        #[cfg(target_os = "macos")]
        {
            return Some(Self {
                kind: Kind::Security,
                command: PathBuf::from("/usr/bin/security"),
            });
        }
        #[cfg(target_os = "linux")]
        {
            return find_on_path("secret-tool").map(|command| Self {
                kind: Kind::SecretTool,
                command,
            });
        }
        #[allow(unreachable_code)]
        None
    }

    pub fn with_command(kind: Kind, command: impl Into<PathBuf>) -> Self {
        Self {
            kind,
            command: command.into(),
        }
    }

    pub fn store(&self, account: &str, secret: &str) -> Result<()> {
        let output = match self.kind {
            Kind::Security => run_with_stdin(
                self.command_with(&[
                    "add-generic-password",
                    "-U",
                    "-s",
                    SERVICE,
                    "-a",
                    account,
                    "-w",
                ]),
                &format!("{secret}\n{secret}\n"),
                "security add-generic-password",
            )?,
            Kind::SecretTool => run_with_stdin(
                self.command_with(&[
                    "store", "--label", "Baton", "service", SERVICE, "account", account,
                ]),
                &format!("{secret}\n"),
                "secret-tool store",
            )?,
        };
        if !output.status.success() {
            bail!(
                "{} exited with {}: {}",
                self.label(),
                output.status,
                stderr(&output)
            );
        }
        remember(account, Some(secret));
        Ok(())
    }

    pub fn load(&self, account: &str) -> Result<Option<String>> {
        self.load_service(SERVICE, account)
    }

    /// Reads one item from another service, for credentials another CLI owns.
    pub fn load_service(&self, service: &str, account: &str) -> Result<Option<String>> {
        let output = match self.kind {
            Kind::Security => self
                .command_with(&["find-generic-password", "-s", service, "-a", account, "-w"])
                .output()
                .context("cannot run security find-generic-password")?,
            Kind::SecretTool => self
                .command_with(&["lookup", "service", service, "account", account])
                .output()
                .context("cannot run secret-tool lookup")?,
        };
        if output.status.success() {
            let secret = String::from_utf8_lossy(&output.stdout)
                .trim_end_matches(['\r', '\n'])
                .to_string();
            return Ok((!secret.is_empty()).then_some(secret));
        }
        if self.not_found(&output) {
            return Ok(None);
        }
        bail!(
            "{} exited with {}: {}",
            self.label(),
            output.status,
            stderr(&output)
        )
    }

    pub fn delete(&self, account: &str) -> Result<()> {
        let output = match self.kind {
            Kind::Security => self
                .command_with(&["delete-generic-password", "-s", SERVICE, "-a", account])
                .output()
                .context("cannot run security delete-generic-password")?,
            Kind::SecretTool => self
                .command_with(&["clear", "service", SERVICE, "account", account])
                .output()
                .context("cannot run secret-tool clear")?,
        };
        if !output.status.success() && !self.not_found(&output) {
            bail!(
                "{} exited with {}: {}",
                self.label(),
                output.status,
                stderr(&output)
            );
        }
        forget(account);
        Ok(())
    }

    fn command_with(&self, args: &[&str]) -> Command {
        let mut command = Command::new(&self.command);
        command.args(args);
        command
    }

    fn label(&self) -> &'static str {
        match self.kind {
            Kind::Security => "security",
            Kind::SecretTool => "secret-tool",
        }
    }

    fn not_found(&self, output: &Output) -> bool {
        match self.kind {
            Kind::Security => output.status.code() == Some(44),
            // secret-tool lookup returns 1 with no output when the item is
            // absent; clear also returns a nonzero status for a missing item.
            Kind::SecretTool => {
                output.status.code() == Some(1)
                    && output.stdout.is_empty()
                    && output.stderr.is_empty()
            }
        }
    }
}

/// The field written to the config entry. A successful keychain write removes
/// the inline secret; a failed one falls back to the old behavior and names the
/// reason in the notice.
pub fn store_api_key(
    keychain: Option<&Keychain>,
    provider: ProviderId,
    key: Option<&str>,
) -> KeyWrite {
    let Some(secret) = key.filter(|value| !value.trim().is_empty()) else {
        return KeyWrite {
            inline: None,
            account: None,
            notice: None,
        };
    };
    let account = new_account(provider);
    match keychain.map(|keychain| keychain.store(&account, secret)) {
        Some(Ok(())) => KeyWrite {
            inline: None,
            account: Some(account),
            notice: Some("stored in the system keychain".into()),
        },
        Some(Err(error)) => KeyWrite {
            inline: Some(secret.to_string()),
            account: None,
            notice: Some(format!("stored in config; keychain unavailable: {error}")),
        },
        None => KeyWrite {
            inline: Some(secret.to_string()),
            account: None,
            notice: Some("stored in config; no system keychain available".into()),
        },
    }
}

/// Stores a key in the OS keychain and returns its account name. Unlike
/// [`store_api_key`], a missing or failed keychain is an error so host RPCs can
/// fall back to `secrets.env` instead of writing a plaintext key to config.
pub fn store_api_key_strict(
    keychain: Option<&Keychain>,
    provider: ProviderId,
    key: &str,
) -> Result<String, String> {
    if key.trim().is_empty() {
        return Err("the API key must not be empty".into());
    }
    let Some(keychain) = keychain else {
        return Err("no system keychain available".into());
    };
    let account = new_account(provider);
    keychain
        .store(&account, key)
        .map_err(|error| error.to_string())?;
    Ok(account)
}

pub fn delete_account(keychain: Option<&Keychain>, account: &str) -> Result<()> {
    match keychain {
        Some(keychain) => keychain.delete(account),
        None => {
            forget(account);
            Ok(())
        }
    }
}

pub fn new_account(provider: ProviderId) -> String {
    format!("{}-{}", provider.as_str(), uuid::Uuid::new_v4())
}

/// Reads through a process-wide cache. `resolve_config` runs many times per
/// frame; a keychain command must not run on every status or banner build.
pub fn load_cached(account: &str) -> Option<String> {
    let cache = cache();
    if let Some(value) = cache.lock().unwrap().get(account) {
        return value.clone();
    }
    let value = match Keychain::system() {
        Some(keychain) => match keychain.load(account) {
            Ok(value) => value,
            // A locked or failed keychain is retried on the next resolution.
            Err(_) => return None,
        },
        None => {
            cache.lock().unwrap().insert(account.to_string(), None);
            return None;
        }
    };
    cache
        .lock()
        .unwrap()
        .insert(account.to_string(), value.clone());
    value
}

fn cache() -> &'static Mutex<HashMap<String, Option<String>>> {
    static CACHE: OnceLock<Mutex<HashMap<String, Option<String>>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn remember(account: &str, secret: Option<&str>) {
    cache()
        .lock()
        .unwrap()
        .insert(account.to_string(), secret.map(str::to_string));
}

fn forget(account: &str) {
    cache().lock().unwrap().remove(account);
}

#[cfg(test)]
pub fn remember_for_test(account: &str, secret: Option<&str>) {
    remember(account, secret);
}

#[cfg(test)]
pub fn forget_for_test(account: &str) {
    forget(account);
}

fn run_with_stdin(mut command: Command, input: &str, label: &str) -> Result<Output> {
    command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command
        .spawn()
        .with_context(|| format!("cannot run {label}"))?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(input.as_bytes())
            .with_context(|| format!("cannot write to {label}"))?;
    }
    child
        .wait_with_output()
        .with_context(|| format!("cannot wait for {label}"))
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr)
        .trim()
        .chars()
        .take(240)
        .collect()
}

#[cfg(target_os = "linux")]
fn find_on_path(name: &str) -> Option<PathBuf> {
    let paths = std::env::var_os("PATH")?;
    std::env::split_paths(&paths)
        .map(|dir| dir.join(name))
        .find(|path| path.is_file())
}

#[cfg(all(test, unix))]
pub(crate) fn fake_security(root: &Path) -> PathBuf {
    let script = root.join("security");
    let store = root.join("store");
    std::fs::create_dir_all(&store).unwrap();
    let body = format!(
        "#!/bin/sh\n\
         root='{}'\n\
         command=\"$1\"\n\
         shift\n\
         account=''\n\
         while [ $# -gt 0 ]; do\n\
           case \"$1\" in\n\
             -a) account=\"$2\"; shift 2 ;;\n\
             -w) shift ;;\n\
             *) shift ;;\n\
           esac\n\
         done\n\
         case \"$command\" in\n\
           add-generic-password)\n\
             IFS= read -r first\n\
             IFS= read -r second\n\
             [ \"$first\" = \"$second\" ] || exit 1\n\
             printf '%s' \"$first\" > \"$root/$account\" ;;\n\
           find-generic-password)\n\
             [ -f \"$root/$account\" ] || exit 44\n\
             cat \"$root/$account\" ;;\n\
           delete-generic-password)\n\
             [ -f \"$root/$account\" ] || exit 44\n\
             rm -f \"$root/$account\" ;;\n\
           *) exit 2 ;;\n\
         esac\n",
        store.display()
    );
    crate::test_support::write_executable(&script, &body);
    script
}

#[cfg(all(test, unix))]
fn fake_secret_tool(root: &Path) -> PathBuf {
    let script = root.join("secret-tool");
    let store = root.join("store");
    std::fs::create_dir_all(&store).unwrap();
    let body = format!(
        "#!/bin/sh\n\
         root='{}'\n\
         command=\"$1\"\n\
         shift\n\
         account=''\n\
         while [ $# -gt 0 ]; do\n\
           case \"$1\" in\n\
             service) shift 2 ;;\n\
             account) account=\"$2\"; shift 2 ;;\n\
             *) shift ;;\n\
           esac\n\
         done\n\
         case \"$command\" in\n\
           store)\n\
             IFS= read -r secret\n\
             printf '%s' \"$secret\" > \"$root/$account\" ;;\n\
           lookup)\n\
             [ -f \"$root/$account\" ] || exit 1\n\
             cat \"$root/$account\" ;;\n\
           clear)\n\
             [ -f \"$root/$account\" ] || exit 1\n\
             rm -f \"$root/$account\" ;;\n\
           *) exit 2 ;;\n\
         esac\n",
        store.display()
    );
    crate::test_support::write_executable(&script, &body);
    script
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    /// A just-written executable can briefly return ETXTBSY on a loaded
    /// overlay filesystem. The fake command is idempotent, so retry that
    /// specific spawn race instead of failing the round trip.
    fn retry_text_file_busy<T>(mut op: impl FnMut() -> Result<T>) -> Result<T> {
        let mut last = None;
        for _ in 0..40 {
            match op() {
                Err(error) if format!("{error:#}").contains("Text file busy") => {
                    last = Some(error);
                    std::thread::sleep(std::time::Duration::from_millis(25));
                }
                result => return result,
            }
        }
        Err(last.expect("the loop ran at least once"))
    }

    #[test]
    fn security_round_trips_a_secret_without_argv() {
        let root = tempfile::tempdir().unwrap();
        let keychain = Keychain::with_command(Kind::Security, fake_security(root.path()));
        retry_text_file_busy(|| keychain.store("acct-1", "sk-secret")).unwrap();
        assert_eq!(
            retry_text_file_busy(|| keychain.load("acct-1"))
                .unwrap()
                .as_deref(),
            Some("sk-secret")
        );
        retry_text_file_busy(|| keychain.delete("acct-1")).unwrap();
        assert_eq!(
            retry_text_file_busy(|| keychain.load("acct-1")).unwrap(),
            None
        );
    }

    #[test]
    fn secret_tool_round_trips_a_secret() {
        let root = tempfile::tempdir().unwrap();
        let keychain = Keychain::with_command(Kind::SecretTool, fake_secret_tool(root.path()));
        retry_text_file_busy(|| keychain.store("acct-2", "sk-secret")).unwrap();
        assert_eq!(
            retry_text_file_busy(|| keychain.load("acct-2"))
                .unwrap()
                .as_deref(),
            Some("sk-secret")
        );
        retry_text_file_busy(|| keychain.delete("acct-2")).unwrap();
        assert_eq!(
            retry_text_file_busy(|| keychain.load("acct-2")).unwrap(),
            None
        );
    }

    #[test]
    fn a_missing_item_is_not_an_error() {
        let root = tempfile::tempdir().unwrap();
        let keychain = Keychain::with_command(Kind::Security, fake_security(root.path()));
        assert_eq!(
            retry_text_file_busy(|| keychain.load("missing")).unwrap(),
            None
        );
        retry_text_file_busy(|| keychain.delete("missing")).unwrap();
    }

    #[test]
    fn a_new_account_is_provider_scoped_and_unique() {
        let first = new_account(ProviderId::Codex);
        let second = new_account(ProviderId::Codex);
        assert!(first.starts_with("codex-"));
        assert_ne!(first, second);
    }

    #[test]
    fn strict_storage_never_returns_an_inline_key() {
        let root = tempfile::tempdir().unwrap();
        let keychain = Keychain::with_command(Kind::Security, fake_security(root.path()));
        let account = retry_text_file_busy(|| {
            store_api_key_strict(Some(&keychain), ProviderId::Codex, "sk-strict")
                .map_err(anyhow::Error::msg)
        })
        .unwrap();
        assert!(account.starts_with("codex-"));
        assert_eq!(
            retry_text_file_busy(|| keychain.load(&account))
                .unwrap()
                .as_deref(),
            Some("sk-strict")
        );
        let missing = store_api_key_strict(None, ProviderId::Codex, "sk-strict").unwrap_err();
        assert!(missing.contains("no system keychain"), "{missing}");
    }

    #[test]
    fn an_empty_key_writes_nothing() {
        assert_eq!(
            store_api_key(None, ProviderId::Codex, None),
            KeyWrite {
                inline: None,
                account: None,
                notice: None
            }
        );
    }
}
