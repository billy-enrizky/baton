//! Read-only local harness discovery plus idempotent session import.
//!
//! The browser surface must not own a second scanner. This module composes the
//! existing transcript scanner, harness config readers, and skill roots, and
//! writes only to Baton's own store.

use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::types::ProviderId;
use crate::{config, harness_config, scanner, store::BatonStore, sync};

#[derive(Debug, Clone)]
pub struct LocalSources {
    pub claude_config_dir: PathBuf,
    pub codex_home: PathBuf,
    pub opencode_config_dir: PathBuf,
    pub cursor_home: Option<PathBuf>,
    pub grok_home: Option<PathBuf>,
    pub gemini_home: Option<PathBuf>,
    pub opencode_bin: Option<String>,
    pub claude_skills_root: PathBuf,
    pub codex_skills_root: PathBuf,
    pub extra_skill_roots: Vec<(PathBuf, String)>,
    pub mcp_sources: sync::HarnessMcpSources,
}

impl LocalSources {
    pub fn from_environment() -> Self {
        let claude_config_dir = crate::paths::claude_global_settings_dir();
        let codex_home = crate::paths::codex_global_home();
        let opencode_config_dir = crate::paths::opencode_global_config_dir();
        Self {
            claude_skills_root: claude_config_dir.join("skills"),
            codex_skills_root: codex_home.join("skills"),
            extra_skill_roots: sync::read_only_skill_roots()
                .into_iter()
                .map(|(path, source)| (path, source.to_string()))
                .collect(),
            mcp_sources: sync::HarnessMcpSources::from_environment(),
            claude_config_dir,
            codex_home,
            opencode_config_dir,
            cursor_home: Some(crate::paths::cursor_global_home()),
            grok_home: Some(crate::paths::grok_global_home()),
            gemini_home: Some(crate::paths::gemini_global_home()),
            opencode_bin: Some(scanner::opencode_binary()),
        }
    }
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct ImportFailure {
    pub provider: String,
    pub session: String,
    pub error: String,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct ImportedThread {
    pub id: String,
    pub provider: String,
    pub title: String,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct SkillSummary {
    pub name: String,
    pub source: String,
    pub path: String,
    pub description: Option<String>,
    pub user_invocable: bool,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct HarnessSettingsSummary {
    pub provider: String,
    pub supported: bool,
    pub configured: bool,
    pub model: Option<String>,
    pub auth_mode: Option<String>,
    pub permission_mode: Option<String>,
    pub api_key_present: bool,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct LocalDiagnostic {
    pub source: String,
    pub path: String,
    pub error: String,
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct LocalImportReport {
    pub sessions_found: usize,
    pub sessions_imported: usize,
    pub sessions_already_present: usize,
    pub sessions_failed: Vec<ImportFailure>,
    pub threads: Vec<ImportedThread>,
    pub mcp_servers_found: usize,
    pub mcp_servers: Vec<String>,
    pub mcp_adopted: Vec<String>,
    pub mcp_skipped: Vec<String>,
    pub mcp_error: Option<String>,
    pub skills_found: usize,
    pub skills: Vec<SkillSummary>,
    pub settings: Vec<HarnessSettingsSummary>,
    pub diagnostics: Vec<LocalDiagnostic>,
}

/// The number of sessions the browser `local-import` command imports when the
/// request omits `limit`.
pub const DEFAULT_IMPORT_LIMIT: usize = 50;
const MAX_REPORT_ROWS: usize = 200;
const MAX_FAILURES: usize = 50;

fn unimported_sessions(
    imported: &std::collections::HashSet<(ProviderId, String)>,
    sources: &LocalSources,
    limit: usize,
    report: &mut LocalImportReport,
) -> anyhow::Result<Vec<scanner::DiscoveredSession>> {
    let claude_projects = sources.claude_config_dir.join("projects");
    let codex_sessions = sources.codex_home.join("sessions");
    let session_sources = scanner::SessionSources {
        claude_projects: &claude_projects,
        codex_sessions: &codex_sessions,
        cursor_home: sources.cursor_home.as_deref(),
        grok_home: sources.grok_home.as_deref(),
        gemini_home: sources.gemini_home.as_deref(),
        opencode_bin: sources.opencode_bin.as_deref(),
    };
    let sessions = scanner::recent_sessions_with_imported(
        imported,
        session_sources,
        None,
        limit.min(scanner::SESSION_SCAN_LIMIT),
    )?;
    report.sessions_found = sessions.len();
    Ok(sessions)
}

fn record_import_failure(
    report: &mut LocalImportReport,
    session: &scanner::DiscoveredSession,
    error: impl std::fmt::Display,
) {
    if report.sessions_failed.len() < MAX_FAILURES {
        report.sessions_failed.push(ImportFailure {
            provider: session.provider.to_string(),
            session: session.native_session_id.clone(),
            error: error.to_string(),
        });
    }
}

fn import_scan_results<F>(
    sessions: Vec<scanner::DiscoveredSession>,
    home: &Path,
    cwd: &Path,
    report: &mut LocalImportReport,
    mut import: F,
) where
    F: FnMut(&scanner::DiscoveredSession, &str, &str) -> Result<crate::store::ThreadRow, String>,
{
    let resolved = config::resolve_config(home, cwd);
    let fallback_cwd = cwd.to_string_lossy().to_string();
    for mut session in sessions {
        if let Err(error) = scanner::hydrate_session(&mut session) {
            record_import_failure(report, &session, error);
            continue;
        }
        let fallback_model = resolved.for_provider(session.provider).model.clone();
        match import(&session, &fallback_cwd, &fallback_model) {
            Ok(thread) => {
                report.sessions_imported += 1;
                if report.threads.len() < MAX_REPORT_ROWS {
                    report.threads.push(ImportedThread {
                        id: thread.id,
                        provider: thread.current_provider.to_string(),
                        title: thread.title,
                    });
                }
            }
            Err(error) => record_import_failure(report, &session, error),
        }
    }
}

fn import_sessions(
    store: &BatonStore,
    home: &Path,
    cwd: &Path,
    sources: &LocalSources,
    limit: usize,
    report: &mut LocalImportReport,
) -> anyhow::Result<()> {
    let imported = store.native_session_keys()?;
    report.sessions_already_present = imported.len();
    let sessions = unimported_sessions(&imported, sources, limit, report)?;
    import_scan_results(
        sessions,
        home,
        cwd,
        report,
        |session, fallback_cwd, fallback_model| {
            store
                .import_discovered_session(session, fallback_cwd, fallback_model)
                .map_err(|error| error.to_string())
        },
    );
    Ok(())
}

/// One local import at a time: two scans that both snapshot the same native
/// keys would import the same session twice, and serializing them keeps the
/// second report at zero new sessions after the first one lands.
static SHARED_IMPORT_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// The socket host's form of `import_local`: the store lock is held only to
/// snapshot imported keys and to write one imported session, so scanning a
/// large home directory does not block other socket requests.
pub fn import_local_shared(
    store: &std::sync::Arc<std::sync::Mutex<BatonStore>>,
    home: &Path,
    cwd: &Path,
    sources: &LocalSources,
    limit: usize,
) -> anyhow::Result<LocalImportReport> {
    let _import = SHARED_IMPORT_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let mut report = discover_local_state(home, cwd, sources);
    let imported = store.lock().unwrap().native_session_keys()?;
    report.sessions_already_present = imported.len();
    let sessions = unimported_sessions(&imported, sources, limit, &mut report)?;
    import_scan_results(
        sessions,
        home,
        cwd,
        &mut report,
        |session, fallback_cwd, fallback_model| {
            store
                .lock()
                .unwrap()
                .import_discovered_session(session, fallback_cwd, fallback_model)
                .map_err(|error| error.to_string())
        },
    );
    Ok(report)
}

fn discover_skills(
    home: &Path,
    cwd: &Path,
    sources: &LocalSources,
    report: &mut LocalImportReport,
) {
    let extras: Vec<(PathBuf, &str)> = sources
        .extra_skill_roots
        .iter()
        .map(|(path, source)| (path.clone(), source.as_str()))
        .collect();
    let mut skills = sync::scan_skills_from_roots_at(
        cwd,
        &sources.claude_skills_root,
        &sources.codex_skills_root,
        &extras,
        &sources.claude_config_dir,
        Some(home),
    );
    skills.sort_by(|left, right| left.name.cmp(&right.name));
    report.skills_found = skills.len();
    report.skills = skills
        .into_iter()
        .take(MAX_REPORT_ROWS)
        .map(|skill| SkillSummary {
            name: skill.name,
            source: skill.source,
            path: skill.path.to_string_lossy().to_string(),
            description: skill.description,
            user_invocable: skill.user_invocable,
        })
        .collect();
    let extras_for_scan: Vec<(PathBuf, &str)> = sources
        .extra_skill_roots
        .iter()
        .map(|(path, source)| (path.clone(), source.as_str()))
        .collect();
    report.diagnostics.extend(
        sync::skill_diagnostics_from_roots(
            cwd,
            &sources.claude_skills_root,
            &sources.codex_skills_root,
            &extras_for_scan,
        )
        .into_iter()
        .map(|diagnostic| LocalDiagnostic {
            source: diagnostic.source,
            path: diagnostic.path,
            error: diagnostic.error,
        }),
    );
}

fn discover_mcp_servers(
    home: &Path,
    sources: &sync::HarnessMcpSources,
    report: &mut LocalImportReport,
) {
    match sync::adopt_harness_mcp_servers_at(home, sources) {
        Ok(adoption) => {
            report.mcp_adopted = adoption
                .adopted
                .into_iter()
                .take(MAX_REPORT_ROWS)
                .map(|(name, source)| format!("{name} ({source})"))
                .collect();
            report.mcp_skipped = adoption
                .skipped
                .into_iter()
                .take(MAX_REPORT_ROWS)
                .map(|(name, reason)| format!("{name}: {reason}"))
                .collect();
        }
        Err(error) => report.mcp_error = Some(error.to_string()),
    }
    let Ok(registry) = sync::load_mcp_registry(home) else {
        return;
    };
    report.mcp_servers_found = registry.servers.len();
    report.mcp_servers = registry
        .servers
        .keys()
        .take(MAX_REPORT_ROWS)
        .cloned()
        .collect();
}

fn discover_settings(cwd: &Path, sources: &LocalSources, report: &mut LocalImportReport) {
    let homes = harness_config::HarnessConfigHomes {
        claude: Some(&sources.claude_config_dir),
        codex: Some(&sources.codex_home),
        opencode: Some(&sources.opencode_config_dir),
        cursor: sources.cursor_home.as_deref(),
        grok: sources.grok_home.as_deref(),
        gemini: sources.gemini_home.as_deref(),
    };
    for provider in ProviderId::all() {
        let config = harness_config::read_harness_config(*provider, Some(cwd), homes);
        let configured = config.model.is_some()
            || config.auth_mode.is_some()
            || config.permission_mode.is_some()
            || config.api_key.is_some();
        report.settings.push(HarnessSettingsSummary {
            provider: provider.to_string(),
            supported: true,
            configured,
            model: config.model,
            auth_mode: config.auth_mode.map(|mode| mode.as_str().to_string()),
            permission_mode: config.permission_mode.map(|mode| mode.as_str().to_string()),
            api_key_present: config.api_key.is_some(),
        });
    }
    report.diagnostics.extend(
        harness_config::harness_config_diagnostics(Some(cwd), homes)
            .into_iter()
            .map(|diagnostic| LocalDiagnostic {
                source: diagnostic.source,
                path: diagnostic.path,
                error: diagnostic.error,
            }),
    );
    report.diagnostics.sort_by(|left, right| {
        left.source
            .cmp(&right.source)
            .then_with(|| left.path.cmp(&right.path))
            .then_with(|| left.error.cmp(&right.error))
    });
    report.diagnostics.dedup();
    report.diagnostics.truncate(MAX_REPORT_ROWS);
}

/// Reads MCP servers, skills, and harness settings without importing sessions.
/// The TUI runs this at startup so a new harness config is adopted even when
/// no session is waiting, and `/import` combines it with a session pass.
pub fn discover_local_state(home: &Path, cwd: &Path, sources: &LocalSources) -> LocalImportReport {
    let mut report = LocalImportReport::default();
    discover_mcp_servers(home, &sources.mcp_sources, &mut report);
    discover_skills(home, cwd, sources, &mut report);
    discover_settings(cwd, sources, &mut report);
    report
}

pub fn import_local(
    store: &BatonStore,
    home: &Path,
    cwd: &Path,
    sources: &LocalSources,
    limit: usize,
) -> anyhow::Result<LocalImportReport> {
    let mut report = discover_local_state(home, cwd, sources);
    import_sessions(store, home, cwd, sources, limit, &mut report)?;
    Ok(report)
}

/// A harness whose global skill root Baton can publish into.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct SkillTarget {
    pub id: String,
    pub root: String,
}

/// The result of publishing one discovered skill into another harness.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct SkillPublishReport {
    pub skill: String,
    pub from: String,
    pub to: String,
    pub destination: String,
    pub published: bool,
    pub already_published: bool,
    pub updated: bool,
}

/// Every global skill root Baton can publish into. The host resolves these,
/// so the extension never names a filesystem path.
pub fn skill_targets() -> Vec<SkillTarget> {
    sync::global_skill_targets()
        .into_iter()
        .map(|(id, root)| SkillTarget {
            id,
            root: root.to_string_lossy().to_string(),
        })
        .collect()
}

/// Resolves a skill the host itself discovered. The caller names the skill
/// and its discovered source; the host scans its own roots and returns the
/// directory, so the extension never supplies a filesystem path.
pub fn resolve_local_skill(
    cwd: &Path,
    sources: &LocalSources,
    name: &str,
    from: &str,
) -> Option<PathBuf> {
    resolve_local_skill_at(None, cwd, sources, name, from)
}

pub fn resolve_local_skill_at(
    home: Option<&Path>,
    cwd: &Path,
    sources: &LocalSources,
    name: &str,
    from: &str,
) -> Option<PathBuf> {
    let extras: Vec<(PathBuf, &str)> = sources
        .extra_skill_roots
        .iter()
        .map(|(path, source)| (path.clone(), source.as_str()))
        .collect();
    sync::scan_skills_from_roots_at(
        cwd,
        &sources.claude_skills_root,
        &sources.codex_skills_root,
        &extras,
        &sources.claude_config_dir,
        home,
    )
    .into_iter()
    .find(|skill| skill.name == name && skill.source == from)
    .map(|skill| skill.path)
}

/// Publishes one discovered skill directory into an explicit global skill
/// root. An existing copy is left untouched.
pub fn publish_skill_to_root(
    path: &Path,
    from: &str,
    to: &str,
    root: &Path,
    replace: bool,
) -> anyhow::Result<SkillPublishReport> {
    use crate::skills::{publish_skill, publish_skill_replacing, SkillPublishOutcome};

    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default()
        .to_string();
    let outcome = if replace {
        publish_skill_replacing(path, root)?
    } else {
        publish_skill(path, root)?
    };
    let report = |destination: PathBuf, published: bool, already_published: bool, updated: bool| {
        SkillPublishReport {
            skill: name.clone(),
            from: from.to_string(),
            to: to.to_string(),
            destination: destination.to_string_lossy().to_string(),
            published,
            already_published,
            updated,
        }
    };
    match outcome {
        SkillPublishOutcome::Published(destination) => Ok(report(destination, true, false, false)),
        SkillPublishOutcome::Updated(destination) => Ok(report(destination, false, false, true)),
        SkillPublishOutcome::AlreadyPublished(destination) => {
            Ok(report(destination, false, true, false))
        }
    }
}

/// Publishes one discovered skill directory into the global skill root for
/// the named harness. An unknown harness is refused before any read.
pub fn publish_local_skill(
    path: &Path,
    from: &str,
    to: &str,
    replace: bool,
) -> anyhow::Result<SkillPublishReport> {
    let root = sync::global_skill_root(to)?;
    publish_skill_to_root(path, from, to, &root, replace)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn write(path: &Path, contents: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, contents).unwrap();
    }

    fn sources(root: &Path) -> LocalSources {
        let claude = root.join("claude");
        let codex = root.join("codex");
        let opencode = root.join("opencode");
        LocalSources {
            claude_config_dir: claude.clone(),
            codex_home: codex.clone(),
            opencode_config_dir: opencode,
            cursor_home: Some(root.join("cursor")),
            grok_home: Some(root.join("grok")),
            gemini_home: Some(root.join("gemini")),
            opencode_bin: Some("/definitely/missing/opencode".to_string()),
            claude_skills_root: claude.join("skills"),
            codex_skills_root: codex.join("skills"),
            extra_skill_roots: Vec::new(),
            mcp_sources: sync::HarnessMcpSources {
                claude_state: claude.join(".claude.json"),
                codex_config: codex.join("config.toml"),
                antigravity_mcp: root.join("gemini/config/mcp_config.json"),
                gemini_settings: root.join("gemini/settings.json"),
                opencode_config: root.join("opencode/opencode.json"),
                cursor_mcp: root.join("cursor/mcp.json"),
                grok_config: root.join("grok/config.toml"),
            },
        }
    }

    #[test]
    fn discovering_local_state_reports_each_source_without_a_session() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join("baton");
        let cwd = temp.path().join("project");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&cwd).unwrap();
        let sources = sources(temp.path());
        write(
            &sources.claude_config_dir.join("settings.json"),
            r#"{"model":"claude-fixture"}"#,
        );
        write(
            &sources.claude_config_dir.join("skills/fixture/SKILL.md"),
            "---\nname: fixture\ndescription: Fixture skill\n---\n",
        );
        write(
            &sources.codex_home.join("config.toml"),
            "model = \"gpt-fixture\"\n\n[mcp_servers.fixture-mcp]\ncommand = \"echo\"\n",
        );
        write(
            &sources.claude_config_dir.join(".claude.json"),
            r#"{"mcpServers":{"claude-fixture":{"command":"echo"}}}"#,
        );
        write(
            &sources.cursor_home.as_ref().unwrap().join("mcp.json"),
            r#"{"mcpServers":{"cursor-fixture":{"command":"echo"}}}"#,
        );
        write(
            &sources
                .cursor_home
                .as_ref()
                .unwrap()
                .join("cli-config.json"),
            r#"{"approvalMode":"allowlist"}"#,
        );
        write(
            &sources.grok_home.as_ref().unwrap().join("config.toml"),
            "[models]\ndefault = \"grok-fixture\"\n\n[mcp_servers.grok-fixture]\ncommand = \"echo\"\n",
        );
        write(
            &sources
                .gemini_home
                .as_ref()
                .unwrap()
                .join("config/mcp_config.json"),
            r#"{"mcpServers":{"antigravity-fixture":{"command":"echo"}}}"#,
        );
        write(
            &sources
                .gemini_home
                .as_ref()
                .unwrap()
                .join("antigravity-cli/settings.json"),
            r#"{"model":"gemini-fixture","agentMode":"plan"}"#,
        );
        write(
            &sources.opencode_config_dir.join("opencode.json"),
            r#"{"model":"oc-fixture","mcp":{"opencode-fixture":{"type":"local","command":["echo"]}}}"#,
        );
        write(
            &sources.codex_skills_root.join("codex-fixture/SKILL.md"),
            "---\nname: codex-fixture\ndescription: Codex fixture skill\n---\n",
        );

        let report = discover_local_state(&home, &cwd, &sources);
        assert_eq!(report.sessions_found, 0);
        assert_eq!(report.sessions_imported, 0);
        assert_eq!(
            report.mcp_adopted,
            vec![
                "fixture-mcp (Codex)",
                "claude-fixture (Claude Code)",
                "antigravity-fixture (Antigravity)",
                "cursor-fixture (Cursor)",
                "opencode-fixture (OpenCode)",
                "grok-fixture (Grok)",
            ]
        );
        assert_eq!(report.mcp_servers_found, 6);
        assert_eq!(report.skills_found, 2);
        assert!(report.skills.iter().any(|skill| skill.name == "fixture"));
        assert!(report
            .skills
            .iter()
            .any(|skill| skill.name == "codex-fixture"));
        assert_eq!(report.settings.len(), ProviderId::all().len());
        assert_eq!(
            report
                .settings
                .iter()
                .filter(|settings| settings.configured)
                .count(),
            ProviderId::all().len()
        );
        let claude = report
            .settings
            .iter()
            .find(|settings| settings.provider == "claude")
            .unwrap();
        assert_eq!(claude.model.as_deref(), Some("claude-fixture"));
        let antigravity = report
            .settings
            .iter()
            .find(|settings| settings.provider == "antigravity")
            .unwrap();
        assert_eq!(antigravity.model.as_deref(), Some("gemini-fixture"));
        assert_eq!(antigravity.permission_mode.as_deref(), Some("plan"));
    }

    #[test]
    fn local_import_reuses_scanners_and_keeps_secrets_out_of_the_report() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join("baton");
        let cwd = temp.path().join("project");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&cwd).unwrap();
        let sources = sources(temp.path());
        write(
            &sources
                .claude_config_dir
                .join("projects/fixture/session.jsonl"),
            &[
                json!({"type":"user","sessionId":"local-session","cwd":"/work","message":{"content":"Imported prompt"}}).to_string(),
                json!({"type":"assistant","message":{"content":"Imported reply"}}).to_string(),
            ]
            .join("\n"),
        );
        write(
            &sources
                .claude_config_dir
                .join("skills/local-fixture/SKILL.md"),
            "---\nname: local-fixture\ndescription: Local fixture skill\n---\n# Fixture\n",
        );
        write(
            &sources.claude_config_dir.join("settings.json"),
            r#"{"model":"claude-fixture","permissions":{"defaultMode":"plan"},"env":{"ANTHROPIC_API_KEY":"fixture-secret"}}"#,
        );

