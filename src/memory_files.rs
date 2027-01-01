//! Discovery and editing for harness-owned memory files. These are the files
//! Claude Code and Codex load themselves; Baton only lists and opens them.

use anyhow::{Context, Result};
use serde_json::{Map, Value};
use std::collections::HashSet;
use std::io::Write as _;
use std::path::{Path, PathBuf};

pub const MAX_MEMORY_FILES: usize = 200;
const MAX_RULE_DEPTH: usize = 8;
const MAX_NESTED_INSTRUCTION_FILES: usize = 100;
const MAX_NESTED_DIRECTORIES: usize = 2_000;
const MAX_NESTED_DEPTH: usize = 6;
const NESTED_SKIP_DIRECTORIES: &[&str] = &[
    ".git",
    ".hg",
    ".svn",
    ".worktrees",
    ".next",
    ".venv",
    ".cache",
    "node_modules",
    "target",
    "dist",
    "build",
    "vendor",
    "venv",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoryEnvironment {
    pub config_dir: PathBuf,
    pub config_dir_is_explicit: bool,
    pub codex_home: PathBuf,
    pub home_dir: PathBuf,
    pub project_dir_name: Option<String>,
    pub remote_memory_dir: Option<PathBuf>,
    pub cowork_memory_path: Option<PathBuf>,
    pub disable_auto_memory: Option<bool>,
    pub remote: bool,
}

impl MemoryEnvironment {
    pub fn from_env() -> Self {
        Self {
            config_dir: crate::paths::claude_global_settings_dir(),
            config_dir_is_explicit: env_string("CLAUDE_CONFIG_DIR").is_some(),
            codex_home: crate::paths::codex_global_home(),
            home_dir: dirs::home_dir().unwrap_or_else(|| PathBuf::from(".")),
            project_dir_name: env_string("CLAUDE_CODE_PROJECT_DIR_NAME"),
            remote_memory_dir: env_string("CLAUDE_CODE_REMOTE_MEMORY_DIR").map(PathBuf::from),
            cowork_memory_path: env_string("CLAUDE_COWORK_MEMORY_PATH_OVERRIDE").map(PathBuf::from),
            disable_auto_memory: env_string("CLAUDE_CODE_DISABLE_AUTO_MEMORY")
                .and_then(|value| parse_disable_auto_memory(&value)),
            remote: env_truthy("CLAUDE_CODE_REMOTE").unwrap_or(false),
        }
    }

    pub fn for_test(config_dir: PathBuf, codex_home: PathBuf, home_dir: PathBuf) -> Self {
        Self {
            config_dir,
            config_dir_is_explicit: true,
            codex_home,
            home_dir,
            project_dir_name: None,
            remote_memory_dir: None,
            cowork_memory_path: None,
            disable_auto_memory: None,
            remote: false,
        }
    }
}

fn env_string(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

fn env_truthy(name: &str) -> Option<bool> {
    let value = env_string(name)?;
    Some(matches!(
        value.to_ascii_lowercase().as_str(),
        "1" | "true" | "yes" | "on"
    ))
}

fn parse_disable_auto_memory(value: &str) -> Option<bool> {
    match value.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" | "on" => Some(true),
        "0" | "false" | "no" | "off" => Some(false),
        _ => None,
    }
}

#[derive(Debug, Clone)]
pub struct MemoryListing {
    pub sections: Vec<MemorySection>,
    pub auto_memory: AutoMemoryState,
    pub warnings: Vec<String>,
}

impl MemoryListing {
    pub fn iter(&self) -> impl Iterator<Item = (&MemorySection, &MemoryRow)> {
        self.sections
            .iter()
            .flat_map(|section| section.rows.iter().map(move |row| (section, row)))
    }

    pub fn row(&self, index: usize) -> Option<(&MemorySection, &MemoryRow)> {
        self.iter().nth(index)
    }

    pub fn rows(&self) -> Vec<(&MemorySection, &MemoryRow)> {
        self.iter().collect()
    }

    pub fn row_count(&self) -> usize {
        self.sections.iter().map(|section| section.rows.len()).sum()
    }
}

#[derive(Debug, Clone)]
pub struct MemorySection {
    pub title: &'static str,
    pub rows: Vec<MemoryRow>,
}

#[derive(Debug, Clone)]
pub struct MemoryRow {
    pub label: String,
    pub detail: String,
    pub action: MemoryAction,
    /// True for a project-level `@path` import that resolves outside the
    /// project. The first open asks for a project-wide decision.
    pub external_import: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MemoryAction {
    ToggleAutoMemory,
    OpenFile { path: PathBuf },
    OpenFolder { path: PathBuf },
}

#[derive(Debug, Clone)]
pub struct AutoMemoryState {
    pub enabled: bool,
    pub enabled_source: String,
    pub user_enabled: Option<bool>,
    pub directory: PathBuf,
    pub directory_source: String,
    pub can_toggle: bool,
    pub read_only_reason: Option<String>,
}

#[derive(Default)]
struct SettingsScopes {
    user: Option<Value>,
    project: Option<Value>,
    local: Option<Value>,
    has_error: bool,
}

/// Applies a managed auto-memory setting after discovery. A locked policy
/// overrides the effective value and makes the toggle read-only; an unlocked
/// policy supplies a default only when no user, project, local, or environment
/// setting decided the value. Returns whether the policy changed the state.
pub fn apply_policy_to_auto_memory(
    state: &mut AutoMemoryState,
    policy: Option<&crate::policy::LoadedPolicy>,
) -> bool {
    let Some(policy) = policy else {
        return false;
    };
    let organization = policy.organization();
    if let Some(locked) = policy.locked_bool(crate::policy::SETTING_AUTO_MEMORY) {
        state.enabled = locked;
        state.enabled_source = format!("managed policy ({organization})");
        state.can_toggle = false;
        state.read_only_reason = Some(format!("auto memory is locked by {organization}"));
        true
    } else if let Some(default) = policy.setting_bool(crate::policy::SETTING_AUTO_MEMORY) {
        if state.enabled_source == "default" && state.can_toggle {
            state.enabled = default;
            state.enabled_source = format!("managed policy default ({organization})");
            true
        } else {
            false
        }
    } else {
        false
    }
}

pub fn apply_policy(listing: &mut MemoryListing, policy: Option<&crate::policy::LoadedPolicy>) {
    if !apply_policy_to_auto_memory(&mut listing.auto_memory, policy) {
        return;
    }
    let detail = auto_memory_detail(&listing.auto_memory);
    for section in &mut listing.sections {
        for row in &mut section.rows {
            if row.action == MemoryAction::ToggleAutoMemory {
                row.detail = detail.clone();
            }
        }
    }
}

/// Reads only the settings that decide auto memory. The full picker also walks
/// rules and nested instructions; a turn only needs this bounded precedence
/// check before it decides whether to pass a policy override to the harness.
pub fn auto_memory_state(cwd: &Path, env: &MemoryEnvironment) -> AutoMemoryState {
    let mut warnings = Vec::new();
    resolve_auto_memory_for_cwd(cwd, env, &mut warnings)
}

struct SettingsRoots {
    working: PathBuf,
    memory: PathBuf,
    local: PathBuf,
}

fn settings_roots(cwd: &Path, env: &MemoryEnvironment) -> SettingsRoots {
    let working = working_root(cwd);
    let memory = crate::worktree::auto_memory_identity_root(cwd).unwrap_or_else(|| working.clone());
    let local = local_settings_root(&working, &memory, &env.home_dir);
    SettingsRoots {
        working,
        memory,
        local,
    }
}

/// Claude keeps `settings.local.json` at the repository root even when the
/// session starts below it. The file stays beside `.claude/settings.json` in
/// the working directory outside a repository, when the repository root is
/// the home directory, on Windows, or when the repository root, its `.git`
/// entry, or its `.claude` entry is a symlink, is not owned by the current
/// user, or `.claude` is not a directory.
fn local_settings_root(root: &Path, memory_root: &Path, home_dir: &Path) -> PathBuf {
    if local_settings_at_repository_root(
        memory_root,
        home_dir,
        cfg!(unix),
        settings_entry_owned_by_user,
        Path::is_dir,
    ) {
        memory_root.to_path_buf()
    } else {
        root.to_path_buf()
    }
}

fn local_settings_at_repository_root(
    memory_root: &Path,
    home_dir: &Path,
    has_uid_ownership: bool,
    owned_entry: impl Fn(&Path) -> bool,
    is_directory: impl Fn(&Path) -> bool,
) -> bool {
    if !has_uid_ownership || same_path(memory_root, home_dir) {
        return false;
    }
    let claude = memory_root.join(".claude");
    owned_entry(memory_root)
        && owned_entry(&memory_root.join(".git"))
        && owned_entry(&claude)
        && is_directory(&claude)
}

#[cfg(unix)]
fn settings_entry_owned_by_user(path: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    let Ok(metadata) = std::fs::symlink_metadata(path) else {
        return false;
    };
    !metadata.file_type().is_symlink() && metadata.uid() == unsafe { libc::geteuid() }
}

#[cfg(not(unix))]
fn settings_entry_owned_by_user(_path: &Path) -> bool {
    false
}

fn resolve_auto_memory_for_cwd(
    cwd: &Path,
    env: &MemoryEnvironment,
    warnings: &mut Vec<String>,
) -> AutoMemoryState {
    let roots = settings_roots(cwd, env);
    let (user, user_error) = read_settings(
        &env.config_dir.join("settings.json"),
        "user settings",
        warnings,
    );
    let (project, project_error) = read_settings(
        &roots.working.join(".claude").join("settings.json"),
        "project settings",
        warnings,
    );
    let (local, local_error) = read_settings(
        &roots.local.join(".claude").join("settings.local.json"),
        "local settings",
        warnings,
    );
    let settings = SettingsScopes {
        user,
        project,
        local,
        has_error: user_error || project_error || local_error,
    };
    resolve_auto_memory(&roots.memory, env, &settings, warnings)
}

pub fn discover(cwd: &Path, env: &MemoryEnvironment) -> MemoryListing {
    let SettingsRoots {
        working: root,
        local: local_root,
        ..
    } = settings_roots(cwd, env);
    let ancestors = ancestor_instruction_dirs(cwd);
    let mut warnings = Vec::new();
    let auto_memory = resolve_auto_memory_for_cwd(cwd, env, &mut warnings);

    let mut claude_rows = Vec::new();
    claude_rows.push(memory_file_row(
        "User instructions",
        env.config_dir.join("CLAUDE.md"),
        env,
        "Saved in",
        "Missing: enter creates",
    ));
    for path in collect_markdown_files(&env.config_dir.join("rules"), &mut warnings) {
        claude_rows.push(memory_path_row(
            &display_path(&path, &env.home_dir),
            path,
            "User rule",
        ));
    }
    for dir in &ancestors {
        for path in [dir.join("CLAUDE.md"), dir.join(".claude").join("CLAUDE.md")] {
            if path.is_file() {
                claude_rows.push(memory_file_row(
                    "Parent instructions",
                    path,
                    env,
                    "Claude reads this at",
                    "Missing: enter creates",
                ));
            }
        }
    }
    claude_rows.push(memory_file_row(
        "Project instructions",
        root.join("CLAUDE.md"),
        env,
        "Checked in at",
        "Missing: enter creates",
    ));
    let alternate_project = root.join(".claude").join("CLAUDE.md");
    if alternate_project.exists() {
        claude_rows.push(memory_file_row(
            "Project instructions",
            alternate_project,
            env,
            "Checked in at",
            "Missing: enter creates",
        ));
    }
    let claude_agents = root.join(".claude").join("AGENTS.md");
    if claude_agents.exists() {
        claude_rows.push(memory_file_row(
            "AGENTS.md",
            claude_agents,
            env,
            "Claude reads this only without CLAUDE.md or CLAUDE.local.md at",
            "Missing: enter creates",
        ));
    }
    claude_rows.push(memory_file_row(
        "Local instructions",
        root.join("CLAUDE.local.md"),
        env,
        "Saved in",
        "Missing: enter creates",
    ));
    for path in collect_markdown_files(&root.join(".claude").join("rules"), &mut warnings) {
        claude_rows.push(memory_path_row(
            &display_path(&path, &env.home_dir),
            path,
            "Project rule",
        ));
    }

    let mut claude_seen = HashSet::new();
    let claude_rows = {
        let mut rows = Vec::with_capacity(claude_rows.len());
        for row in claude_rows {
            let path = match &row.action {
                MemoryAction::OpenFile { path } if path.is_file() => Some(path.clone()),
                _ => None,
            };
            rows.push(row);
            if let Some(path) = path {
                // User-scope files are written by the user, so their imports
                // never ask for the project external-import approval.
                let approval_exempt = path.starts_with(&env.config_dir);
                rows.extend(import_rows(
                    &path,
                    &root,
                    approval_exempt,
                    env,
                    &mut claude_seen,
                    0,
                    &mut warnings,
                ));
            }
        }
        rows
    };

    let mut codex_rows = Vec::new();
    let fallbacks = codex_fallback_filenames(env, &root, &mut warnings);
    let user_override = env.codex_home.join("AGENTS.override.md");
    let has_user_override = user_override.is_file();
    if has_user_override {
        codex_rows.push(memory_file_row(
            "User override",
            user_override,
            env,
            "Codex override at",
            "Missing: enter creates",
        ));
    }
    codex_rows.push(memory_file_row(
        "User instructions",
        env.codex_home.join("AGENTS.md"),
        env,
        if has_user_override {
            "Fallback; AGENTS.override.md wins at"
        } else {
            "Saved in"
        },
        "Missing: enter creates",
    ));
    for dir in &ancestors {
        let override_path = dir.join("AGENTS.override.md");
        let has_override = override_path.is_file();
        if has_override {
            codex_rows.push(memory_file_row(
                "Parent override",
                override_path,
                env,
                "Codex override at",
                "Missing: enter creates",
            ));
        }
        let agents = dir.join("AGENTS.md");
        let has_agents = agents.is_file();
        if has_agents {
            codex_rows.push(memory_file_row(
                "Parent instructions",
                agents,
                env,
                if has_override {
                    "Codex fallback; override wins at"
                } else {
                    "Codex reads this at"
                },
                "Missing: enter creates",
            ));
        }
        let has_base = has_override || has_agents;
        for name in &fallbacks {
            let path = dir.join(name);
            if path.is_file() {
                codex_rows.push(memory_file_row(
                    "Parent fallback",
                    path,
                    env,
                    if has_base {
                        "Codex fallback; AGENTS.md wins at"
                    } else {
                        "Codex fallback filename at"
                    },
                    "Missing: enter creates",
                ));
            }
        }
    }
    let project_override = root.join("AGENTS.override.md");
    let has_project_override = project_override.is_file();
    if has_project_override {
        codex_rows.push(memory_file_row(
            "Project override",
            project_override,
            env,
            "Codex override at",
            "Missing: enter creates",
        ));
    }
    codex_rows.push(memory_file_row(
        "Project instructions",
        root.join("AGENTS.md"),
        env,
        if has_project_override {
            "Codex fallback; override wins | Claude reads this only without CLAUDE.md or CLAUDE.local.md at"
        } else {
            "Codex project instructions | Claude reads this only without CLAUDE.md or CLAUDE.local.md at"
        },
        "Missing: enter creates",
    ));
    let has_project_base = has_project_override || root.join("AGENTS.md").is_file();
    for name in &fallbacks {
        let path = root.join(name);
        if path.is_file() {
            codex_rows.push(memory_file_row(
                "Project fallback",
                path,
                env,
                if has_project_base {
                    "Codex fallback; AGENTS.md wins at"
                } else {
                    "Codex fallback filename at"
                },
                "Missing: enter creates",
            ));
        }
    }
    let nested_rows = nested_instruction_rows(&root, &fallbacks, &mut warnings);
    let managed_settings = crate::harness_config::claude_managed_settings_path();
    let settings_rows = memory_settings_rows(
        &root,
        &local_root,
        env,
        managed_settings.as_deref(),
        &mut warnings,
    );
    let subagent_rows = subagent_memory_rows(&root, env, auto_memory.enabled, &mut warnings);
    let mut auto_rows = vec![MemoryRow {
        label: "Auto-memory".to_string(),
        detail: auto_memory_detail(&auto_memory),
        action: MemoryAction::ToggleAutoMemory,
        external_import: false,
    }];
    auto_rows.push(memory_file_row(
        "Auto-memory index",
        auto_memory.directory.join("MEMORY.md"),
        env,
        "Index",
        "Missing: enter creates",
    ));
    if let Ok(entries) = std::fs::read_dir(&auto_memory.directory) {
        let mut topics = entries
            .filter_map(std::result::Result::ok)
            .map(|entry| entry.path())
            .filter(|path| path.is_file())
            .filter(|path| path.file_name().and_then(|name| name.to_str()) != Some("MEMORY.md"))
            .filter(|path| path.extension().and_then(|ext| ext.to_str()) == Some("md"))
            .collect::<Vec<_>>();
        topics.sort();
        if topics.len() > MAX_MEMORY_FILES {
            warnings.push(format!(
                "auto-memory topic list stopped at {MAX_MEMORY_FILES} files"
            ));
            topics.truncate(MAX_MEMORY_FILES);
        }
        for path in topics {
            let label = path
                .file_name()
                .and_then(|name| name.to_str())
                .map(str::to_string)
                .unwrap_or_else(|| display_path(&path, &env.home_dir));
            let detail = format!("Auto-memory topic: {}", display_path(&path, &env.home_dir));
            auto_rows.push(memory_path_row(&label, path, &detail));
        }
    }
    auto_rows.push(MemoryRow {
        label: "Open auto-memory folder".to_string(),
        detail: format!(
            "{} | {}",
            display_path(&auto_memory.directory, &env.home_dir),
            auto_memory.directory_source
        ),
        action: MemoryAction::OpenFolder {
            path: auto_memory.directory.clone(),
        },
        external_import: false,
    });

    let mut sections = vec![
        MemorySection {
            title: "Claude Code",
            rows: claude_rows,
        },
        MemorySection {
            title: "Codex",
            rows: codex_rows,
        },
    ];
    if !nested_rows.is_empty() {
        sections.push(MemorySection {
            title: "Nested instructions",
            rows: nested_rows,
        });
    }
    sections.push(MemorySection {
        title: "Auto memory",
        rows: auto_rows,
    });
    if !settings_rows.is_empty() {
        sections.push(MemorySection {
            title: "Memory settings",
            rows: settings_rows,
        });
    }
    if !subagent_rows.is_empty() {
        sections.push(MemorySection {
            title: "Subagent memory",
            rows: subagent_rows,
        });
    }
    MemoryListing {
        sections,
        auto_memory,
        warnings,
    }
}

/// Rows for files a Claude memory file pulls in with `@path` lines. The list
/// is read-only, resolves relative to the importing file, follows the same
/// five-level limit as Claude, and stops on a cycle. A missing or unreadable
/// import becomes a warning instead of an openable row.
fn import_rows(
    path: &Path,
    project_root: &Path,
    approval_exempt: bool,
    env: &MemoryEnvironment,
    seen: &mut HashSet<PathBuf>,
    depth: usize,
    warnings: &mut Vec<String>,
) -> Vec<MemoryRow> {
    const MAX_IMPORT_DEPTH: usize = 5;
    const MAX_IMPORT_BYTES: u64 = 1_048_576;

    if depth > MAX_IMPORT_DEPTH {
        warnings.push(format!(
            "stopped imports at depth {MAX_IMPORT_DEPTH} in {}",
            display_path(path, &env.home_dir)
        ));
        return Vec::new();
    }
    let Ok(canonical) = std::fs::canonicalize(path) else {
        return Vec::new();
    };
    if !seen.insert(canonical.clone()) {
        return Vec::new();
    }
    let Ok(metadata) = std::fs::metadata(&canonical) else {
        return Vec::new();
    };
    if !metadata.is_file() {
        return Vec::new();
    }
    if metadata.len() > MAX_IMPORT_BYTES {
        warnings.push(format!(
            "skipped imports in {}: file is larger than 1 MiB",
            display_path(&canonical, &env.home_dir)
        ));
        return Vec::new();
    }
    let Ok(text) = std::fs::read_to_string(&canonical) else {
        warnings.push(format!(
            "skipped imports in {}: file is not readable UTF-8",
            display_path(&canonical, &env.home_dir)
        ));
        return Vec::new();
    };
    let parent = canonical.parent().unwrap_or(project_root);
    let mut rows = Vec::new();
    for line in text.lines() {
        let Some(raw) = line.trim().strip_prefix('@') else {
            continue;
        };
        let target = raw.trim();
        if target.is_empty() || target.starts_with("http://") || target.starts_with("https://") {
            continue;
        }
        let resolved = if let Some(rest) = target.strip_prefix("~/") {
            env.home_dir.join(rest)
        } else if Path::new(target).is_absolute() {
            PathBuf::from(target)
        } else {
            parent.join(target)
        };
        let Ok(imported) = std::fs::canonicalize(&resolved) else {
            warnings.push(format!(
                "missing import {target} in {}",
                display_path(&canonical, &env.home_dir)
            ));
            continue;
        };
        if !imported.is_file() {
            warnings.push(format!(
                "import {target} in {} is not a file",
                display_path(&canonical, &env.home_dir)
            ));
            continue;
        }
        let label = if let Ok(relative) = imported.strip_prefix(project_root) {
            format!("L {}", relative.display())
        } else {
            format!("L {}", display_path(&imported, &env.home_dir))
        };
        let importer = if let Ok(relative) = canonical.strip_prefix(project_root) {
            relative.display().to_string()
        } else {
            display_path(&canonical, &env.home_dir)
        };
        let external = !approval_exempt && imported.strip_prefix(project_root).is_err();
        rows.push(memory_import_row(
            &label,
            imported.clone(),
            &format!("@-imported by {importer}"),
            external,
        ));
        rows.extend(import_rows(
            &imported,
            project_root,
            approval_exempt,
            env,
            seen,
            depth + 1,
            warnings,
        ));
    }
    rows
}

/// One row for an existing settings file. A symlinked, non-regular, or
/// oversized file is named in a warning and stays closed, matching the
/// harness settings reader.
fn settings_file_row(
    label: &str,
    path: &Path,
    env: &MemoryEnvironment,
    detail: &str,
    warnings: &mut Vec<String>,
) -> Option<MemoryRow> {
    const MAX_SETTINGS_BYTES: u64 = 1_048_576;
    let metadata = match std::fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return None,
        Err(_) => return None,
    };
    if metadata.file_type().is_symlink()
        || !metadata.is_file()
        || metadata.len() > MAX_SETTINGS_BYTES
    {
        warnings.push(format!(
            "skipped memory settings file {} because it is not a regular file",
            display_path(path, &env.home_dir)
        ));
        return None;
    }
    Some(memory_path_row(
        label,
        path.to_path_buf(),
        &format!("{detail} {}", display_path(path, &env.home_dir)),
    ))
}

/// Existing Claude settings files that decide memory behavior. Only files
/// that already exist are listed, so Enter never creates an empty JSON file.
fn memory_settings_rows(
    root: &Path,
    local_root: &Path,
    env: &MemoryEnvironment,
    managed_path: Option<&Path>,
    warnings: &mut Vec<String>,
) -> Vec<MemoryRow> {
    let mut rows = Vec::new();
    for (label, path, detail) in [
        (
            "User settings",
            env.config_dir.join("settings.json"),
            "Memory settings at",
        ),
        (
            "Project settings",
            root.join(".claude").join("settings.json"),
            "Project memory settings at",
        ),
        (
            "Local settings",
            local_root.join(".claude").join("settings.local.json"),
            "Local memory settings at",
        ),
    ] {
        if let Some(row) = settings_file_row(label, &path, env, detail, warnings) {
            rows.push(row);
        }
    }
    if let Some(path) = managed_path {
        if let Some(row) = settings_file_row(
            "Managed settings",
            path,
            env,
            "Administrator settings at",
            warnings,
        ) {
            rows.push(row);
        }
    }
    rows
}

/// Directory component from an agent's `name` frontmatter or file stem. A
/// path separator or a dot segment would escape the memory root, so it is
/// refused instead of silently normalized.
fn safe_agent_component(name: &str) -> Option<&str> {
    let name = name.trim();
    if name.is_empty() || matches!(name, "." | "..") || name.contains(['/', '\\', '\0']) {
        return None;
    }
    Some(name)
}

/// Reads `name` and `memory` from a Claude agent definition. A missing
/// frontmatter block, a missing memory field, or an unknown scope has no
/// subagent memory directory.
fn agent_memory_scope(path: &Path) -> Option<(String, String)> {
    const MAX_AGENT_BYTES: u64 = 1_048_576;
    if std::fs::metadata(path).ok()?.len() > MAX_AGENT_BYTES {
        return None;
    }
    let text = std::fs::read_to_string(path).ok()?;
    let mut lines = text.lines();
    if lines.next()?.trim() != "---" {
        return None;
    }
    let mut front = Vec::new();
    for line in lines {
        if line.trim() == "---" {
            break;
        }
        front.push(line);
    }
    let scope = crate::frontmatter::value_from_lines(&front, "memory")?
        .trim()
        .to_ascii_lowercase();
    if !matches!(scope.as_str(), "user" | "project" | "local") {
        return None;
    }
    let name = crate::frontmatter::value_from_lines(&front, "name").or_else(|| {
        path.file_stem()
            .and_then(|stem| stem.to_str())
            .map(str::to_string)
    })?;
    Some((name, scope))
}

fn collect_agent_files(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut files: Vec<PathBuf> = entries
        .filter_map(std::result::Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.is_file())
        .filter(|path| path.extension().and_then(|ext| ext.to_str()) == Some("md"))
        .collect();
    files.sort();
    files
}

/// One folder row per agent definition that declares a persistent memory
/// scope. Claude creates the folder on the agent's first turn; opening the
/// row creates it early, like the auto-memory folder row.
fn subagent_memory_rows(
    root: &Path,
    env: &MemoryEnvironment,
    auto_memory_enabled: bool,
    warnings: &mut Vec<String>,
) -> Vec<MemoryRow> {
    let mut rows = Vec::new();
    let mut seen = HashSet::new();
    for dir in [
        env.config_dir.join("agents"),
        root.join(".claude").join("agents"),
    ] {
        for path in collect_agent_files(&dir) {
            let Some((name, scope)) = agent_memory_scope(&path) else {
                continue;
            };
            let Some(component) = safe_agent_component(&name) else {
                warnings.push(format!(
                    "skipped agent memory with an unsafe name {name:?} in {}",
                    path.display()
                ));
                continue;
            };
            let memory_dir = match scope.as_str() {
                "user" => env.config_dir.join("agent-memory").join(component),
                "project" => root.join(".claude").join("agent-memory").join(component),
                _ => root
                    .join(".claude")
                    .join("agent-memory-local")
                    .join(component),
            };
            if !seen.insert((component.to_string(), scope.clone())) {
                continue;
            }
            rows.push(MemoryRow {
                label: format!("subagent {component}"),
                detail: format!(
                    "{scope} scope | from {}",
                    display_path(&path, &env.home_dir)
                ),
                action: MemoryAction::OpenFolder { path: memory_dir },
                external_import: false,
            });
        }
    }
    if !auto_memory_enabled && !rows.is_empty() {
        warnings.push("subagent memory is inactive because auto-memory is off".into());
    }
    rows
}

fn auto_memory_detail(state: &AutoMemoryState) -> String {
    let user = match state.user_enabled {
        Some(true) => "user on",
        Some(false) => "user off",
        None => "user unset",
    };
    let effective = if state.enabled { "on" } else { "off" };
    let mut detail = format!("{user} | effective {effective} | {}", state.enabled_source);
    if !state.can_toggle {
        if let Some(reason) = state.read_only_reason.as_deref() {
            detail.push_str(&format!(" | read-only: {reason}"));
        }
    }
    detail
}

fn memory_file_row(
    label: &str,
    path: PathBuf,
    env: &MemoryEnvironment,
    existing_detail: &str,
    missing_detail: &str,
) -> MemoryRow {
    let exists = path.is_file();
    let detail = if exists {
        format!("{existing_detail} {}", display_path(&path, &env.home_dir))
    } else {
        format!("{missing_detail} | {}", display_path(&path, &env.home_dir))
    };
    MemoryRow {
        label: label.to_string(),
        detail,
        action: MemoryAction::OpenFile { path },
        external_import: false,
    }
}

fn memory_path_row(label: &str, path: PathBuf, detail: &str) -> MemoryRow {
    MemoryRow {
        label: label.to_string(),
        detail: detail.to_string(),
        action: MemoryAction::OpenFile { path },
        external_import: false,
    }
}

fn memory_import_row(label: &str, path: PathBuf, detail: &str, external: bool) -> MemoryRow {
    let (label, detail) = if external {
        (
            format!("external {label}"),
            format!("{detail} | external import"),
        )
    } else {
        (label.to_string(), detail.to_string())
    };
    MemoryRow {
        label,
        detail,
        action: MemoryAction::OpenFile { path },
        external_import: external,
    }
}

fn resolve_auto_memory(
    root: &Path,
    env: &MemoryEnvironment,
    settings: &SettingsScopes,
    warnings: &mut Vec<String>,
) -> AutoMemoryState {
    for (settings, source) in [
        (&settings.user, "user settings"),
        (&settings.project, "project settings"),
        (&settings.local, "local settings"),
    ] {
        setting_type_warnings(settings, source, warnings);
    }
    let mut enabled = true;
    let mut enabled_source = "default".to_string();
    let user_enabled = setting_bool(&settings.user, "user settings").map(|(value, _)| value);
    let mut can_toggle = true;
    let mut read_only_reason = None;
    if settings.has_error {
        can_toggle = false;
        read_only_reason = Some("fix malformed or non-regular settings first".to_string());
    }
    if let Some(forced) = env.disable_auto_memory {
        enabled = !forced;
        enabled_source = "CLAUDE_CODE_DISABLE_AUTO_MEMORY".to_string();
        can_toggle = false;
        read_only_reason = Some(if forced {
            "environment disables auto memory".to_string()
        } else {
            "environment forces auto memory on".to_string()
        });
    } else if env.remote && env.remote_memory_dir.is_none() {
        enabled = false;
        enabled_source = "remote session".to_string();
        can_toggle = false;
        read_only_reason = Some("start a local session to enable auto memory".to_string());
    } else if let Some((value, source)) = setting_bool(&settings.local, "local settings")
        .or_else(|| setting_bool(&settings.project, "project settings"))
        .or_else(|| setting_bool(&settings.user, "user settings"))
    {
        enabled = value;
        enabled_source = source.to_string();
    }

    let (mut directory, mut directory_source) = default_auto_memory_dir(root, env, warnings);
    let mut cowork_applied = false;
    if let Some(path) = env.cowork_memory_path.as_deref() {
        if let Some(path) = absolute_setting_path(path, &env.home_dir) {
            directory = path;
            directory_source = "CLAUDE_COWORK_MEMORY_PATH_OVERRIDE".to_string();
            cowork_applied = true;
        } else {
            warnings.push(
                "CLAUDE_COWORK_MEMORY_PATH_OVERRIDE must be absolute or start with ~/".to_string(),
            );
        }
    }
    if !cowork_applied {
        if let Some((value, source)) = setting_string(&settings.user, "user settings") {
            if let Some(path) = absolute_setting_path(Path::new(&value), &env.home_dir) {
                directory = path;
                directory_source = format!("autoMemoryDirectory in {source}");
            } else {
                warnings.push(format!(
                    "autoMemoryDirectory in {source} must be absolute or start with ~/"
                ));
            }
        }
    }
    for (settings, source) in [
        (&settings.local, "local settings"),
        (&settings.project, "project settings"),
    ] {
        if setting_string(settings, source).is_some() {
            warnings.push(format!(
                "autoMemoryDirectory in {source} is not applied; Baton does not model workspace trust"
            ));
        }
    }

    AutoMemoryState {
        enabled,
        enabled_source,
        user_enabled,
        directory,
        directory_source,
        can_toggle,
        read_only_reason,
    }
}

fn default_auto_memory_dir(
    root: &Path,
    env: &MemoryEnvironment,
    warnings: &mut Vec<String>,
) -> (PathBuf, String) {
    let (base, source) = match env.remote_memory_dir.as_deref() {
        Some(path) if path.is_absolute() => (path.to_path_buf(), "remote memory base".to_string()),
        Some(_) => {
            warnings.push("CLAUDE_CODE_REMOTE_MEMORY_DIR must be an absolute path".to_string());
            (env.config_dir.clone(), "default project memory".to_string())
        }
        None => (env.config_dir.clone(), "default project memory".to_string()),
    };
    let project = project_dir_name(env, warnings).unwrap_or_else(|| encode_project_path(root));
    (base.join("projects").join(project).join("memory"), source)
}

fn project_dir_name(env: &MemoryEnvironment, warnings: &mut Vec<String>) -> Option<String> {
    let name = env.project_dir_name.as_deref()?;
    if !env.config_dir_is_explicit {
        warnings
            .push("CLAUDE_CODE_PROJECT_DIR_NAME is ignored without CLAUDE_CONFIG_DIR".to_string());
        return None;
    }
    let lower = name.to_ascii_lowercase();
    let reserved = matches!(
        lower.as_str(),
        "con"
            | "prn"
            | "aux"
            | "nul"
            | "com1"
            | "com2"
            | "com3"
            | "com4"
            | "com5"
            | "com6"
            | "com7"
            | "com8"
            | "com9"
            | "lpt1"
            | "lpt2"
            | "lpt3"
            | "lpt4"
            | "lpt5"
            | "lpt6"
            | "lpt7"
            | "lpt8"
            | "lpt9"
            | "com0"
            | "lpt0"
    );
    if !(1..=64).contains(&name.len())
        || !name
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || matches!(character, '-' | '_'))
        || reserved
    {
        warnings.push(
            "CLAUDE_CODE_PROJECT_DIR_NAME must be 1-64 letters, digits, hyphens, or underscores and not a Windows device name"
                .to_string(),
        );
        return None;
    }
    Some(name.to_string())
}

