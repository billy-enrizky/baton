//! MCP server secrets in the OS keychain.
//!
//! Registry values reference a secret as `${secret:NAME}`. The value is
//! expanded only when Baton syncs the registry to a harness, so the stored
//! `mcp.json` and every status row keep the reference, never the secret.

use anyhow::{bail, Context, Result};
use std::collections::BTreeSet;

use crate::keychain::Keychain;
use crate::sync::BatonMcpRegistry;

const ACCOUNT_PREFIX: &str = "mcp:";
pub const MAX_NAME_CHARS: usize = 64;

pub fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.chars().count() <= MAX_NAME_CHARS
        && name.chars().all(|character| {
            character.is_ascii_alphanumeric() || matches!(character, '.' | '_' | '-')
        })
}

pub fn account(name: &str) -> Result<String> {
    if !valid_name(name) {
        bail!("MCP secret names use 1-{MAX_NAME_CHARS} letters, digits, dots, underscores, or hyphens");
    }
    Ok(format!("{ACCOUNT_PREFIX}{name}"))
}

pub fn set(name: &str, secret: &str) -> Result<()> {
    let keychain = Keychain::system()
        .context("no OS keychain is available; use an environment reference instead")?;
    set_with(&keychain, name, secret)
}

pub fn set_with(keychain: &Keychain, name: &str, secret: &str) -> Result<()> {
    if secret.is_empty() {
        bail!("secret value is empty");
    }
    keychain.store(&account(name)?, secret)
}

pub fn remove(name: &str) -> Result<()> {
    let keychain = Keychain::system()
        .context("no OS keychain is available; remove the environment reference instead")?;
    keychain.delete(&account(name)?)
}

pub fn load(name: &str) -> Option<String> {
    crate::keychain::load_cached(&account(name).ok()?)
}

/// A fresh keychain read for the manager, which must see a secret another
/// process stored after this TUI started. Sync keeps the process cache.
pub fn stored(name: &str) -> bool {
    let Some(keychain) = Keychain::system() else {
        return false;
    };
    let Ok(account) = account(name) else {
        return false;
    };
    keychain.load(&account).ok().flatten().is_some()
}

/// Secret names referenced anywhere in the registry, sorted for a stable UI.
pub fn referenced_names(registry: &BatonMcpRegistry) -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    for server in registry.servers.values() {
        collect_from_value(&server.command, &mut names);
        for arg in &server.args {
            collect_from_value(arg, &mut names);
        }
        for value in server.env.values() {
            collect_from_value(value, &mut names);
        }
        if let Some(url) = server.url.as_deref() {
            collect_from_value(url, &mut names);
        }
        for value in server.headers.values() {
            collect_from_value(value, &mut names);
        }
    }
    names
}

fn collect_from_value(value: &str, names: &mut BTreeSet<String>) {
    let mut rest = value;
    while let Some(start) = rest.find("${secret:") {
        let after = &rest[start + "${secret:".len()..];
        let Some(end) = after.find('}') else {
            return;
        };
        let name = after[..end].trim();
        if valid_name(name) {
            names.insert(name.to_string());
        }
        rest = &after[end + 1..];
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    fn fake_keychain(root: &std::path::Path) -> Keychain {
        use crate::keychain::Kind;
        Keychain::with_command(Kind::Security, crate::keychain::fake_security(root))
    }

    #[test]
    fn names_are_bounded_and_accounts_are_prefixed() {
        assert!(valid_name("linear.token-1"));
        assert!(!valid_name(""));
        assert!(!valid_name("bad name"));
        assert!(!valid_name("bad/name"));
        assert_eq!(account("linear").unwrap(), "mcp:linear");
        assert!(account("bad name").is_err());
    }

    #[cfg(unix)]
    #[test]
    fn a_secret_round_trips_through_the_keychain() {
        let root = tempfile::tempdir().unwrap();
        let keychain = fake_keychain(root.path());
        set_with(&keychain, "linear", "sk-secret").unwrap();
        assert_eq!(
            keychain
                .load(&account("linear").unwrap())
                .unwrap()
                .as_deref(),
            Some("sk-secret")
        );
        keychain.delete(&account("linear").unwrap()).unwrap();
        assert_eq!(keychain.load(&account("linear").unwrap()).unwrap(), None);
    }

    #[test]
    fn references_are_collected_from_every_field() {
        let mut registry = BatonMcpRegistry::default();
        let mut server =
            crate::sync::McpServerConfig::remote("https://example.test/${secret:URL_TOKEN}");
        server.headers.insert(
            "authorization".into(),
            "Bearer ${secret:HEADER_TOKEN}".into(),
        );
        server
            .env
            .insert("API_KEY".into(), "${secret:ENV_TOKEN}".into());
        registry.servers.insert("probe".into(), server);
        assert_eq!(
            referenced_names(&registry).into_iter().collect::<Vec<_>>(),
            vec!["ENV_TOKEN", "HEADER_TOKEN", "URL_TOKEN"]
        );
    }
}