        write(
            &sources.codex_home.join("config.toml"),
            "[mcp_servers.fixture-mcp]\ncommand = \"echo\"\n\n[mcp_servers.fixture-mcp.env]\nAPI_KEY = \"fixture-secret\"\n",
        );
        write(
            &sources
                .cursor_home
                .as_ref()
                .unwrap()
                .join("cli-config.json"),
            r#"{"approvalMode":"unrestricted","apiKey":"cursor-fixture-secret"}"#,
        );
        write(
            &sources.grok_home.as_ref().unwrap().join("config.toml"),
            "[models]\ndefault = \"grok-fixture\"\n\n[model.private]\napi_key = \"grok-fixture-secret\"\n",
        );
        write(
            &sources
                .gemini_home
                .as_ref()
                .unwrap()
                .join("antigravity-cli/settings.json"),
            r#"{"model":"gemini-fixture","agentMode":"plan","modelProvider":"gemini","apiKey":"antigravity-fixture-secret"}"#,
        );

        let store = BatonStore::memory().unwrap();
        let report = import_local(&store, &home, &cwd, &sources, 50).unwrap();
        assert_eq!(report.sessions_found, 1);
        assert_eq!(report.sessions_imported, 1);
        assert_eq!(report.mcp_servers_found, 1);
        assert_eq!(report.mcp_servers, vec!["fixture-mcp"]);
        assert_eq!(report.mcp_adopted, vec!["fixture-mcp (Codex)"]);
        assert!(report.mcp_error.is_none());
        assert!(report
            .skills
            .iter()
            .any(|skill| skill.name == "local-fixture"));
        let claude = report
            .settings
            .iter()
            .find(|settings| settings.provider == "claude")
            .unwrap();
        assert_eq!(claude.model.as_deref(), Some("claude-fixture"));
        assert_eq!(claude.permission_mode.as_deref(), Some("plan"));
        assert!(claude.api_key_present);
        let cursor = report
            .settings
            .iter()
            .find(|settings| settings.provider == "cursor")
            .unwrap();
        assert!(cursor.supported);
        assert_eq!(cursor.permission_mode.as_deref(), Some("bypassPermissions"));
        let grok = report
            .settings
            .iter()
            .find(|settings| settings.provider == "grok")
            .unwrap();
        assert!(grok.supported);
        assert_eq!(grok.model.as_deref(), Some("grok-fixture"));
        let antigravity = report
            .settings
            .iter()
            .find(|settings| settings.provider == "antigravity")
            .unwrap();
        assert!(antigravity.supported);
        assert_eq!(antigravity.model.as_deref(), Some("gemini-fixture"));
        assert_eq!(antigravity.auth_mode.as_deref(), Some("api"));
        assert_eq!(antigravity.permission_mode.as_deref(), Some("plan"));
        let serialized = serde_json::to_string(&report).unwrap();
        for secret in [
            "fixture-secret",
            "cursor-fixture-secret",
            "grok-fixture-secret",
            "antigravity-fixture-secret",
        ] {
            assert!(!serialized.contains(secret), "{secret}");
        }