fn encode_project_path(root: &Path) -> String {
    let canonical = std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    let text = canonical.to_string_lossy();
    let sanitized = text
        .chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() {
                character
            } else {
                '-'
            }
        })
        .collect::<String>();
    if sanitized.len() > 200 {
        let prefix = sanitized.chars().take(200).collect::<String>();
        format!("{prefix}-{}", path_hash(&text))
    } else {
        sanitized
    }
}

fn path_hash(path: &str) -> String {
    let mut hash = 0u32;
    for unit in path.encode_utf16() {
        hash = hash.wrapping_mul(31).wrapping_add(u32::from(unit));
    }
    let mut value = hash;
    if value == 0 {
        return "0".to_string();
    }
    let mut encoded = String::new();
    while value > 0 {
        let digit = (value % 36) as u8;
        encoded.insert(
            0,
            match digit {
                0..=9 => char::from(b'0' + digit),
                _ => char::from(b'a' + digit - 10),
            },
        );
        value /= 36;
    }
    encoded
}

fn absolute_setting_path(path: &Path, home: &Path) -> Option<PathBuf> {
    let text = path.to_str()?;
    if let Some(rest) = text.strip_prefix("~/") {
        return Some(home.join(rest));
    }
    path.is_absolute().then(|| path.to_path_buf())
}

fn same_path(left: &Path, right: &Path) -> bool {
    let left = std::fs::canonicalize(left).unwrap_or_else(|_| left.to_path_buf());
    let right = std::fs::canonicalize(right).unwrap_or_else(|_| right.to_path_buf());
    left == right
}

fn setting_bool(settings: &Option<Value>, source: &'static str) -> Option<(bool, &'static str)> {
    settings
        .as_ref()
        .and_then(Value::as_object)
        .and_then(|object| object.get("autoMemoryEnabled"))
        .and_then(Value::as_bool)
        .map(|value| (value, source))
}

fn setting_string(
    settings: &Option<Value>,
    source: &'static str,
) -> Option<(String, &'static str)> {
    settings
        .as_ref()
        .and_then(Value::as_object)
        .and_then(|object| object.get("autoMemoryDirectory"))
        .and_then(Value::as_str)
        .map(|value| (value.to_string(), source))
}

fn setting_type_warnings(settings: &Option<Value>, source: &str, warnings: &mut Vec<String>) {
    let Some(object) = settings.as_ref().and_then(Value::as_object) else {
        return;
    };
    if object
        .get("autoMemoryEnabled")
        .is_some_and(|value| !value.is_boolean())
    {
        warnings.push(format!(
            "autoMemoryEnabled in {source} must be true or false"
        ));
    }
    if object
        .get("autoMemoryDirectory")
        .is_some_and(|value| !value.is_string())
    {
        warnings.push(format!("autoMemoryDirectory in {source} must be a string"));
    }
}

fn read_settings(path: &Path, label: &str, warnings: &mut Vec<String>) -> (Option<Value>, bool) {
    let metadata = match std::fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return (None, false),
        Err(error) => {
            warnings.push(format!("cannot inspect {}: {error}", path.display()));
            return (None, true);
        }
    };
    if !metadata.file_type().is_file() {
        warnings.push(format!("{label} {} is not a regular file", path.display()));
        return (None, true);
    }
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) => {
            warnings.push(format!("cannot read {}: {error}", path.display()));
            return (None, true);
        }
    };
    match serde_json::from_str::<Value>(&text) {
        Ok(Value::Object(object)) => (Some(Value::Object(object)), false),
        Ok(_) => {
            warnings.push(format!("{label} {} is not a JSON object", path.display()));
            (None, true)
        }
        Err(error) => {
            warnings.push(format!("cannot parse {}: {error}", path.display()));
            (None, true)
        }
    }
}

struct NestedScan {
    files: Vec<PathBuf>,
    directories: usize,
    truncated: bool,
    depth_limited: bool,
    directory_limited: bool,
}

/// Lists instruction files below the working directory, which both harnesses
/// read when work enters that directory. The scan is bounded at every level so
/// opening `/memory` in a large repository stays cheap.
fn nested_instruction_rows(
    root: &Path,
    fallbacks: &[String],
    warnings: &mut Vec<String>,
) -> Vec<MemoryRow> {
    let mut scan = NestedScan {
        files: Vec::new(),
        directories: 0,
        truncated: false,
        depth_limited: false,
        directory_limited: false,
    };
    walk_nested_instructions(root, fallbacks, 0, &mut scan, warnings);
    if scan.truncated {
        warnings.push(format!(
            "nested instruction list stopped at {MAX_NESTED_INSTRUCTION_FILES} files"
        ));
    }
    if scan.depth_limited {
        warnings.push(format!(
            "nested instruction scan stopped at depth {MAX_NESTED_DEPTH}"
        ));
    }
    if scan.directory_limited {
        warnings.push(format!(
            "nested instruction scan stopped at {MAX_NESTED_DIRECTORIES} directories"
        ));
    }
    scan.files
        .into_iter()
        .map(|path| {
            let relative = path.strip_prefix(root).unwrap_or(&path).to_path_buf();
            let directory = relative
                .parent()
                .filter(|parent| !parent.as_os_str().is_empty())
                .map(|parent| parent.display().to_string())
                .unwrap_or_else(|| ".".to_string());
            let name = path
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or_default();
            let detail = if name == "CLAUDE.md" {
                format!("Claude reads this when work enters {directory}")
            } else {
                format!("Codex reads this when work enters {directory}")
            };
            memory_path_row(&relative.display().to_string(), path.clone(), &detail)
        })
        .collect()
}

fn walk_nested_instructions(
    directory: &Path,
    fallbacks: &[String],
    depth: usize,
    scan: &mut NestedScan,
    warnings: &mut Vec<String>,
) {
    if scan.truncated || scan.directory_limited {
        return;
    }
    if depth > MAX_NESTED_DEPTH {
        scan.depth_limited = true;
        return;
    }
    let entries = match std::fs::read_dir(directory) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return,
        Err(error) => {
            warnings.push(format!("cannot read {}: {error}", directory.display()));
            return;
        }
    };
    let mut entries = entries
        .filter_map(std::result::Result::ok)
        .collect::<Vec<_>>();
    entries.sort_by_key(std::fs::DirEntry::file_name);
    for entry in entries {
        if scan.truncated || scan.directory_limited {
            return;
        }
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        let path = entry.path();
        let file_type = match entry.file_type() {
            Ok(file_type) => file_type,
            Err(error) => {
                warnings.push(format!("cannot inspect {}: {error}", path.display()));
                continue;
            }
        };
        // Never follow a link: a linked directory can leave the project or
        // loop back into it.
        if file_type.is_symlink() {
            continue;
        }
        if file_type.is_dir() {
            if name.starts_with('.') || NESTED_SKIP_DIRECTORIES.contains(&name.as_str()) {
                continue;
            }
            scan.directories += 1;
            if scan.directories > MAX_NESTED_DIRECTORIES {
                scan.directory_limited = true;
                return;
            }
            walk_nested_instructions(&path, fallbacks, depth + 1, scan, warnings);
            continue;
        }
        if !file_type.is_file() {
            continue;
        }
        // The working directory's own files already have rows above.
        if depth == 0 {
            continue;
        }
        if !is_nested_instruction_name(&name, fallbacks) {
            continue;
        }
        if scan.files.len() >= MAX_NESTED_INSTRUCTION_FILES {
            scan.truncated = true;
            return;
        }
        scan.files.push(path);
    }
}

fn is_nested_instruction_name(name: &str, fallbacks: &[String]) -> bool {
    name == "CLAUDE.md" || name == "AGENTS.md" || fallbacks.iter().any(|fallback| fallback == name)
}

fn collect_markdown_files(root: &Path, warnings: &mut Vec<String>) -> Vec<PathBuf> {
    let mut files = Vec::new();
    if let Ok(metadata) = std::fs::symlink_metadata(root) {
        if metadata.file_type().is_symlink() {
            warnings.push(format!(
                "memory rule directory is a symlink; not followed: {}",
                root.display()
            ));
            return files;
        }
    }
    let mut truncated = false;
    let mut depth_limited = false;
    let rule_root = std::fs::canonicalize(root).ok();
    collect_markdown_files_inner(
        root,
        rule_root.as_deref(),
        0,
        &mut files,
        &mut truncated,
        &mut depth_limited,
        warnings,
    );
    if truncated {
        warnings.push(format!(
            "memory file list stopped at {MAX_MEMORY_FILES} files"
        ));
    }
    if depth_limited {
        warnings.push(format!(
            "memory rule scan stopped at depth {MAX_RULE_DEPTH}"
        ));
    }
    files
}