        let second = import_local(&store, &home, &cwd, &sources, 50).unwrap();
        assert_eq!(second.sessions_imported, 0);
    }

    #[test]
    fn concurrent_shared_imports_leave_one_thread_per_session() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join("baton");
        let cwd = temp.path().join("project");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&cwd).unwrap();
        let sources = sources(temp.path());
        write(
            &sources
                .claude_config_dir
                .join("projects/fixture/session.jsonl"),
            &[
                json!({"type":"user","sessionId":"race-session","cwd":"/work","message":{"content":"Race prompt"}}).to_string(),
                json!({"type":"assistant","message":{"content":"Race reply"}}).to_string(),
            ]
            .join("\n"),
        );
        let store = std::sync::Arc::new(std::sync::Mutex::new(BatonStore::memory().unwrap()));
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(8));
        let imported: usize = std::thread::scope(|scope| {
            let handles: Vec<_> = (0..8)
                .map(|_| {
                    let store = store.clone();
                    let barrier = barrier.clone();
                    let home = home.clone();
                    let cwd = cwd.clone();
                    let sources = sources.clone();
                    scope.spawn(move || {
                        barrier.wait();
                        import_local_shared(&store, &home, &cwd, &sources, 50)
                            .unwrap()
                            .sessions_imported
                    })
                })
                .collect();
            handles
                .into_iter()
                .map(|handle| handle.join().unwrap())
                .sum()
        });
        assert_eq!(imported, 1, "one session is imported exactly once");
        assert_eq!(store.lock().unwrap().list_threads(None).unwrap().len(), 1);
    }

    #[test]
    fn import_local_shared_imports_once_under_a_short_lock() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join("baton");
        let cwd = temp.path().join("project");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&cwd).unwrap();
        let sources = sources(temp.path());
        write(
            &sources
                .claude_config_dir
                .join("projects/fixture/session.jsonl"),
            &[
                json!({"type":"user","sessionId":"shared-session","cwd":"/work","message":{"content":"Shared prompt"}}).to_string(),
                json!({"type":"assistant","message":{"content":"Shared reply"}}).to_string(),
            ]
            .join("\n"),
        );
        let store = std::sync::Arc::new(std::sync::Mutex::new(BatonStore::memory().unwrap()));
        let first = import_local_shared(&store, &home, &cwd, &sources, 50).unwrap();
        assert_eq!(first.sessions_found, 1);
        assert_eq!(first.sessions_imported, 1);
        let again = import_local_shared(&store, &home, &cwd, &sources, 50).unwrap();
        assert_eq!(again.sessions_imported, 0);
        assert_eq!(again.sessions_already_present, 1);
        let threads = store.lock().unwrap().list_threads(None).unwrap();
        assert_eq!(threads.len(), 1);
        assert_eq!(threads[0].title, "Shared prompt");
    }

    #[test]
    fn an_imported_claude_thread_shows_its_context_usage() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join("baton");
        let cwd = temp.path().join("project");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&cwd).unwrap();
        let sources = sources(temp.path());
        write(
            &sources
                .claude_config_dir
                .join("projects/fixture/session.jsonl"),
            &[
                json!({"type":"user","sessionId":"context-session","cwd":"/work","message":{"content":"Context prompt"}}).to_string(),
                json!({"type":"assistant","message":{"content":"Context reply","model":"claude-sonnet-5","usage":{"input_tokens":2,"cache_read_input_tokens":300_000,"output_tokens":500}}}).to_string(),
            ]
            .join("\n"),
        );
        let store = std::sync::Arc::new(std::sync::Mutex::new(BatonStore::memory().unwrap()));
        let imported = import_local_shared(&store, &home, &cwd, &sources, 50).unwrap();
        assert_eq!(imported.sessions_imported, 1);
        let thread = store.lock().unwrap().list_threads(None).unwrap().remove(0);
        assert_eq!(thread.current_model.as_deref(), Some("claude-sonnet-5"));
        assert_eq!(
            store.lock().unwrap().thread_context(&thread.id).unwrap(),
            (None, Some(300_502), Some("claude-sonnet-5".to_string()))
        );
    }

    #[test]
    fn local_import_report_names_malformed_files_without_blocking_valid_ones() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join("baton");
        let cwd = temp.path().join("project");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&cwd).unwrap();
        let sources = sources(temp.path());
        write(&sources.codex_home.join("config.toml"), "model = [");
        write(
            &sources.claude_config_dir.join("settings.json"),
            "{not json",
        );
        write(
            &sources.codex_skills_root.join("broken/SKILL.md"),
            "---\nname: broken\ndescription: \"unterminated\n",
        );

        let report = discover_local_state(&home, &cwd, &sources);

        let errors: Vec<_> = report
            .diagnostics
            .iter()
            .map(|item| (item.source.as_str(), item.error.as_str()))
            .collect();
        assert!(errors.contains(&("codex", "invalid TOML")), "{errors:?}");
        assert!(errors.contains(&("claude", "invalid JSON")), "{errors:?}");
        assert!(
            errors
                .iter()
                .any(|(source, error)| *source == "codex" && *error == "unclosed frontmatter"),
            "{errors:?}"
        );
    }

    #[test]
    fn resolving_a_discovered_skill_requires_name_and_source() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join("baton");
        let cwd = temp.path().join("project");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&cwd).unwrap();
        let sources = sources(temp.path());
        write(
            &sources.codex_skills_root.join("publish-fixture/SKILL.md"),
            "---\nname: publish-fixture\ndescription: Publish fixture\n---\n",
        );

        let resolved = resolve_local_skill(&cwd, &sources, "publish-fixture", "codex")
            .expect("the discovered skill resolves");
        assert_eq!(resolved, sources.codex_skills_root.join("publish-fixture"));
        assert!(resolve_local_skill(&cwd, &sources, "publish-fixture", "claude").is_none());
        assert!(resolve_local_skill(&cwd, &sources, "missing-skill", "codex").is_none());
    }

    #[test]
    fn publishing_a_skill_copies_once_and_never_overwrites() {
        let temp = tempfile::tempdir().unwrap();
        let source_root = temp.path().join("codex/skills/publish-fixture");
        write(
            &source_root.join("SKILL.md"),
            "---\nname: publish-fixture\ndescription: First copy\n---\n",
        );
        write(&source_root.join("reference/note.md"), "keep\n");
        let target_root = temp.path().join("claude/skills");

        let first =
            publish_skill_to_root(&source_root, "codex", "claude", &target_root, false).unwrap();
        assert!(first.published);
        assert!(!first.already_published);
        assert_eq!(first.skill, "publish-fixture");
        assert_eq!(first.from, "codex");
        assert_eq!(first.to, "claude");
        let destination = target_root.join("publish-fixture");
        assert_eq!(first.destination, destination.to_string_lossy());
        assert_eq!(
            std::fs::read_to_string(destination.join("reference/note.md")).unwrap(),
            "keep\n"
        );

        write(
            &source_root.join("SKILL.md"),
            "---\nname: publish-fixture\ndescription: Changed source\n---\n",
        );
        let second =
            publish_skill_to_root(&source_root, "codex", "claude", &target_root, false).unwrap();
        assert!(!second.published);
        assert!(second.already_published);
        assert!(std::fs::read_to_string(destination.join("SKILL.md"))
            .unwrap()
            .contains("First copy"));

        let replaced =
            publish_skill_to_root(&source_root, "codex", "claude", &target_root, true).unwrap();
        assert!(!replaced.published);
        assert!(!replaced.already_published);
        assert!(replaced.updated);
        assert!(std::fs::read_to_string(destination.join("SKILL.md"))
            .unwrap()
            .contains("Changed source"));
        assert_eq!(
            std::fs::read_to_string(destination.join("reference/note.md")).unwrap(),
            "keep\n"
        );
        let leftovers = std::fs::read_dir(&target_root)
            .unwrap()
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.file_name().to_string_lossy().to_string())
            .filter(|name| name.starts_with(".baton-"))
            .collect::<Vec<_>>();
        assert!(
            leftovers.is_empty(),
            "replace left temp dirs: {leftovers:?}"
        );

        let unknown = publish_local_skill(&source_root, "codex", "nope", false).unwrap_err();
        assert!(
            unknown.to_string().contains("unknown skill harness"),
            "{unknown}"
        );
    }

    #[test]
    fn local_import_exposes_user_invocable_skills() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join("baton");
        let cwd = temp.path().join("project");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&cwd).unwrap();
        let sources = sources(temp.path());
        write(
            &sources.claude_config_dir.join("skills/agent-only/SKILL.md"),
            "---\nname: agent-only\ndescription: Agent only\nuser-invocable: false\n---\n",
        );
        write(
            &sources.claude_config_dir.join("skills/manual/SKILL.md"),
            "---\nname: manual\ndescription: Manual\n---\n",
        );
        let report = discover_local_state(&home, &cwd, &sources);
        let agent_only = report
            .skills
            .iter()
            .find(|skill| skill.name == "agent-only")
            .expect("agent-only skill");
        assert!(!agent_only.user_invocable);
        let manual = report
            .skills
            .iter()
            .find(|skill| skill.name == "manual")
            .expect("manual skill");
        assert!(manual.user_invocable);
    }
}