fn collect_markdown_files_inner(
    directory: &Path,
    rule_root: Option<&Path>,
    depth: usize,
    files: &mut Vec<PathBuf>,
    truncated: &mut bool,
    depth_limited: &mut bool,
    warnings: &mut Vec<String>,
) {
    if *truncated {
        return;
    }
    if depth > MAX_RULE_DEPTH {
        *depth_limited = true;
        return;
    }
    let entries = match std::fs::read_dir(directory) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return,
        Err(error) => {
            warnings.push(format!("cannot read {}: {error}", directory.display()));
            return;
        }
    };
    let mut entries = entries
        .filter_map(std::result::Result::ok)
        .collect::<Vec<_>>();
    entries.sort_by_key(std::fs::DirEntry::file_name);
    for entry in entries {
        if files.len() >= MAX_MEMORY_FILES {
            *truncated = true;
            return;
        }
        let path = entry.path();
        let file_type = match entry.file_type() {
            Ok(file_type) => file_type,
            Err(error) => {
                warnings.push(format!("cannot inspect {}: {error}", path.display()));
                continue;
            }
        };
        if file_type.is_dir() {
            collect_markdown_files_inner(
                &path,
                rule_root,
                depth + 1,
                files,
                truncated,
                depth_limited,
                warnings,
            );
        } else if file_type.is_symlink() {
            if path.extension().and_then(|ext| ext.to_str()) != Some("md") {
                continue;
            }
            let Some(root) = rule_root else {
                continue;
            };
            match std::fs::canonicalize(&path) {
                Ok(target) if target.is_file() && target.starts_with(root) => files.push(path),
                Ok(target) if target.is_file() => warnings.push(format!(
                    "ignored memory rule symlink outside {}: {}",
                    root.display(),
                    path.display()
                )),
                Ok(_) => warnings.push(format!(
                    "ignored memory rule symlink that is not a file: {}",
                    path.display()
                )),
                Err(error) => warnings.push(format!(
                    "ignored memory rule symlink that cannot be resolved: {}: {error}",
                    path.display()
                )),
            }
        } else if file_type.is_file() && path.extension().and_then(|ext| ext.to_str()) == Some("md")
        {
            files.push(path);
        }
    }
}

fn working_root(cwd: &Path) -> PathBuf {
    std::fs::canonicalize(cwd).unwrap_or_else(|_| cwd.to_path_buf())
}

/// Directories between the project identity root and `cwd`, outermost first.
/// `cwd` itself is excluded because the project rows already cover it. A path
/// outside a repository has no bounded parent chain, so it returns nothing
/// instead of walking to the filesystem root.
/// Extra filenames Codex tries after `AGENTS.override.md` and `AGENTS.md` at
/// each level. The user config supplies the base list; a trusted project's
/// `.codex/config.toml` replaces it, matching Codex's layered config. Every
/// entry is validated the way Codex validates it and capped so one config
/// cannot flood the picker.
fn codex_fallback_filenames(
    env: &MemoryEnvironment,
    root: &Path,
    warnings: &mut Vec<String>,
) -> Vec<String> {
    let user_path = env.codex_home.join("config.toml");
    let user = read_codex_table(&user_path, warnings, false);
    let user_fallbacks = user
        .as_ref()
        .and_then(|table| table.get("project_doc_fallback_filenames"));
    let project_path = root.join(".codex").join("config.toml");
    if !project_path.exists() {
        return validated_codex_fallbacks(user_fallbacks);
    }
    let Some(project) = read_codex_table(&project_path, warnings, true) else {
        return validated_codex_fallbacks(user_fallbacks);
    };
    if !codex_project_is_trusted(user.as_ref(), root) {
        warnings.push(format!(
            "{} is disabled until Codex trusts this project",
            project_path.display()
        ));
        return validated_codex_fallbacks(user_fallbacks);
    }
    match project.get("project_doc_fallback_filenames") {
        Some(values) => validated_codex_fallbacks(Some(values)),
        None => validated_codex_fallbacks(user_fallbacks),
    }
}

fn read_codex_table(path: &Path, warnings: &mut Vec<String>, strict: bool) -> Option<toml::Table> {
    if strict {
        let metadata = match std::fs::symlink_metadata(path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return None,
            Err(error) => {
                warnings.push(format!("cannot read {}: {error}", path.display()));
                return None;
            }
        };
        if metadata.file_type().is_symlink() {
            warnings.push(format!("{} must not be a symlink", path.display()));
            return None;
        }
        if !metadata.file_type().is_file() {
            warnings.push(format!("{} is not a regular file", path.display()));
            return None;
        }
        if metadata.len() > 64 * 1024 {
            warnings.push(format!("{} is larger than 64 KiB", path.display()));
            return None;
        }
    }
    let contents = match std::fs::read_to_string(path) {
        Ok(contents) => contents,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return None,
        Err(error) => {
            warnings.push(format!("cannot read {}: {error}", path.display()));
            return None;
        }
    };
    match toml::from_str::<toml::Table>(&contents) {
        Ok(table) => Some(table),
        Err(error) => {
            warnings.push(format!("cannot parse {}: {error}", path.display()));
            None
        }
    }
}

fn codex_project_is_trusted(user: Option<&toml::Table>, root: &Path) -> bool {
    let Some(projects) = user
        .and_then(|table| table.get("projects"))
        .and_then(toml::Value::as_table)
    else {
        return false;
    };
    let root = std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    projects.iter().any(|(key, value)| {
        let path = Path::new(key);
        let path = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        path == root && value.get("trust_level").and_then(toml::Value::as_str) == Some("trusted")
    })
}

fn validated_codex_fallbacks(values: Option<&toml::Value>) -> Vec<String> {
    const MAX_CODEX_FALLBACKS: usize = 20;
    let Some(values) = values.and_then(toml::Value::as_array) else {
        return Vec::new();
    };
    let mut names: Vec<String> = Vec::new();
    for value in values {
        let Some(name) = value.as_str().map(str::trim) else {
            continue;
        };
        if name.is_empty() || matches!(name, "." | "..") || name.contains(['/', '\0']) {
            continue;
        }
        #[cfg(windows)]
        if name.contains(['\\', ':']) {
            continue;
        }
        if name == "AGENTS.md" || name == "AGENTS.override.md" {
            continue;
        }
        if names.iter().any(|existing| existing == name) {
            continue;
        }
        names.push(name.to_string());
        if names.len() >= MAX_CODEX_FALLBACKS {
            break;
        }
    }
    names
}

fn ancestor_instruction_dirs(cwd: &Path) -> Vec<PathBuf> {
    let cwd = std::fs::canonicalize(cwd).unwrap_or_else(|_| cwd.to_path_buf());
    let Some(anchor) = crate::worktree::project_identity_root(&cwd) else {
        return Vec::new();
    };
    let anchor = std::fs::canonicalize(&anchor).unwrap_or(anchor);
    if cwd == anchor || !cwd.starts_with(&anchor) {
        return Vec::new();
    }
    let mut dirs = Vec::new();
    let mut current = cwd.parent();
    while let Some(dir) = current {
        if !dir.starts_with(&anchor) {
            break;
        }
        dirs.push(dir.to_path_buf());
        if dir == anchor {
            break;
        }
        current = dir.parent();
    }
    dirs.reverse();
    dirs
}

fn display_path(path: &Path, home: &Path) -> String {
    let rendered = path.to_string_lossy();
    if let Ok(relative) = path.strip_prefix(home) {
        if relative.as_os_str().is_empty() {
            "~".to_string()
        } else {
            format!("~/{}", relative.display())
        }
    } else {
        rendered.into_owned()
    }
}

pub fn ensure_memory_file(path: &Path) -> Result<()> {
    match std::fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_file() => return Ok(()),
        Ok(metadata) if metadata.file_type().is_symlink() && path.is_file() => return Ok(()),
        Ok(_) => anyhow::bail!("{} is not a regular file", path.display()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => {
            return Err(error).with_context(|| format!("cannot inspect {}", path.display()))
        }
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("cannot create {}", parent.display()))?;
    }
    let header = path
        .file_name()
        .and_then(|name| name.to_str())
        .map(|name| format!("# {name}\n\n"))
        .unwrap_or_default();
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    match options.open(path) {
        Ok(mut file) => {
            file.write_all(header.as_bytes())?;
            file.sync_all()?;
            Ok(())
        }
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists && path.is_file() => Ok(()),
        Err(error) => Err(error).with_context(|| format!("cannot create {}", path.display())),
    }
}

pub fn ensure_memory_dir(path: &Path) -> Result<()> {
    std::fs::create_dir_all(path).with_context(|| format!("cannot create {}", path.display()))?;
    if !path.is_dir() {
        anyhow::bail!("{} is not a directory", path.display());
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AutoMemoryPaths {
    pub claude: PathBuf,
    pub codex: PathBuf,
}

fn write_auto_memory_temp(path: &Path, contents: &str) -> Result<PathBuf> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("cannot create {}", parent.display()))?;
    }
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("config");
    let temp = path.with_file_name(format!(
        ".{name}.{}.{}.tmp",
        std::process::id(),
        uuid::Uuid::new_v4()
    ));
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options
        .open(&temp)
        .with_context(|| format!("cannot write {}", temp.display()))?;
    file.write_all(contents.as_bytes())?;
    file.sync_all()?;
    Ok(temp)
}

pub fn toggle_auto_memory(env: &MemoryEnvironment, enabled: bool) -> Result<AutoMemoryPaths> {
    if env.disable_auto_memory.is_some() {
        anyhow::bail!("CLAUDE_CODE_DISABLE_AUTO_MEMORY controls this session");
    }
    if enabled && env.remote && env.remote_memory_dir.is_none() {
        anyhow::bail!("start a local session to enable auto memory");
    }
    let claude_path = env.config_dir.join("settings.json");
    let codex_path = env.codex_home.join("config.toml");
    if let Ok(metadata) = std::fs::symlink_metadata(&claude_path) {
        if !metadata.file_type().is_file() {
            anyhow::bail!("{} is not a regular file", claude_path.display());
        }
    }
    if let Ok(metadata) = std::fs::symlink_metadata(&codex_path) {
        if !metadata.file_type().is_file() {
            anyhow::bail!("{} is not a regular file", codex_path.display());
        }
    }
    let mut object = if claude_path.is_file() {
        let text = std::fs::read_to_string(&claude_path)
            .with_context(|| format!("cannot read {}", claude_path.display()))?;
        match serde_json::from_str::<Value>(&text)
            .with_context(|| format!("cannot parse {}", claude_path.display()))?
        {
            Value::Object(object) => object,
            _ => anyhow::bail!("{} is not a JSON object", claude_path.display()),
        }
    } else {
        Map::new()
    };
    object.insert("autoMemoryEnabled".to_string(), Value::Bool(enabled));
    let codex_text = if codex_path.is_file() {
        std::fs::read_to_string(&codex_path)
            .with_context(|| format!("cannot read {}", codex_path.display()))?
    } else {
        String::new()
    };
    let mut codex_document = if codex_text.trim().is_empty() {
        toml_edit::DocumentMut::new()
    } else {
        codex_text
            .parse::<toml_edit::DocumentMut>()
            .with_context(|| format!("{} is not valid TOML", codex_path.display()))?
    };
    let memories = codex_document
        .entry("memories")
        .or_insert(toml_edit::Item::Table(toml_edit::Table::new()));
    if memories.is_inline_table() {
        let owned = memories.clone();
        if let Ok(table) = owned.into_table() {
            *memories = toml_edit::Item::Table(table);
        }
    }
    let Some(memories) = memories.as_table_mut() else {
        anyhow::bail!("memories in {} is not a table", codex_path.display());
    };
    memories["generate_memories"] = toml_edit::value(enabled);
    memories["use_memories"] = toml_edit::value(enabled);
    let claude_contents = format!(
        "{}\n",
        serde_json::to_string_pretty(&Value::Object(object))?
    );
    let codex_contents = codex_document.to_string();
    let claude_temp = write_auto_memory_temp(&claude_path, &claude_contents)?;
    let codex_temp = match write_auto_memory_temp(&codex_path, &codex_contents) {
        Ok(temp) => temp,
        Err(error) => {
            let _ = std::fs::remove_file(&claude_temp);
            return Err(error);
        }
    };
    let result = (|| -> Result<()> {
        std::fs::rename(&codex_temp, &codex_path)
            .with_context(|| format!("cannot replace {}", codex_path.display()))?;
        std::fs::rename(&claude_temp, &claude_path)
            .with_context(|| format!("cannot replace {}", claude_path.display()))?;
        #[cfg(unix)]
        for path in [&claude_path, &codex_path] {
            if let Some(parent) = path.parent() {
                std::fs::File::open(parent)?.sync_all()?;
            }
        }
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&claude_temp);
        let _ = std::fs::remove_file(&codex_temp);
    }
    result?;
    Ok(AutoMemoryPaths {
        claude: claude_path,
        codex: codex_path,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn environment(root: &Path) -> MemoryEnvironment {
        MemoryEnvironment::for_test(root.join("claude"), root.join("codex"), root.to_path_buf())
    }

    #[test]
    fn claude_imports_are_listed_under_the_importing_file() {
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        std::fs::write(root.join("CLAUDE.md"), "@AGENTS.md\n").unwrap();
        std::fs::write(root.join("AGENTS.md"), "agents\n").unwrap();
        let env = environment(&root);
        let listing = discover(&root, &env);
        let (_, row) = listing
            .rows()
            .into_iter()
            .find(|(_, row)| row.label == "L AGENTS.md")
            .expect("imported AGENTS.md row");
        assert!(
            row.detail.contains("@-imported by CLAUDE.md"),
            "{}",
            row.detail
        );
        assert!(matches!(row.action, MemoryAction::OpenFile { .. }));
    }

    #[test]
    fn an_import_outside_the_project_is_marked_external() {
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let project = root.join("project");
        std::fs::create_dir_all(&project).unwrap();
        std::fs::write(root.join("outside.md"), "outside\n").unwrap();
        std::fs::write(project.join("CLAUDE.md"), "@../outside.md\n@AGENTS.md\n").unwrap();
        std::fs::write(project.join("AGENTS.md"), "inside\n").unwrap();
        let env = environment(&root);
        let listing = discover(&project, &env);
        let rows = listing.rows();
        let outside = rows
            .iter()
            .find(|(_, row)| row.label.ends_with("outside.md"))
            .map(|(_, row)| *row)
            .expect("external import row");
        assert!(outside.external_import);
        assert!(
            outside.detail.contains("external import"),
            "{}",
            outside.detail
        );
        let inside = rows
            .iter()
            .find(|(_, row)| row.label == "L AGENTS.md")
            .map(|(_, row)| *row)
            .expect("inside import row");
        assert!(!inside.external_import);
    }

    #[test]
    fn a_user_scope_import_does_not_require_project_approval() {
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let project = root.join("project");
        std::fs::create_dir_all(&project).unwrap();
        let env = environment(&root);
        std::fs::create_dir_all(&env.config_dir).unwrap();
        std::fs::write(env.config_dir.join("CLAUDE.md"), "@rules/style.md\n").unwrap();
        std::fs::create_dir_all(env.config_dir.join("rules")).unwrap();
        std::fs::write(env.config_dir.join("rules/style.md"), "style\n").unwrap();
        let listing = discover(&project, &env);
        let row = listing
            .rows()
            .into_iter()
            .find(|(_, row)| row.label.ends_with("style.md"))
            .map(|(_, row)| row)
            .expect("user import row");
        assert!(!row.external_import);
        assert!(!row.detail.contains("external import"), "{}", row.detail);
    }

    #[test]
    fn subagent_memory_directories_follow_the_declared_scope() {
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let project = root.join("project");
        std::fs::create_dir_all(project.join(".claude/agents")).unwrap();
        let env = environment(&root);
        std::fs::create_dir_all(env.config_dir.join("agents")).unwrap();
        std::fs::write(
            env.config_dir.join("agents/reviewer.md"),
            "---\nname: code-reviewer\nmemory: user\n---\nReview.\n",
        )
        .unwrap();
        std::fs::write(
            project.join(".claude/agents/planner.md"),
            "---\nname: planner\nmemory: project\n---\nPlan.\n",
        )
        .unwrap();
        std::fs::write(
            project.join(".claude/agents/local-helper.md"),
            "---\nmemory: local\n---\nHelp.\n",
        )
        .unwrap();
        let listing = discover(&project, &env);
        let rows = listing.rows();
        let row = |label: &str| {
            rows.iter()
                .find(|(_, row)| row.label == label)
                .map(|(_, row)| *row)
                .unwrap_or_else(|| panic!("missing {label}"))
        };
        let reviewer = row("subagent code-reviewer");
        assert!(matches!(
            &reviewer.action,
            MemoryAction::OpenFolder { path }
                if path == &env.config_dir.join("agent-memory/code-reviewer")
        ));
        assert!(
            reviewer.detail.contains("user scope"),
            "{}",
            reviewer.detail
        );
        let planner = row("subagent planner");
        assert!(matches!(
            &planner.action,
            MemoryAction::OpenFolder { path }
                if path == &project.join(".claude/agent-memory/planner")
        ));
        assert!(
            planner.detail.contains("project scope"),
            "{}",
            planner.detail
        );
        let local = row("subagent local-helper");
        assert!(matches!(
            &local.action,
            MemoryAction::OpenFolder { path }
                if path == &project.join(".claude/agent-memory-local/local-helper")
        ));
        assert!(local.detail.contains("local scope"), "{}", local.detail);
    }

    #[test]
    fn memory_settings_rows_list_every_existing_scope() {
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let project = root.join("project");
        let managed = root.join("managed-settings.json");
        std::fs::create_dir_all(project.join(".claude")).unwrap();
        let env = environment(&root);
        std::fs::create_dir_all(&env.config_dir).unwrap();
        std::fs::write(env.config_dir.join("settings.json"), "{}").unwrap();
        std::fs::write(project.join(".claude/settings.json"), "{}").unwrap();
        std::fs::write(project.join(".claude/settings.local.json"), "{}").unwrap();
        std::fs::write(&managed, "{}").unwrap();
        let mut warnings = Vec::new();
        let rows = memory_settings_rows(&project, &project, &env, Some(&managed), &mut warnings);
        let labels = rows
            .iter()
            .map(|row| row.label.as_str())
            .collect::<Vec<_>>();
        assert_eq!(
            labels,
            vec![
                "User settings",
                "Project settings",
                "Local settings",
                "Managed settings"
            ]
        );
        assert!(warnings.is_empty(), "{warnings:?}");
        assert!(matches!(
            &rows[0].action,
            MemoryAction::OpenFile { path } if path == &env.config_dir.join("settings.json")
        ));
        assert!(matches!(
            &rows[3].action,
            MemoryAction::OpenFile { path } if path == &managed
        ));
    }

    #[test]
    fn discovery_lists_memory_settings_in_their_own_section() {
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let project = root.join("project");
        std::fs::create_dir_all(project.join(".claude")).unwrap();
        let env = environment(&root);
        std::fs::create_dir_all(&env.config_dir).unwrap();
        std::fs::write(env.config_dir.join("settings.json"), "{}").unwrap();
        std::fs::write(project.join(".claude/settings.local.json"), "{}").unwrap();
        let listing = discover(&project, &env);
        let section = listing
            .sections
            .iter()
            .find(|section| section.title == "Memory settings")
            .expect("memory settings section");
        assert_eq!(section.rows.len(), 2);
        assert!(section.rows.iter().any(|row| row.label == "User settings"));
        assert!(section.rows.iter().any(|row| row.label == "Local settings"));
    }

    #[cfg(unix)]
    #[test]
    fn a_symlinked_settings_file_is_not_listed() {
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let project = root.join("project");
        std::fs::create_dir_all(&project).unwrap();
        let env = environment(&root);
        std::fs::create_dir_all(&env.config_dir).unwrap();
        std::fs::write(root.join("outside-settings.json"), "{}").unwrap();
        std::os::unix::fs::symlink(
            root.join("outside-settings.json"),
            env.config_dir.join("settings.json"),
        )
        .unwrap();
        let mut warnings = Vec::new();
        let rows = memory_settings_rows(&project, &project, &env, None, &mut warnings);
        assert!(rows.iter().all(|row| row.label != "User settings"));
        assert!(
            warnings
                .iter()
                .any(|warning| warning.contains("not a regular file")),
            "{warnings:?}"
        );
    }

    #[test]
    fn subagent_memory_warns_when_auto_memory_is_off() {
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let project = root.join("project");
        std::fs::create_dir_all(&project).unwrap();
        let mut env = environment(&root);
        env.disable_auto_memory = Some(true);
        std::fs::create_dir_all(env.config_dir.join("agents")).unwrap();
        std::fs::write(
            env.config_dir.join("agents/reviewer.md"),
            "---\nname: reviewer\nmemory: user\n---\n",
        )
        .unwrap();
        let listing = discover(&project, &env);
        assert!(!listing.auto_memory.enabled);
        assert!(
            listing
                .warnings
                .iter()
                .any(|warning| warning.contains("subagent memory is inactive")),
            "{:?}",
            listing.warnings
        );
    }

    #[test]
    fn an_unsafe_agent_memory_name_is_skipped() {
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let project = root.join("project");
        std::fs::create_dir_all(&project).unwrap();
        let env = environment(&root);
        std::fs::create_dir_all(env.config_dir.join("agents")).unwrap();
        std::fs::write(
            env.config_dir.join("agents/evil.md"),
            "---\nname: ../escape\nmemory: user\n---\n",
        )
        .unwrap();
        let listing = discover(&project, &env);
        assert!(!listing
            .rows()
            .iter()
            .any(|(_, row)| row.label.contains("escape")));
        assert!(
            listing
                .warnings
                .iter()
                .any(|warning| warning.contains("unsafe name")),
            "{:?}",
            listing.warnings
        );
    }

    #[test]
    fn claude_import_cycles_stop_and_missing_imports_warn() {
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        std::fs::write(root.join("CLAUDE.md"), "@A.md\n@missing.md\n").unwrap();
        std::fs::write(root.join("A.md"), "@CLAUDE.md\n").unwrap();
        let env = environment(&root);
        let listing = discover(&root, &env);
        let labels = listing
            .rows()
            .into_iter()
            .map(|(_, row)| row.label.clone())
            .collect::<Vec<_>>();
        assert_eq!(labels.iter().filter(|label| *label == "L A.md").count(), 1);
        assert!(
            listing
                .warnings
                .iter()
                .any(|warning| warning.contains("missing import missing.md")),
            "{:?}",
            listing.warnings
        );
    }

    fn auto_memory_policy(value: bool, locked: bool) -> crate::policy::LoadedPolicy {
        crate::policy::LoadedPolicy {
            source: "test-policy.json".to_string(),
            fingerprint: String::new(),
            policy: crate::policy::Policy {
                schema_version: 1,
                organization: "Example Corp".to_string(),
                support_url: None,
                remote: None,
                settings: Some(std::collections::BTreeMap::from([(
                    crate::policy::SETTING_AUTO_MEMORY.to_string(),
                    crate::policy::ManagedSetting {
                        value: crate::policy::SettingValue::Bool(value),
                        locked,
                    },
                )])),
                limits: None,
            },
            allowed_providers: None,
            allow_configured_agents: false,
        }
    }

    #[test]
    fn a_locked_policy_forces_auto_memory_and_makes_the_toggle_read_only() {
        let temp = tempfile::tempdir().unwrap();
        let env = environment(temp.path());
        let mut listing = discover(temp.path(), &env);
        apply_policy(&mut listing, Some(&auto_memory_policy(false, true)));

        assert!(!listing.auto_memory.enabled);
        assert!(!listing.auto_memory.can_toggle);
        assert!(listing
            .auto_memory
            .enabled_source
            .contains("managed policy"));
        assert!(listing
            .auto_memory
            .read_only_reason
            .as_deref()
            .unwrap_or("")
            .contains("locked by Example Corp"));
        let row = listing
            .rows()
            .into_iter()
            .find(|(_, row)| row.action == MemoryAction::ToggleAutoMemory)
            .unwrap()
            .1;
        assert!(row.detail.contains("read-only"), "{}", row.detail);
    }

    #[test]
    fn an_unlocked_policy_default_does_not_override_a_user_setting() {
        let temp = tempfile::tempdir().unwrap();
        let env = environment(temp.path());
        std::fs::create_dir_all(&env.config_dir).unwrap();
        std::fs::write(
            env.config_dir.join("settings.json"),
            r#"{"autoMemoryEnabled":false}"#,
        )
        .unwrap();
        let mut listing = discover(temp.path(), &env);
        assert_eq!(listing.auto_memory.enabled_source, "user settings");
        apply_policy(&mut listing, Some(&auto_memory_policy(true, false)));

        assert!(!listing.auto_memory.enabled);
        assert_eq!(listing.auto_memory.enabled_source, "user settings");
        assert!(listing.auto_memory.can_toggle);
    }

    #[test]
    fn an_unlocked_policy_default_applies_when_nothing_else_did() {
        let temp = tempfile::tempdir().unwrap();
        let env = environment(temp.path());
        let mut listing = discover(temp.path(), &env);
        assert_eq!(listing.auto_memory.enabled_source, "default");
        apply_policy(&mut listing, Some(&auto_memory_policy(false, false)));

        assert!(!listing.auto_memory.enabled);
        assert!(listing
            .auto_memory
            .enabled_source
            .contains("managed policy default"));
        assert!(listing.auto_memory.can_toggle);
    }

    #[test]
    fn an_unlocked_policy_default_does_not_guess_over_malformed_settings() {
        let temp = tempfile::tempdir().unwrap();
        let env = environment(temp.path());
        std::fs::create_dir_all(&env.config_dir).unwrap();
        std::fs::write(env.config_dir.join("settings.json"), "{").unwrap();
        let mut listing = discover(temp.path(), &env);
        assert_eq!(listing.auto_memory.enabled_source, "default");
        assert!(!listing.auto_memory.can_toggle);

        apply_policy(&mut listing, Some(&auto_memory_policy(false, false)));

        assert_eq!(listing.auto_memory.enabled_source, "default");
        assert!(!listing.auto_memory.can_toggle);
    }

    #[test]
    fn discovery_lists_user_project_codex_and_auto_memory_files() {
        let temp = tempfile::tempdir().unwrap();
        let project = temp.path().join("project");
        std::fs::create_dir_all(&project).unwrap();
        let mut env = environment(temp.path());
        env.project_dir_name = Some("test-project".to_string());
        std::fs::create_dir_all(env.config_dir.join("rules")).unwrap();
        std::fs::write(env.config_dir.join("CLAUDE.md"), "user").unwrap();
        std::fs::write(env.config_dir.join("rules").join("a.md"), "rule").unwrap();
        std::fs::write(project.join("CLAUDE.md"), "project").unwrap();
        std::fs::write(project.join("AGENTS.md"), "agents").unwrap();
        std::fs::write(project.join("AGENTS.override.md"), "override").unwrap();
        std::fs::create_dir_all(project.join(".claude")).unwrap();
        std::fs::write(project.join(".claude").join("CLAUDE.md"), "alternate").unwrap();
        std::fs::write(project.join(".claude").join("AGENTS.md"), "claude agents").unwrap();
        std::fs::create_dir_all(project.join(".codex")).unwrap();
        std::fs::write(project.join(".codex").join("AGENTS.md"), "not a codex path").unwrap();
        std::fs::create_dir_all(env.codex_home.clone()).unwrap();
        std::fs::write(env.codex_home.join("AGENTS.md"), "codex").unwrap();
        std::fs::write(env.codex_home.join("AGENTS.override.md"), "codex override").unwrap();
        let memory = env
            .config_dir
            .join("projects")
            .join("test-project")
            .join("memory");
        std::fs::create_dir_all(&memory).unwrap();
        std::fs::write(memory.join("MEMORY.md"), "index").unwrap();
        std::fs::write(memory.join("topic.md"), "topic").unwrap();

        let listing = discover(&project, &env);
        let project = std::fs::canonicalize(&project).unwrap();
        let labels = listing
            .rows()
            .into_iter()
            .map(|(_, row)| row.label.clone())
            .collect::<Vec<_>>();
        assert!(labels.contains(&"User instructions".to_string()));
        assert!(labels.contains(&"Project instructions".to_string()));
        assert!(labels.contains(&"Auto-memory".to_string()));
        assert!(labels.contains(&"Auto-memory index".to_string()));
        assert!(labels.iter().any(|label| label.ends_with("topic.md")));
        assert!(labels.contains(&"Open auto-memory folder".to_string()));
        let paths = listing
            .rows()
            .into_iter()
            .filter_map(|(_, row)| match &row.action {
                MemoryAction::OpenFile { path } => Some(path.clone()),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert!(paths.contains(&project.join(".claude").join("AGENTS.md")));
        assert!(paths.contains(&project.join(".claude").join("CLAUDE.md")));
        assert!(paths.contains(&project.join("AGENTS.override.md")));
        assert!(paths.contains(&env.codex_home.join("AGENTS.override.md")));
        assert!(!paths.contains(&project.join(".codex").join("AGENTS.md")));
        let rows = listing.rows();
        let project_agents = rows
            .iter()
            .find(|(_, row)| {
                row.action
                    == MemoryAction::OpenFile {
                        path: project.join("AGENTS.md"),
                    }
            })
            .expect("project AGENTS.md row");
        assert!(project_agents.1.detail.contains("override wins"));
        let user_agents = rows
            .iter()
            .find(|(_, row)| {
                row.action
                    == MemoryAction::OpenFile {
                        path: env.codex_home.join("AGENTS.md"),
                    }
            })
            .expect("user AGENTS.md row");
        assert!(user_agents.1.detail.contains("AGENTS.override.md wins"));
        assert!(listing
            .auto_memory
            .directory
            .ends_with("projects/test-project/memory"));
    }

    #[cfg(unix)]
    #[test]
    fn discovery_lists_existing_ancestor_claude_files_in_order() {
        let temp = tempfile::tempdir().unwrap();
        let repo = temp.path().join("repo");
        std::fs::create_dir_all(repo.join("src/deep")).unwrap();
        let status = std::process::Command::new("git")
            .arg("-C")
            .arg(&repo)
            .args(["init", "-q"])
            .status()
            .unwrap();
        assert!(status.success(), "git init failed");
        std::fs::write(repo.join("CLAUDE.md"), "root").unwrap();
        std::fs::write(repo.join("src/CLAUDE.md"), "src").unwrap();
        std::fs::write(repo.join("src/deep/CLAUDE.md"), "deep").unwrap();

        let env = environment(temp.path());
        let listing = discover(&repo.join("src/deep"), &env);
        let parents = listing
            .rows()
            .into_iter()
            .filter(|(_, row)| row.label == "Parent instructions")
            .map(|(_, row)| row.action.clone())
            .collect::<Vec<_>>();
        assert_eq!(
            parents,
            vec![
                MemoryAction::OpenFile {
                    path: std::fs::canonicalize(repo.join("CLAUDE.md")).unwrap(),
                },
                MemoryAction::OpenFile {
                    path: std::fs::canonicalize(repo.join("src/CLAUDE.md")).unwrap(),
                },
            ],
            "{parents:?}"
        );
        let deep = std::fs::canonicalize(repo.join("src/deep/CLAUDE.md")).unwrap();
        assert!(
            listing.rows().into_iter().any(|(_, row)| {
                row.label == "Project instructions"
                    && row.action == MemoryAction::OpenFile { path: deep.clone() }
            }),
            "{:?}",
            listing.rows()
        );
    }

    #[test]
    fn discovery_lists_existing_ancestor_codex_files_in_order() {
        let temp = tempfile::tempdir().unwrap();
        let repo = temp.path().join("repo");
        std::fs::create_dir_all(repo.join("src/deep")).unwrap();
        let status = std::process::Command::new("git")
            .arg("-C")
            .arg(&repo)
            .args(["init", "-q"])
            .status()
            .unwrap();
        assert!(status.success(), "git init failed");
        std::fs::write(repo.join("AGENTS.override.md"), "root override").unwrap();
        std::fs::write(repo.join("AGENTS.md"), "root agents").unwrap();
        std::fs::write(repo.join("src/AGENTS.md"), "src agents").unwrap();
        std::fs::write(repo.join("src/deep/AGENTS.md"), "deep agents").unwrap();

        let env = environment(temp.path());
        let listing = discover(&repo.join("src/deep"), &env);
        let parents = listing
            .rows()
            .into_iter()
            .filter(|(section, row)| {
                section.title == "Codex"
                    && (row.label == "Parent override" || row.label == "Parent instructions")
            })
            .map(|(_, row)| (row.label.clone(), row.action.clone(), row.detail.clone()))
            .collect::<Vec<_>>();
        assert_eq!(parents.len(), 3, "{parents:?}");
        let root_override = std::fs::canonicalize(repo.join("AGENTS.override.md")).unwrap();
        let root_agents = std::fs::canonicalize(repo.join("AGENTS.md")).unwrap();
        let src_agents = std::fs::canonicalize(repo.join("src/AGENTS.md")).unwrap();
        assert_eq!(parents[0].0, "Parent override");
        assert_eq!(
            parents[0].1,
            MemoryAction::OpenFile {
                path: root_override
            }
        );
        assert_eq!(parents[1].0, "Parent instructions");
        assert_eq!(parents[1].1, MemoryAction::OpenFile { path: root_agents });
        assert!(parents[1].2.contains("fallback"), "{:?}", parents[1]);
        assert_eq!(parents[2].1, MemoryAction::OpenFile { path: src_agents });
        assert!(!parents.iter().any(|(_, action, _)| {
            action
                == &MemoryAction::OpenFile {
                    path: std::fs::canonicalize(repo.join("src/deep/AGENTS.md")).unwrap(),
                }
        }));
    }

    #[test]
    fn discovery_lists_ancestor_codex_fallbacks_from_config() {
        let temp = tempfile::tempdir().unwrap();
        let repo = temp.path().join("repo");
        std::fs::create_dir_all(repo.join("src/deep")).unwrap();
        let status = std::process::Command::new("git")
            .arg("-C")
            .arg(&repo)
            .args(["init", "-q"])
            .status()
            .unwrap();
        assert!(status.success(), "git init failed");
        let env = environment(temp.path());
        std::fs::create_dir_all(&env.codex_home).unwrap();
        std::fs::write(
            env.codex_home.join("config.toml"),
            "project_doc_fallback_filenames = [\"TEAM.md\"]\n",
        )
        .unwrap();
        std::fs::write(repo.join("TEAM.md"), "root team").unwrap();
        std::fs::write(repo.join("src/AGENTS.md"), "src agents").unwrap();
        std::fs::write(repo.join("src/TEAM.md"), "src team").unwrap();
        std::fs::write(repo.join("src/deep/AGENTS.md"), "deep agents").unwrap();

        let listing = discover(&repo.join("src/deep"), &env);
        let parents = listing
            .rows()
            .into_iter()
            .filter(|(section, row)| section.title == "Codex" && row.label == "Parent fallback")
            .map(|(_, row)| (row.action.clone(), row.detail.clone()))
            .collect::<Vec<_>>();
        assert_eq!(parents.len(), 2, "{parents:?}");
        assert_eq!(
            parents[0].0,
            MemoryAction::OpenFile {
                path: std::fs::canonicalize(repo.join("TEAM.md")).unwrap()
            }
        );
        assert!(
            parents[0].1.contains("fallback filename"),
            "{}",
            parents[0].1
        );
        assert_eq!(
            parents[1].0,
            MemoryAction::OpenFile {
                path: std::fs::canonicalize(repo.join("src/TEAM.md")).unwrap()
            }
        );
        assert!(parents[1].1.contains("AGENTS.md wins"), "{}", parents[1].1);
    }

    #[test]
    fn discovery_lists_codex_fallback_filenames_from_config() {
        let temp = tempfile::tempdir().unwrap();
        let project = temp.path().join("project");
        std::fs::create_dir_all(&project).unwrap();
        let env = environment(temp.path());
        std::fs::create_dir_all(&env.codex_home).unwrap();
        std::fs::write(
            env.codex_home.join("config.toml"),
            "project_doc_fallback_filenames = [\"TEAM.md\", \"../escape.md\", \"AGENTS.md\", \"TEAM.md\", \" \"]\n",
        )
        .unwrap();
        std::fs::write(project.join("TEAM.md"), "team").unwrap();
        std::fs::write(project.join("AGENTS.md"), "agents").unwrap();

        let listing = discover(&project, &env);
        let fallbacks = listing
            .rows()
            .into_iter()
            .filter(|(section, row)| section.title == "Codex" && row.label == "Project fallback")
            .collect::<Vec<_>>();
        assert_eq!(fallbacks.len(), 1, "{fallbacks:?}");
        assert_eq!(
            fallbacks[0].1.action,
            MemoryAction::OpenFile {
                path: std::fs::canonicalize(project.join("TEAM.md")).unwrap()
            }
        );
        assert!(
            fallbacks[0].1.detail.contains("AGENTS.md wins"),
            "{}",
            fallbacks[0].1.detail
        );
    }

    fn write_codex_trust(env: &MemoryEnvironment, project: &Path, fallbacks: &str) {
        std::fs::create_dir_all(&env.codex_home).unwrap();
        let project = std::fs::canonicalize(project).unwrap();
        std::fs::write(
            env.codex_home.join("config.toml"),
            format!(
                "project_doc_fallback_filenames = [{fallbacks}]\n[projects.\"{}\"]\ntrust_level = \"trusted\"\n",
                project.display()
            ),
        )
        .unwrap();
    }

    #[test]
    fn a_trusted_project_codex_config_replaces_the_user_fallbacks() {
        let temp = tempfile::tempdir().unwrap();
        let project = temp.path().join("project");
        std::fs::create_dir_all(project.join(".codex")).unwrap();
        let env = environment(temp.path());
        write_codex_trust(&env, &project, "\"TEAM.md\"");
        std::fs::write(
            project.join(".codex/config.toml"),
            "project_doc_fallback_filenames = [\"PROJECT.md\"]\n",
        )
        .unwrap();
        std::fs::write(project.join("PROJECT.md"), "project").unwrap();
        std::fs::write(project.join("TEAM.md"), "team").unwrap();
        let listing = discover(&project, &env);
        let fallbacks = listing
            .rows()
            .into_iter()
            .filter(|(section, row)| section.title == "Codex" && row.label == "Project fallback")
            .collect::<Vec<_>>();
        assert_eq!(fallbacks.len(), 1, "{fallbacks:?}");
        assert_eq!(
            fallbacks[0].1.action,
            MemoryAction::OpenFile {
                path: std::fs::canonicalize(project.join("PROJECT.md")).unwrap()
            }
        );
        assert!(!listing
            .rows()
            .iter()
            .any(|(_, row)| row.label == "Project fallback" && row.detail.contains("TEAM.md")));
    }

    #[test]
    fn an_untrusted_project_codex_config_is_named_and_the_user_fallbacks_stay() {
        let temp = tempfile::tempdir().unwrap();
        let project = temp.path().join("project");
        std::fs::create_dir_all(project.join(".codex")).unwrap();
        let env = environment(temp.path());
        std::fs::create_dir_all(&env.codex_home).unwrap();
        std::fs::write(
            env.codex_home.join("config.toml"),
            "project_doc_fallback_filenames = [\"TEAM.md\"]\n",
        )
        .unwrap();
        std::fs::write(
            project.join(".codex/config.toml"),
            "project_doc_fallback_filenames = [\"PROJECT.md\"]\n",
        )
        .unwrap();
        std::fs::write(project.join("TEAM.md"), "team").unwrap();
        std::fs::write(project.join("PROJECT.md"), "project").unwrap();
        let listing = discover(&project, &env);
        let fallbacks = listing
            .rows()
            .into_iter()
            .filter(|(section, row)| section.title == "Codex" && row.label == "Project fallback")
            .collect::<Vec<_>>();
        assert_eq!(fallbacks.len(), 1, "{fallbacks:?}");
        assert_eq!(
            fallbacks[0].1.action,
            MemoryAction::OpenFile {
                path: std::fs::canonicalize(project.join("TEAM.md")).unwrap()
            }
        );
        assert!(listing
            .warnings
            .iter()
            .any(|warning| warning.contains("disabled until Codex trusts this project")));
    }

    #[test]
    fn a_trusted_empty_project_fallback_list_clears_the_user_fallbacks() {
        let temp = tempfile::tempdir().unwrap();
        let project = temp.path().join("project");
        std::fs::create_dir_all(project.join(".codex")).unwrap();
        let env = environment(temp.path());
        write_codex_trust(&env, &project, "\"TEAM.md\"");
        std::fs::write(
            project.join(".codex/config.toml"),
            "project_doc_fallback_filenames = []\n",
        )
        .unwrap();
        std::fs::write(project.join("TEAM.md"), "team").unwrap();
        let listing = discover(&project, &env);
        assert!(!listing
            .rows()
            .iter()
            .any(|(section, row)| section.title == "Codex" && row.label == "Project fallback"));
    }

    #[test]
    fn a_malformed_trusted_project_config_keeps_the_user_fallbacks_and_warns() {
        let temp = tempfile::tempdir().unwrap();
        let project = temp.path().join("project");
        std::fs::create_dir_all(project.join(".codex")).unwrap();
        let env = environment(temp.path());
        write_codex_trust(&env, &project, "\"TEAM.md\"");
        std::fs::write(project.join(".codex/config.toml"), "not = [toml").unwrap();
        std::fs::write(project.join("TEAM.md"), "team").unwrap();
        let listing = discover(&project, &env);
        let fallbacks = listing
            .rows()
            .into_iter()
            .filter(|(section, row)| section.title == "Codex" && row.label == "Project fallback")
            .collect::<Vec<_>>();
        assert_eq!(fallbacks.len(), 1, "{fallbacks:?}");
        assert!(listing
            .warnings
            .iter()
            .any(|warning| warning.contains(".codex/config.toml")));
    }

    #[test]
    fn a_malformed_codex_config_adds_a_warning_and_no_fallbacks() {
        let temp = tempfile::tempdir().unwrap();
        let project = temp.path().join("project");
        std::fs::create_dir_all(&project).unwrap();
        let env = environment(temp.path());
        std::fs::create_dir_all(&env.codex_home).unwrap();
        std::fs::write(env.codex_home.join("config.toml"), "not = [toml").unwrap();
        std::fs::write(project.join("TEAM.md"), "team").unwrap();

        let listing = discover(&project, &env);
        assert!(
            !listing
                .rows()
                .into_iter()
                .any(|(_, row)| row.label == "Project fallback"),
            "{:?}",
            listing.rows()
        );
        assert!(
            listing
                .warnings
                .iter()
                .any(|warning| warning.contains("cannot parse")),
            "{:?}",
            listing.warnings
        );
    }

    #[cfg(unix)]
    #[test]
    fn discovery_skips_rule_symlinks_outside_the_rule_root() {
        use std::os::unix::fs::symlink;

        let temp = tempfile::tempdir().unwrap();
        let project = temp.path().join("project");
        let rules = project.join(".claude").join("rules");
        std::fs::create_dir_all(&rules).unwrap();
        std::fs::write(rules.join("inside.md"), "inside").unwrap();
        std::fs::write(temp.path().join("outside.md"), "outside").unwrap();
        symlink(rules.join("inside.md"), rules.join("linked.md")).unwrap();
        symlink(temp.path().join("outside.md"), rules.join("outside.md")).unwrap();

        let env = environment(temp.path());
        let listing = discover(&project, &env);
        let labels = listing
            .rows()
            .into_iter()
            .map(|(_, row)| row.label.clone())
            .collect::<Vec<_>>();
        assert!(labels.iter().any(|label| label.ends_with("inside.md")));
        assert!(labels.iter().any(|label| label.ends_with("linked.md")));
        assert!(!labels.iter().any(|label| label.ends_with("outside.md")));
        assert!(listing
            .warnings
            .iter()
            .any(|warning| warning.contains("symlink outside")));
    }

    #[cfg(unix)]
    #[test]
    fn discovery_does_not_follow_a_symlinked_rule_directory() {
        use std::os::unix::fs::symlink;

        let temp = tempfile::tempdir().unwrap();
        let project = temp.path().join("project");
        let external_rules = temp.path().join("external-rules");
        std::fs::create_dir_all(project.join(".claude")).unwrap();
        std::fs::create_dir_all(&external_rules).unwrap();
        std::fs::write(external_rules.join("outside.md"), "outside").unwrap();
        symlink(&external_rules, project.join(".claude").join("rules")).unwrap();

        let env = environment(temp.path());
        let listing = discover(&project, &env);
        let labels = listing
            .rows()
            .into_iter()
            .map(|(_, row)| row.label.clone())
            .collect::<Vec<_>>();
        assert!(!labels.iter().any(|label| label.ends_with("outside.md")));
        assert!(listing
            .warnings
            .iter()
            .any(|warning| warning.contains("rule directory is a symlink")));
    }

    #[test]
    fn auto_memory_directory_honors_absolute_and_home_settings() {
        let temp = tempfile::tempdir().unwrap();
        let env = environment(temp.path());
        std::fs::create_dir_all(&env.config_dir).unwrap();
        std::fs::write(
            env.config_dir.join("settings.json"),
            r#"{"autoMemoryEnabled":false,"autoMemoryDirectory":"~/custom-memory"}"#,
        )
        .unwrap();
        let listing = discover(temp.path(), &env);
        assert!(!listing.auto_memory.enabled);
        assert_eq!(
            listing.auto_memory.directory,
            temp.path().join("custom-memory")
        );
        assert!(listing
            .auto_memory
            .directory_source
            .contains("user settings"));

        std::fs::write(
            env.config_dir.join("settings.json"),
            r#"{"autoMemoryDirectory":"relative/path"}"#,
        )
        .unwrap();
        let listing = discover(temp.path(), &env);
        assert!(listing
            .warnings
            .iter()
            .any(|warning| warning.contains("must be absolute")));

        std::fs::write(
            env.config_dir.join("settings.json"),
            r#"{"autoMemoryDirectory":"~"}"#,
        )
        .unwrap();
        let listing = discover(temp.path(), &env);
        assert!(listing
            .warnings
            .iter()
            .any(|warning| warning.contains("must be absolute")));

        std::fs::write(
            env.config_dir.join("settings.json"),
            r#"{"autoMemoryEnabled":"yes","autoMemoryDirectory":42}"#,
        )
        .unwrap();
        let listing = discover(temp.path(), &env);
        assert!(listing
            .warnings
            .iter()
            .any(|warning| warning.contains("autoMemoryEnabled")
                && warning.contains("true or false")));
        assert!(listing
            .warnings
            .iter()
            .any(|warning| warning.contains("autoMemoryDirectory") && warning.contains("string")));
    }

    #[test]
    fn disable_auto_memory_environment_values_are_tri_state() {
        for value in ["1", "true", "YES", "on"] {
            assert_eq!(parse_disable_auto_memory(value), Some(true));
        }
        for value in ["0", "false", "NO", "off"] {
            assert_eq!(parse_disable_auto_memory(value), Some(false));
        }
        assert_eq!(parse_disable_auto_memory("maybe"), None);
    }

    #[test]
    fn disable_auto_memory_environment_controls_the_effective_state() {
        let temp = tempfile::tempdir().unwrap();
        let mut env = environment(temp.path());
        env.disable_auto_memory = Some(true);
        let listing = discover(temp.path(), &env);
        assert!(!listing.auto_memory.enabled);
        assert_eq!(
            listing.auto_memory.enabled_source,
            "CLAUDE_CODE_DISABLE_AUTO_MEMORY"
        );
        assert!(!listing.auto_memory.can_toggle);

        env.disable_auto_memory = Some(false);
        let listing = discover(temp.path(), &env);
        assert!(listing.auto_memory.enabled);
        assert_eq!(
            listing.auto_memory.enabled_source,
            "CLAUDE_CODE_DISABLE_AUTO_MEMORY"
        );
        assert!(!listing.auto_memory.can_toggle);
    }

    #[test]
    fn remote_memory_base_must_be_absolute_and_reports_its_source() {
        let temp = tempfile::tempdir().unwrap();
        let mut env = environment(temp.path());
        env.remote_memory_dir = Some(PathBuf::from("relative"));
        let listing = discover(temp.path(), &env);
        assert!(listing.auto_memory.directory.starts_with(&env.config_dir));
        assert_eq!(
            listing.auto_memory.directory_source,
            "default project memory"
        );
        assert!(listing
            .warnings
            .iter()
            .any(|warning| warning.contains("must be an absolute path")));

        let remote = temp.path().join("remote-memory");
        env.remote_memory_dir = Some(remote.clone());
        let listing = discover(temp.path(), &env);
        assert!(listing.auto_memory.directory.starts_with(&remote));
        assert_eq!(listing.auto_memory.directory_source, "remote memory base");
    }

    #[test]
    fn cowork_override_wins_over_user_auto_memory_directory() {
        let temp = tempfile::tempdir().unwrap();
        let mut env = environment(temp.path());
        std::fs::create_dir_all(&env.config_dir).unwrap();
        std::fs::write(
            env.config_dir.join("settings.json"),
            r#"{"autoMemoryDirectory":"~/user-memory"}"#,
        )
        .unwrap();
        let cowork = temp.path().join("cowork-memory");
        env.cowork_memory_path = Some(cowork.clone());

        let listing = discover(temp.path(), &env);
        assert_eq!(listing.auto_memory.directory, cowork);
        assert_eq!(
            listing.auto_memory.directory_source,
            "CLAUDE_COWORK_MEMORY_PATH_OVERRIDE"
        );
    }

    #[test]
    fn project_auto_memory_directory_is_ignored_without_workspace_trust() {
        let temp = tempfile::tempdir().unwrap();
        let env = environment(temp.path());
        std::fs::create_dir_all(temp.path().join(".claude")).unwrap();
        std::fs::write(
            temp.path().join(".claude").join("settings.json"),
            r#"{"autoMemoryDirectory":"/tmp/repository-chosen-memory"}"#,
        )
        .unwrap();
        let listing = discover(temp.path(), &env);
        assert_ne!(
            listing.auto_memory.directory,
            PathBuf::from("/tmp/repository-chosen-memory")
        );
        assert!(listing
            .warnings
            .iter()
            .any(|warning| warning.contains("does not model workspace trust")));
    }

    #[test]
    fn home_repository_reads_local_settings_from_the_working_directory() {
        let temp = tempfile::tempdir().unwrap();
        let repo = temp.path().join("home");
        std::fs::create_dir_all(&repo).unwrap();
        let status = std::process::Command::new("git")
            .args(["init", "-q"])
            .current_dir(&repo)
            .status()
            .unwrap();
        assert!(status.success());
        std::fs::create_dir_all(repo.join(".claude")).unwrap();
        std::fs::write(
            repo.join(".claude").join("settings.local.json"),
            r#"{"autoMemoryEnabled":false}"#,
        )
        .unwrap();
        let subdirectory = repo.join("packages").join("api");
        std::fs::create_dir_all(subdirectory.join(".claude")).unwrap();
        std::fs::write(
            subdirectory.join(".claude").join("settings.local.json"),
            r#"{"autoMemoryEnabled":true}"#,
        )
        .unwrap();
        let mut env = environment(temp.path());
        env.home_dir = repo.clone();

        let listing = discover(&subdirectory, &env);
        assert!(listing.auto_memory.enabled);
        assert_eq!(listing.auto_memory.enabled_source, "local settings");
    }

    #[test]
    fn project_settings_override_user_auto_memory() {
        let temp = tempfile::tempdir().unwrap();
        let env = environment(temp.path());
        std::fs::create_dir_all(&env.config_dir).unwrap();
        std::fs::write(
            env.config_dir.join("settings.json"),
            r#"{"autoMemoryEnabled":true}"#,
        )
        .unwrap();
        std::fs::create_dir_all(temp.path().join(".claude")).unwrap();
        std::fs::write(
            temp.path().join(".claude").join("settings.json"),
            r#"{"autoMemoryEnabled":false}"#,
        )
        .unwrap();
        let listing = discover(temp.path(), &env);
        assert!(!listing.auto_memory.enabled);
        assert_eq!(listing.auto_memory.enabled_source, "project settings");
        assert_eq!(listing.auto_memory.user_enabled, Some(true));
    }

    #[test]
    fn local_settings_override_project_auto_memory() {
        let temp = tempfile::tempdir().unwrap();
        let env = environment(temp.path());
        std::fs::create_dir_all(&env.config_dir).unwrap();
        std::fs::write(
            env.config_dir.join("settings.json"),
            r#"{"autoMemoryEnabled":true}"#,
        )
        .unwrap();
        std::fs::create_dir_all(temp.path().join(".claude")).unwrap();
        std::fs::write(
            temp.path().join(".claude").join("settings.json"),
            r#"{"autoMemoryEnabled":true}"#,
        )
        .unwrap();
        std::fs::write(
            temp.path().join(".claude").join("settings.local.json"),
            r#"{"autoMemoryEnabled":false}"#,
        )
        .unwrap();
        let listing = discover(temp.path(), &env);
        assert!(!listing.auto_memory.enabled);
        assert_eq!(listing.auto_memory.enabled_source, "local settings");
    }

    #[test]
    fn subdirectory_reads_local_settings_from_the_repository_root() {
        let repo = tempfile::tempdir().unwrap();
        let git = |args: &[&str]| {
            let status = std::process::Command::new("git")
                .args(args)
                .current_dir(repo.path())
                .status()
                .unwrap();
            assert!(status.success(), "git {args:?}");
        };
        git(&["init", "-q"]);
        git(&["config", "user.email", "test@test"]);
        git(&["config", "user.name", "test"]);
        std::fs::create_dir_all(repo.path().join(".claude")).unwrap();
        std::fs::write(
            repo.path().join(".claude").join("settings.local.json"),
            r#"{"autoMemoryEnabled":false}"#,
        )
        .unwrap();
        let subdir = repo.path().join("packages").join("api");
        std::fs::create_dir_all(&subdir).unwrap();
        let mut env = environment(repo.path());
        env.home_dir = repo.path().join("home");
        let listing = discover(&subdir, &env);
        assert!(!listing.auto_memory.enabled);
        assert_eq!(listing.auto_memory.enabled_source, "local settings");
    }

    #[test]
    fn local_settings_canonicalize_only_with_owned_posix_repository_entries() {
        let repo = Path::new("/work/repo");
        let home = Path::new("/home/me");
        let all_owned = |path: &Path| {
            path == repo
                || path == repo.join(".git").as_path()
                || path == repo.join(".claude").as_path()
        };
        let claude_dir = |path: &Path| path == repo.join(".claude").as_path();
        assert!(local_settings_at_repository_root(
            repo, home, true, all_owned, claude_dir
        ));
        assert!(!local_settings_at_repository_root(
            repo, home, false, all_owned, claude_dir
        ));
        assert!(!local_settings_at_repository_root(
            repo, repo, true, all_owned, claude_dir
        ));
        for entry in [repo.to_path_buf(), repo.join(".git"), repo.join(".claude")] {
            let owned = |path: &Path| path != entry.as_path() && all_owned(path);
            assert!(
                !local_settings_at_repository_root(repo, home, true, owned, claude_dir),
                "{entry:?} must be owned"
            );
        }
        assert!(
            !local_settings_at_repository_root(repo, home, true, all_owned, |_| false),
            "the .claude entry must be a directory"
        );
    }

    #[test]
    fn subdirectory_without_a_repository_claude_entry_reads_local_settings_beside_the_working_directory(
    ) {
        let repo = tempfile::tempdir().unwrap();
        let status = std::process::Command::new("git")
            .args(["init", "-q"])
            .current_dir(repo.path())
            .status()
            .unwrap();
        assert!(status.success());
        let subdir = repo.path().join("packages").join("api");
        std::fs::create_dir_all(subdir.join(".claude")).unwrap();
        std::fs::write(
            subdir.join(".claude").join("settings.local.json"),
            r#"{"autoMemoryEnabled":false}"#,
        )
        .unwrap();
        let mut env = environment(repo.path());
        env.home_dir = repo.path().join("home");
        let listing = discover(&subdir, &env);
        assert!(!listing.auto_memory.enabled);
        assert_eq!(listing.auto_memory.enabled_source, "local settings");
    }

    #[test]
    fn a_regular_file_at_the_repository_claude_entry_keeps_local_settings_in_the_working_directory()
    {
        let repo = tempfile::tempdir().unwrap();
        let status = std::process::Command::new("git")
            .args(["init", "-q"])
            .current_dir(repo.path())
            .status()
            .unwrap();
        assert!(status.success());
        std::fs::write(repo.path().join(".claude"), "not a directory").unwrap();
        let subdir = repo.path().join("packages").join("api");
        std::fs::create_dir_all(subdir.join(".claude")).unwrap();
        std::fs::write(
            subdir.join(".claude").join("settings.local.json"),
            r#"{"autoMemoryEnabled":false}"#,
        )
        .unwrap();
        let mut env = environment(repo.path());
        env.home_dir = repo.path().join("home");
        let listing = discover(&subdir, &env);
        assert!(!listing.auto_memory.enabled);
        assert_eq!(listing.auto_memory.enabled_source, "local settings");
    }

    #[cfg(unix)]
    #[test]
    fn a_symlinked_repository_entry_keeps_local_settings_in_the_working_directory() {
        let repo = tempfile::tempdir().unwrap();
        let status = std::process::Command::new("git")
            .args(["init", "-q"])
            .current_dir(repo.path())
            .status()
            .unwrap();
        assert!(status.success());
        let target = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(target.path().join("claude")).unwrap();
        std::os::unix::fs::symlink(target.path().join("claude"), repo.path().join(".claude"))
            .unwrap();
        let subdir = repo.path().join("packages").join("api");
        std::fs::create_dir_all(subdir.join(".claude")).unwrap();
        std::fs::write(
            subdir.join(".claude").join("settings.local.json"),
            r#"{"autoMemoryEnabled":false}"#,
        )
        .unwrap();
        let mut env = environment(repo.path());
        env.home_dir = repo.path().join("home");
        let listing = discover(&subdir, &env);
        assert!(!listing.auto_memory.enabled);
        assert_eq!(listing.auto_memory.enabled_source, "local settings");
    }

    #[test]
    fn memory_settings_rows_list_the_repository_local_settings_file_for_a_subdirectory() {
        let repo = tempfile::tempdir().unwrap();
        let status = std::process::Command::new("git")
            .args(["init", "-q"])
            .current_dir(repo.path())
            .status()
            .unwrap();
        assert!(status.success());
        std::fs::create_dir_all(repo.path().join(".claude")).unwrap();
        std::fs::write(
            repo.path().join(".claude").join("settings.local.json"),
            "{}",
        )
        .unwrap();
        let subdir = repo.path().join("packages").join("api");
        std::fs::create_dir_all(subdir.join(".claude")).unwrap();
        std::fs::write(subdir.join(".claude").join("settings.local.json"), "{}").unwrap();
        let mut env = environment(repo.path());
        env.home_dir = repo.path().join("home");
        let listing = discover(&subdir, &env);
        let section = listing
            .sections
            .iter()
            .find(|section| section.title == "Memory settings")
            .expect("memory settings section");
        let local = section
            .rows
            .iter()
            .find(|row| row.label == "Local settings")
            .expect("local settings row");
        let MemoryAction::OpenFile { path } = &local.action else {
            panic!("local settings row must open a file");
        };
        assert_eq!(
            std::fs::canonicalize(path).unwrap(),
            std::fs::canonicalize(repo.path().join(".claude/settings.local.json")).unwrap()
        );
    }

    #[test]
    fn project_directory_encoding_matches_claude_code() {
        assert_eq!(
            encode_project_path(Path::new("/Users/me/my_project")),
            "-Users-me-my-project"
        );
        assert_eq!(
            encode_project_path(Path::new("/Users/me/café")),
            "-Users-me-caf-"
        );
        let long = Path::new(
            "/private/var/folders/ff/t7w_y9t56p5dl9pyhkq2t5p40000gn/T/tmp.0NdBol9QnZ/abcdefghijklmnopqrstuvwxyz0123456789/abcdefghijklmnopqrstuvwxyz0123456789/abcdefghijklmnopqrstuvwxyz0123456789/abcdefghijklmnopqrstuvwxyz0123456789/abcdefghijklmnopqrstuvwxyz0123456789",
        );
        assert_eq!(
            encode_project_path(long),
            "-private-var-folders-ff-t7w-y9t56p5dl9pyhkq2t5p40000gn-T-tmp-0NdBol9QnZ-abcdefghijklmnopqrstuvwxyz0123456789-abcdefghijklmnopqrstuvwxyz0123456789-abcdefghijklmnopqrstuvwxyz0123456789-abcdefghijklmnopq-4xxi74"
        );
    }

    #[test]
    fn project_directory_name_requires_the_documented_pair_and_alphabet() {
        let temp = tempfile::tempdir().unwrap();
        let mut env = environment(temp.path());
        env.project_dir_name = Some("work_1".to_string());
        let listing = discover(temp.path(), &env);
        assert!(listing
            .auto_memory
            .directory
            .ends_with("projects/work_1/memory"));

        for name in ["con", "com0", "lpt0", "bad name", &"x".repeat(65)] {
            let mut env = environment(temp.path());
            env.project_dir_name = Some(name.to_string());
            let listing = discover(temp.path(), &env);
            assert!(!listing
                .auto_memory
                .directory
                .ends_with(format!("projects/{name}/memory")));
            assert!(listing
                .warnings
                .iter()
                .any(|warning| warning.contains("CLAUDE_CODE_PROJECT_DIR_NAME")));
        }

        let mut env = environment(temp.path());
        env.config_dir_is_explicit = false;
        env.project_dir_name = Some("work".to_string());
        let listing = discover(temp.path(), &env);
        assert!(listing
            .warnings
            .iter()
            .any(|warning| warning.contains("without CLAUDE_CONFIG_DIR")));
    }

    #[test]
    fn toggle_auto_memory_preserves_unknown_settings_and_private_mode() {
        let temp = tempfile::tempdir().unwrap();
        let env = environment(temp.path());
        std::fs::create_dir_all(&env.config_dir).unwrap();
        std::fs::write(
            env.config_dir.join("settings.json"),
            r#"{"theme":"dark","nested":{"x":1}}"#,
        )
        .unwrap();
        std::fs::create_dir_all(&env.codex_home).unwrap();
        std::fs::write(
            env.codex_home.join("config.toml"),
            "model = \"x\"\n[memories]\nversion = \"v2\"\n",
        )
        .unwrap();
        let paths = toggle_auto_memory(&env, false).unwrap();
        let value: Value =
            serde_json::from_str(&std::fs::read_to_string(&paths.claude).unwrap()).unwrap();
        assert_eq!(value["theme"], "dark");
        assert_eq!(value["nested"]["x"], 1);
        assert_eq!(value["autoMemoryEnabled"], false);
        let codex: toml_edit::DocumentMut = std::fs::read_to_string(&paths.codex)
            .unwrap()
            .parse()
            .unwrap();
        assert_eq!(codex["model"].as_str(), Some("x"));
        assert_eq!(codex["memories"]["version"].as_str(), Some("v2"));
        assert_eq!(
            codex["memories"]["generate_memories"].as_bool(),
            Some(false)
        );
        assert_eq!(codex["memories"]["use_memories"].as_bool(), Some(false));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(env.config_dir.join("settings.json"))
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o600
            );
        }
    }

    #[test]
    fn malformed_codex_config_fails_closed_before_claude_is_written() {
        let temp = tempfile::tempdir().unwrap();
        let env = environment(temp.path());
        std::fs::create_dir_all(&env.codex_home).unwrap();
        std::fs::write(env.codex_home.join("config.toml"), "not = [").unwrap();
        let error = toggle_auto_memory(&env, true).unwrap_err().to_string();
        assert!(error.contains("not valid TOML"), "{error}");
        assert!(!env.config_dir.join("settings.json").exists());
    }

    #[test]
    fn malformed_settings_fail_closed_on_toggle() {
        let temp = tempfile::tempdir().unwrap();
        let env = environment(temp.path());
        std::fs::create_dir_all(&env.config_dir).unwrap();
        std::fs::write(env.config_dir.join("settings.json"), "not json").unwrap();
        assert!(toggle_auto_memory(&env, false).is_err());

        std::fs::write(env.config_dir.join("settings.json"), "[]").unwrap();
        assert!(toggle_auto_memory(&env, false).is_err());

        std::fs::remove_file(env.config_dir.join("settings.json")).unwrap();
        std::fs::create_dir_all(env.config_dir.join("settings.json")).unwrap();
        assert!(toggle_auto_memory(&env, false).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn toggle_refuses_a_symlinked_settings_file() {
        use std::os::unix::fs::symlink;

        let temp = tempfile::tempdir().unwrap();
        let env = environment(temp.path());
        std::fs::create_dir_all(&env.config_dir).unwrap();
        let real = temp.path().join("real-settings.json");
        std::fs::write(&real, r#"{"autoMemoryEnabled":false,"keep":1}"#).unwrap();
        symlink(&real, env.config_dir.join("settings.json")).unwrap();

        let error = toggle_auto_memory(&env, true).unwrap_err();
        assert!(error.to_string().contains("not a regular file"));
        assert_eq!(
            std::fs::read_to_string(&real).unwrap(),
            r#"{"autoMemoryEnabled":false,"keep":1}"#
        );
    }

    #[test]
    fn malformed_settings_in_any_scope_make_auto_memory_read_only() {
        fn settings_path(root: &Path, env: &MemoryEnvironment, scope: &str) -> PathBuf {
            match scope {
                "user" => env.config_dir.join("settings.json"),
                "project" => root.join(".claude").join("settings.json"),
                _ => root.join(".claude").join("settings.local.json"),
            }
        }

        for scope in ["user", "project", "local"] {
            for invalid in ["not json", "[]"] {
                let temp = tempfile::tempdir().unwrap();
                let env = environment(temp.path());
                let path = settings_path(temp.path(), &env, scope);
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                std::fs::write(&path, invalid).unwrap();
                let listing = discover(temp.path(), &env);
                assert!(!listing.auto_memory.can_toggle, "{scope} {invalid}");
                assert!(
                    listing.warnings.iter().any(|warning| {
                        warning.contains("parse") || warning.contains("JSON object")
                    }),
                    "{scope} {invalid}: {:?}",
                    listing.warnings
                );
                assert!(listing
                    .auto_memory
                    .read_only_reason
                    .as_deref()
                    .unwrap_or("")
                    .contains("malformed"));
            }

            let temp = tempfile::tempdir().unwrap();
            let env = environment(temp.path());
            let path = settings_path(temp.path(), &env, scope);
            std::fs::create_dir_all(&path).unwrap();
            let listing = discover(temp.path(), &env);
            assert!(!listing.auto_memory.can_toggle, "{scope} directory");
            assert!(listing
                .warnings
                .iter()
                .any(|warning| warning.contains("is not a regular file")));
        }
    }

    #[test]
    fn missing_files_create_parent_directories_and_refuse_directories() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("rules").join("one.md");
        ensure_memory_file(&path).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "# one.md\n\n");
        std::fs::remove_file(&path).unwrap();
        std::fs::create_dir_all(&path).unwrap();
        assert!(ensure_memory_file(&path).is_err());
    }

    #[test]
    fn worktree_project_files_use_the_active_tree_while_auto_memory_is_shared() {
        let main = tempfile::tempdir().unwrap();
        let worktree_parent = tempfile::tempdir().unwrap();
        let worktree = worktree_parent.path().join("worker");
        let git = |args: &[&str]| {
            let status = std::process::Command::new("git")
                .args(args)
                .current_dir(main.path())
                .status()
                .unwrap();
            assert!(status.success(), "git {args:?}");
        };
        git(&["init", "-q"]);
        git(&["config", "user.email", "test@test"]);
        git(&["config", "user.name", "test"]);
        std::fs::write(main.path().join("CLAUDE.md"), "main instructions").unwrap();
        git(&["add", "."]);
        git(&["commit", "-q", "-m", "init"]);
        git(&[
            "worktree",
            "add",
            worktree.to_str().unwrap(),
            "-b",
            "worker",
        ]);
        std::fs::write(worktree.join("CLAUDE.md"), "worktree instructions").unwrap();

        let env = environment(main.path());
        let main_listing = discover(main.path(), &env);
        let worktree_listing = discover(&worktree, &env);
        assert_eq!(
            main_listing.auto_memory.directory, worktree_listing.auto_memory.directory,
            "auto-memory is shared by the git repository"
        );
        let project_path = worktree_listing
            .iter()
            .find(|(_, row)| row.label == "Project instructions")
            .and_then(|(_, row)| match &row.action {
                MemoryAction::OpenFile { path } => Some(path.clone()),
                _ => None,
            })
            .expect("project instructions");
        assert_eq!(
            project_path,
            std::fs::canonicalize(&worktree).unwrap().join("CLAUDE.md")
        );
    }

    fn nested_rows(listing: &MemoryListing) -> Vec<(String, String)> {
        listing
            .sections
            .iter()
            .find(|section| section.title == "Nested instructions")
            .map(|section| {
                section
                    .rows
                    .iter()
                    .map(|row| (row.label.clone(), row.detail.clone()))
                    .collect()
            })
            .unwrap_or_default()
    }

    #[test]
    fn nested_instructions_are_listed_below_the_working_directory() {
        let temp = tempfile::tempdir().unwrap();
        let project = temp.path().join("project");
        std::fs::create_dir_all(project.join("src")).unwrap();
        std::fs::create_dir_all(project.join("crates").join("core")).unwrap();
        std::fs::write(project.join("src").join("CLAUDE.md"), "nested").unwrap();
        std::fs::write(
            project.join("crates").join("core").join("AGENTS.md"),
            "nested",
        )
        .unwrap();
        let env = environment(temp.path());

        let listing = discover(&project, &env);
        let rows = nested_rows(&listing);

        assert_eq!(rows.len(), 2);
        assert!(rows.iter().any(|(label, detail)| {
            label == "src/CLAUDE.md" && detail.contains("Claude reads this when work enters src")
        }));
        assert!(rows.iter().any(|(label, detail)| {
            label == "crates/core/AGENTS.md" && detail.contains("Codex reads this when work enters")
        }));
    }

    #[test]
    fn nested_scan_skips_hidden_and_build_directories() {
        let temp = tempfile::tempdir().unwrap();
        let project = temp.path().join("project");
        for directory in [".git", "node_modules/pkg", "target/debug", ".worktrees/w"] {
            let path = project.join(directory);
            std::fs::create_dir_all(&path).unwrap();
            std::fs::write(path.join("CLAUDE.md"), "ignored").unwrap();
        }
        let env = environment(temp.path());

        let listing = discover(&project, &env);

        assert!(nested_rows(&listing).is_empty());
    }

    #[test]
    fn nested_scan_stops_at_the_depth_limit() {
        let temp = tempfile::tempdir().unwrap();
        let project = temp.path().join("project");
        let deep = project.join("a/b/c/d/e/f");
        std::fs::create_dir_all(&deep).unwrap();
        std::fs::write(deep.join("CLAUDE.md"), "listed").unwrap();
        let too_deep = project.join("a/b/c/d/e/f/g");
        std::fs::create_dir_all(&too_deep).unwrap();
        std::fs::write(too_deep.join("CLAUDE.md"), "not listed").unwrap();
        let env = environment(temp.path());

        let listing = discover(&project, &env);
        let rows = nested_rows(&listing);

        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].0, "a/b/c/d/e/f/CLAUDE.md");
        assert!(
            listing
                .warnings
                .iter()
                .any(|warning| warning.contains("stopped at depth 6")),
            "warnings: {:?}",
            listing.warnings
        );
    }

    #[test]
    fn nested_scan_stops_at_the_file_cap() {
        let temp = tempfile::tempdir().unwrap();
        let project = temp.path().join("project");
        for index in 0..=MAX_NESTED_INSTRUCTION_FILES {
            let directory = project.join(format!("dir{index:03}"));
            std::fs::create_dir_all(&directory).unwrap();
            std::fs::write(directory.join("CLAUDE.md"), "nested").unwrap();
        }
        let env = environment(temp.path());

        let listing = discover(&project, &env);

        assert_eq!(nested_rows(&listing).len(), MAX_NESTED_INSTRUCTION_FILES);
        assert!(
            listing.warnings.iter().any(|warning| warning
                .contains(&format!("stopped at {MAX_NESTED_INSTRUCTION_FILES} files"))),
            "warnings: {:?}",
            listing.warnings
        );
    }

    #[test]
    fn nested_scan_omits_the_working_directory_files() {
        let temp = tempfile::tempdir().unwrap();
        let project = temp.path().join("project");
        std::fs::create_dir_all(&project).unwrap();
        std::fs::write(project.join("CLAUDE.md"), "project").unwrap();
        std::fs::write(project.join("AGENTS.md"), "agents").unwrap();
        let env = environment(temp.path());

        let listing = discover(&project, &env);

        assert!(nested_rows(&listing).is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn nested_scan_does_not_follow_symlinked_directories() {
        use std::os::unix::fs::symlink;

        let temp = tempfile::tempdir().unwrap();
        let project = temp.path().join("project");
        std::fs::create_dir_all(&project).unwrap();
        let outside = temp.path().join("outside");
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("CLAUDE.md"), "outside").unwrap();
        symlink(&outside, project.join("linked")).unwrap();
        let env = environment(temp.path());

        let listing = discover(&project, &env);

        assert!(nested_rows(&listing).is_empty());
    }
}
