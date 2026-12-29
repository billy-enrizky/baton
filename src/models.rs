use anyhow::{Context, Result};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use unicode_normalization::char::is_combining_mark;

use crate::types::ProviderId;

/// This bound only guards against an unbounded catalog from a hostile or
/// broken endpoint. 1000 covers every harness we know.
pub const MAX_CACHED_MODELS: usize = 1000;
/// A full 1000-model listing with long provider prefixes stays under this
/// bound, and the bound still rejects a runaway file.
const MAX_MODEL_CACHE_BYTES: u64 = 256 * 1024;

/// One loaded catalog and where each part came from, so a notice can say
/// whether the listing was live, cached, or both.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelCatalog {
    pub models: Vec<String>,
    /// Model id -> the reasoning efforts the harness reported for that model.
    /// Empty for models that only came from the cache or the static catalog.
    pub efforts: BTreeMap<String, Vec<String>>,
    pub live: usize,
    pub cached: usize,
    pub cached_age: Option<std::time::Duration>,
    pub error: Option<String>,
}

/// One model a harness offered in a live catalog together with the reasoning
/// efforts it advertises for it. An empty `efforts` list means the harness
/// reported no per-model levels, so the picker falls back to the provider
/// list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelListing {
    pub id: String,
    pub efforts: Vec<String>,
    /// The level the harness runs when none is picked, when it reports one.
    pub default_effort: Option<String>,
}

impl ModelListing {
    pub fn id_only(id: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            efforts: Vec::new(),
            default_effort: None,
        }
    }
}

impl From<String> for ModelListing {
    fn from(id: String) -> Self {
        Self::id_only(id)
    }
}

/// The folded query variants a composer `@` model mention tries: `:` and `/`
/// split words, then a second variant splits hyphens too. A mention shorter
/// than two non-space characters matches nothing, so `@g` does not flood the
/// picker with models.
pub fn model_mention_queries(query: &str) -> Vec<String> {
    let spaced = crate::search::fold_search_text(query)
        .split([':', '/'])
        .collect::<Vec<_>>()
        .join(" ");
    let spaced = spaced.split_whitespace().collect::<Vec<_>>().join(" ");
    if spaced.is_empty() {
        return Vec::new();
    }
    let unhyphenated = spaced
        .replace('-', " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if unhyphenated
        .chars()
        .filter(|character| !character.is_whitespace())
        .count()
        < 2
    {
        return Vec::new();
    }
    if unhyphenated == spaced {
        vec![spaced]
    } else {
        vec![spaced, unhyphenated]
    }
}

/// True when every word of a mention query starts a word of the folded
/// provider and model search text, as T3's model mention matcher does.
pub fn model_mention_matches_words(search_text: &str, words: &str) -> bool {
    words.split_whitespace().all(|token| {
        let mut rest = search_text;
        if token.is_empty() {
            return false;
        }
        while let Some(index) = rest.find(token) {
            let boundary = rest[..index].chars().next_back().is_none_or(|character| {
                !character.is_alphanumeric() && !is_combining_mark(character)
            });
            if boundary {
                return true;
            }
            let step = rest[index..]
                .chars()
                .next()
                .map(char::len_utf8)
                .unwrap_or(token.len());
            rest = &rest[index + step..];
        }
        false
    })
}

/// True when a model mention query matches the folded provider and model
/// search text.
pub fn model_mention_matches(search_text: &str, query: &str) -> bool {
    model_mention_queries(query)
        .iter()
        .any(|words| model_mention_matches_words(search_text, words))
}

/// Folded words that find a model in the composer `@` picker: the harness
/// name and the model id.
pub fn model_mention_search_text(provider: &str, model: &str) -> String {
    crate::search::fold_search_text(&format!("{provider} {model}"))
}

/// The effort rows the `/switch` effort step offers for one model: `default`
/// then the levels the harness reported for that model. A model that reports
/// `persistent` offers it; a model that reports its own levels but not
/// `persistent` does not, because a gateway can reject a level the model does
/// not list. A model with no reported levels falls back to the provider list,
/// which includes Baton's Codex-only `persistent` row.
pub fn model_effort_choices(provider: ProviderId, reported: &[String]) -> Vec<String> {
    let mut levels = vec!["default".to_string()];
    for level in reported {
        let Some(level) = crate::types::normalize_reasoning_effort(level) else {
            continue;
        };
        if crate::types::is_effort_clear(&level) || levels.iter().any(|known| known == &level) {
            continue;
        }
        levels.push(level);
    }
    if levels.len() == 1 {
        return crate::types::effort_values(&provider.into())
            .iter()
            .map(|level| (*level).to_string())
            .collect();
    }
    levels
}

/// The strength order shared with Orca for the effort levels the harnesses
/// name. Unknown levels keep whatever the user picked.
const EFFORT_ORDER: [&str; 9] = [
    "none", "off", "minimal", "low", "medium", "high", "xhigh", "max", "ultra",
];

pub fn effort_rank(value: &str) -> Option<usize> {
    let value = value.trim().to_ascii_lowercase();
    EFFORT_ORDER.iter().position(|level| *level == value)
}

/// The strongest of `levels` that is no stronger than `effort`.
pub fn strongest_effort_level_up_to(levels: &[String], effort: &str) -> Option<String> {
    let ceiling = effort_rank(effort)?;
    levels
        .iter()
        .filter(|level| effort_rank(level).is_some_and(|rank| rank <= ceiling))
        .max_by_key(|level| effort_rank(level).unwrap_or(0))
        .cloned()
}

/// Codex's own replacement rule for an effort the chosen model does not list,
/// matching Orca: keep `none` and unknown levels; run `ultra` or `persistent`
/// as the model default; otherwise lower a known level to the strongest listed
/// level at or below it, then fall back to the model default. Returns `None`
/// when the model lists levels but none can run the pick.
pub fn codex_effort_to_run(
    effort: &str,
    levels: &[String],
    default_effort: Option<&str>,
) -> Option<String> {
    let effort = effort.trim().to_ascii_lowercase();
    if effort == "none" || levels.iter().any(|level| level == &effort) {
        return Some(effort);
    }
    let default = default_effort
        .map(str::trim)
        .map(str::to_ascii_lowercase)
        .filter(|value| levels.iter().any(|level| level == value));
    if effort == "ultra" || effort == "persistent" {
        return default;
    }
    if effort_rank(&effort).is_none() {
        return Some(effort);
    }
    strongest_effort_level_up_to(levels, &effort).or(default)
}

pub fn catalog(provider: ProviderId) -> &'static [&'static str] {
    match provider {
        ProviderId::Claude => &["claude-opus-5-5", "claude-sonnet-5-5", "claude-haiku-4-5"],
        ProviderId::Codex => &[
            "gpt-6.3-astra",
            "gpt-6.1-sol",
            "gpt-6.2-sol",
            "gpt-6.2-astra",
            "gpt-5.6-luna",
            "gpt-5.6-terra",
            "gpt-6-astra",
        ],
        ProviderId::Cursor => &["composer-2.5"],
        ProviderId::Grok => &["grok-build", "grok-4.6", "grok-4.5"],
        ProviderId::OpenCode => &["anthropic/claude-sonnet-4-5", "openai/gpt-6.1-sol"],
        // The ACP server reports these families for a subscription profile.
        // An API profile serves the Gemini API names instead, so the live
        // catalog replaces this list whenever it is reachable.
        ProviderId::Antigravity => &[
            "gemini-4-neon",
            "gemini-4-carbon",
            "gemini-4-hydrogen",
            "gemini-pro-orchestrator-neon",
            "gemini-pro-orchestrator",
            "gemini-pro-orchestrator-argon",
            "claude-opus-5-5",
            "claude-sonnet-5-5",
        ],
    }
}

pub fn default_model(provider: ProviderId) -> &'static str {
    catalog(provider).first().copied().unwrap_or("default")
}

/// Antigravity exposes model families as config values and encodes the
/// thinking level in the variant id.
pub fn antigravity_model_family(model: &str) -> &str {
    for suffix in ["-xhigh", "-high", "-medium", "-low"] {
        if let Some(family) = model.strip_suffix(suffix) {
            return family;
        }
    }
    model
}

/// The thinking level encoded in an advertised Antigravity model id.
pub fn antigravity_model_level(model: &str) -> Option<&str> {
    ["xhigh", "high", "medium", "low"]
        .into_iter()
        .find(|level| model.ends_with(&format!("-{level}")))
}

const ANTIGRAVITY_FAMILY_LABELS: &[(&str, &str)] = &[
    ("claude opus 5.5", "claude-opus-5-5"),
    ("claude sonnet 5.5", "claude-sonnet-5-5"),
    ("gemini 3.1 pro", "gemini-3.1-pro"),
    ("gemini 3.7 flash", "gemini-3.7-flash"),
    ("gemini 3.8 flash", "gemini-3.8-flash"),
    ("gemini 4 argon", "gemini-4-argon"),
    ("gemini 4 carbon", "gemini-4-carbon"),
    ("gemini 4 hydrogen", "gemini-4-hydrogen"),
    ("gemini 4 neon", "gemini-4-neon"),
    ("gemini pro orchestrator", "gemini-pro-orchestrator"),
    (
        "gemini pro orchestrator argon",
        "gemini-pro-orchestrator-argon",
    ),
    (
        "gemini pro orchestrator neon",
        "gemini-pro-orchestrator-neon",
    ),
];

fn antigravity_level_from_label(label: &str) -> Option<&'static str> {
    match label.trim().to_ascii_lowercase().as_str() {
        "low" => Some("low"),
        "medium" => Some("medium"),
        "high" => Some("high"),
        "xhigh" | "x-high" | "extra high" | "extra-high" => Some("xhigh"),
        _ => None,
    }
}

fn antigravity_family_from_label(label: &str) -> Option<&'static str> {
    let needle = label.trim().to_ascii_lowercase();
    ANTIGRAVITY_FAMILY_LABELS
        .iter()
        .find(|(label, _)| *label == needle)
        .map(|(_, id)| *id)
}

/// Maps a known Antigravity display label to its model id. Unknown labels and
/// malformed levels return `None` rather than being sent as a family.
pub fn antigravity_model_id(model: &str) -> Option<String> {
    let trimmed = model.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some((family_label, level_part)) = trimmed.rsplit_once(" (") {
        if let Some(level_label) = level_part.strip_suffix(')') {
            let family = antigravity_family_from_label(family_label)?;
            let level = antigravity_level_from_label(level_label)?;
            return Some(format!("{family}-{level}"));
        }
    }
    if trimmed.contains(char::is_whitespace) || trimmed.contains('(') {
        return antigravity_family_from_label(trimmed).map(str::to_string);
    }
    Some(trimmed.to_string())
}

/// The configured level to inherit when an Antigravity model pick names the
/// same family without a level or an explicit effort.
pub fn antigravity_inherited_effort(
    model: &str,
    effort: Option<&str>,
    configured_model: Option<&str>,
) -> Option<String> {
    let model = antigravity_model_id(model)?;
    if effort.is_some() || antigravity_model_level(&model).is_some() {
        return None;
    }
    let configured = antigravity_model_id(configured_model?)?;
    let level = antigravity_model_level(&configured)?;
    (antigravity_model_family(&model) == antigravity_model_family(&configured))
        .then(|| level.to_string())
}

/// Keep the adapter's live order, then append known models the live probe
/// omitted. A short or degraded listing must not hide a model the picker
/// already knew.
pub fn merge_live_catalog(provider: ProviderId, live: Vec<String>) -> Vec<String> {
    merge_catalogs(provider, live, &[])
}

/// Keep the live order, then the last cached full list, then the known
/// catalog. A short or degraded live probe must not hide a model the picker
/// saw before, and the static list must not hide a newer cached one.
pub fn merge_catalogs(provider: ProviderId, live: Vec<String>, cached: &[String]) -> Vec<String> {
    let mut merged = cleaned_models(live);
    for model in cleaned_models(cached.iter().cloned()) {
        if !merged.contains(&model) {
            merged.push(model);
        }
    }
    for known in catalog(provider) {
        if !merged.iter().any(|existing| existing == known) {
            merged.push((*known).to_string());
        }
    }
    merged
}

fn cleaned_models(models: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut cleaned: Vec<String> = Vec::new();
    for model in models {
        let model = model.trim();
        if model.is_empty() || model.chars().any(char::is_control) {
            continue;
        }
        if !cleaned.iter().any(|existing| existing == model) {
            cleaned.push(model.to_string());
        }
        if cleaned.len() == MAX_CACHED_MODELS {
            break;
        }
    }
    cleaned
}

pub fn model_cache_path(home: &Path, provider: ProviderId) -> PathBuf {
    model_cache_path_for(home, provider, None)
}

/// A named profile can point at a different gateway or account, so its live
/// model list gets its own cache file instead of mixing with the default one.
pub fn model_cache_path_for(home: &Path, provider: ProviderId, profile: Option<&str>) -> PathBuf {
    let stem = match profile.filter(|name| crate::config::is_safe_profile_name(name)) {
        Some(profile) => format!("{}-{profile}", provider.as_str()),
        None => provider.as_str().to_string(),
    };
    home.join("model-cache").join(format!("{stem}.json"))
}

/// A symlinked `model-cache` directory could redirect a write outside the
/// home directory, so only a real directory under the home is used.
fn real_cache_directory(home: &Path) -> bool {
    std::fs::symlink_metadata(home.join("model-cache"))
        .map(|metadata| metadata.file_type().is_dir())
        .unwrap_or(false)
}

/// The last full live listing for this provider. A symlink, a directory, an
/// oversized file, or invalid JSON yields an empty cache instead of an error:
/// the picker still opens with the static catalog.
pub fn read_cached_catalog(home: &Path, provider: ProviderId) -> Vec<String> {
    read_cached_catalog_for(home, provider, None)
}

pub fn read_cached_catalog_for(
    home: &Path,
    provider: ProviderId,
    profile: Option<&str>,
) -> Vec<String> {
    read_cached_catalog_tagged(home, provider, profile, None)
}

/// Reads the cached listing only when its stored tag matches `tag`. A codex
/// profile change writes a new digest tag, so the old profile's models are not
/// merged into the new profile's picker.
pub fn read_cached_catalog_tagged(
    home: &Path,
    provider: ProviderId,
    profile: Option<&str>,
    tag: Option<&str>,
) -> Vec<String> {
    if !real_cache_directory(home) {
        return Vec::new();
    }
    let path = model_cache_path_for(home, provider, profile);
    let Ok(metadata) = std::fs::symlink_metadata(&path) else {
        return Vec::new();
    };
    if !metadata.file_type().is_file() || metadata.len() > MAX_MODEL_CACHE_BYTES {
        return Vec::new();
    }
    let Ok(text) = std::fs::read_to_string(&path) else {
        return Vec::new();
    };
    let Ok(value) = serde_json::from_str::<serde_json::Value>(&text) else {
        return Vec::new();
    };
    if value.get("tag").and_then(serde_json::Value::as_str) != tag {
        return Vec::new();
    }
    let models = value
        .get("models")
        .and_then(|models| models.as_array())
        .map(|models| {
            models
                .iter()
                .filter_map(|model| model.as_str().map(str::to_string))
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    cleaned_models(models)
}

/// Reads a Codex `model_catalog_json` file (`{ "models": [{ "slug" | "id",
/// "supported_reasoning_levels": [{ "effort" }] }] }`) into bounded
/// [`ModelListing`] entries. Rejects symlinks, non-files, and oversized files.
pub fn read_codex_model_catalog(path: &Path) -> Vec<ModelListing> {
    let Ok(metadata) = std::fs::symlink_metadata(path) else {
        return Vec::new();
    };
    if !metadata.file_type().is_file() || metadata.len() > MAX_MODEL_CACHE_BYTES {
        return Vec::new();
    }
    let Ok(text) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    let Ok(value) = serde_json::from_str::<serde_json::Value>(&text) else {
        return Vec::new();
    };
    let Some(entries) = value
        .get("models")
        .and_then(serde_json::Value::as_array)
        .or_else(|| value.as_array())
    else {
        return Vec::new();
    };
    let mut listings: Vec<ModelListing> = Vec::new();
    for entry in entries {
        let (raw_id, raw_efforts, default_effort) = if let Some(id) = entry.as_str() {
            (id, Vec::new(), None)
        } else if let Some(obj) = entry.as_object() {
            let Some(id) = obj
                .get("slug")
                .or_else(|| obj.get("id"))
                .and_then(serde_json::Value::as_str)
            else {
                continue;
            };
            let efforts = obj
                .get("supported_reasoning_levels")
                .and_then(serde_json::Value::as_array)
                .map(|levels| {
                    levels
                        .iter()
                        .filter_map(|level| {
                            level
                                .as_str()
                                .or_else(|| {
                                    level.get("effort").and_then(serde_json::Value::as_str)
                                })
                                .and_then(crate::types::normalize_reasoning_effort)
                        })
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            let default_effort = obj
                .get("default_reasoning_level")
                .or_else(|| obj.get("default_reasoning_effort"))
                .or_else(|| obj.get("defaultReasoningEffort"))
                .and_then(serde_json::Value::as_str)
                .and_then(crate::types::normalize_reasoning_effort);
            (id, efforts, default_effort)
        } else {
            continue;
        };
        let id = raw_id.trim();
        if id.is_empty() || id.chars().any(char::is_control) {
            continue;
        }
        if listings.iter().any(|existing| existing.id == id) {
            continue;
        }
        listings.push(ModelListing {
            id: id.to_string(),
            efforts: raw_efforts,
            default_effort,
        });
        if listings.len() == MAX_CACHED_MODELS {
            break;
        }
    }
    listings
}

/// The age of the last written cache, or `None` for a missing, old-format, or
/// unreadable file. A missing timestamp is not guessed.
pub fn read_cached_catalog_age_for(
    home: &Path,
    provider: ProviderId,
    profile: Option<&str>,
) -> Option<std::time::Duration> {
    read_cached_catalog_age_tagged(home, provider, profile, None)
}

pub fn read_cached_catalog_age_tagged(
    home: &Path,
    provider: ProviderId,
    profile: Option<&str>,
    tag: Option<&str>,
) -> Option<std::time::Duration> {
    if !real_cache_directory(home) {
        return None;
    }
    let path = model_cache_path_for(home, provider, profile);
    let metadata = std::fs::symlink_metadata(&path).ok()?;
    if !metadata.file_type().is_file() || metadata.len() > MAX_MODEL_CACHE_BYTES {
        return None;
    }
    let text = std::fs::read_to_string(&path).ok()?;
    let value = serde_json::from_str::<serde_json::Value>(&text).ok()?;
    if value.get("tag").and_then(serde_json::Value::as_str) != tag {
        return None;
    }
    let updated = value.get("updatedAt")?.as_str()?;
    let updated = chrono::DateTime::parse_from_rfc3339(updated)
        .ok()?
        .with_timezone(&chrono::Utc);
    let elapsed = chrono::Utc::now().signed_duration_since(updated);
    if elapsed.num_seconds() < 0 {
        return Some(std::time::Duration::ZERO);
    }
    Some(std::time::Duration::from_secs(elapsed.num_seconds() as u64))
}

/// Replace the cache with a live listing. The caller decides when a listing is
/// full enough to replace the previous one; this function only writes.
pub fn write_cached_catalog(home: &Path, provider: ProviderId, models: &[String]) -> Result<()> {
    write_cached_catalog_for(home, provider, None, models)
}

pub fn write_cached_catalog_for(
    home: &Path,
    provider: ProviderId,
    profile: Option<&str>,
    models: &[String],
) -> Result<()> {
    write_cached_catalog_tagged(home, provider, profile, None, models)
}

pub fn write_cached_catalog_tagged(
    home: &Path,
    provider: ProviderId,
    profile: Option<&str>,
    tag: Option<&str>,
    models: &[String],
) -> Result<()> {
    let cleaned = cleaned_models(models.iter().cloned());
    if cleaned.is_empty() {
        return Ok(());
    }
    let directory = home.join("model-cache");
    std::fs::create_dir_all(&directory)
        .with_context(|| format!("cannot create {}", directory.display()))?;
    let metadata = std::fs::symlink_metadata(&directory)
        .with_context(|| format!("cannot inspect {}", directory.display()))?;
    if !metadata.file_type().is_dir() {
        anyhow::bail!(
            "refusing to write the model cache through {}",
            directory.display()
        );
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&directory, std::fs::Permissions::from_mode(0o700))?;
    }
    let path = model_cache_path_for(home, provider, profile);
    let temp = directory.join(format!(
        ".{}.{}.tmp",
        path.file_stem()
            .and_then(|stem| stem.to_str())
            .unwrap_or(provider.as_str()),
        std::process::id()
    ));
    let updated_at = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    let mut payload_json = serde_json::json!({ "models": cleaned, "updatedAt": updated_at });
    if let Some(tag) = tag {
        payload_json["tag"] = serde_json::json!(tag);
    }
    let payload = format!("{}\n", serde_json::to_string_pretty(&payload_json)?);
    let result = (|| -> Result<()> {
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        use std::io::Write as _;
        let mut handle = options
            .open(&temp)
            .with_context(|| format!("cannot write {}", temp.display()))?;
        handle.write_all(payload.as_bytes())?;
        handle.sync_all()?;
        std::fs::rename(&temp, &path)
            .with_context(|| format!("cannot replace {}", path.display()))?;
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    result
}

/// Deletes a named profile's cached model list. Unsafe names never resolve to
/// the provider cache, so they are ignored instead of deleting the wrong file.
pub fn remove_cached_catalog_for(home: &Path, provider: ProviderId, profile: &str) -> Result<()> {
    if !crate::config::is_safe_profile_name(profile) {
        return Ok(());
    }
    let path = model_cache_path_for(home, provider, Some(profile));
    match std::fs::symlink_metadata(&path) {
        Ok(metadata) if metadata.file_type().is_file() => {
            std::fs::remove_file(&path)
                .with_context(|| format!("cannot remove {}", path.display()))?;
        }
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => {
            return Err(error).with_context(|| format!("cannot inspect {}", path.display()));
        }
    }
    Ok(())
}

/// Moves a named profile's cached model list to a new profile name. Unsafe
/// names and the same name are ignored so the provider cache is never touched.
pub fn rename_cached_catalog_for(
    home: &Path,
    provider: ProviderId,
    from: &str,
    to: &str,
) -> Result<()> {
    if from == to
        || !crate::config::is_safe_profile_name(from)
        || !crate::config::is_safe_profile_name(to)
    {
        return Ok(());
    }
    let from_path = model_cache_path_for(home, provider, Some(from));
    let to_path = model_cache_path_for(home, provider, Some(to));
    let metadata = match std::fs::symlink_metadata(&from_path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => {
            return Err(error).with_context(|| format!("cannot inspect {}", from_path.display()));
        }
    };
    if !metadata.file_type().is_file() {
        return Ok(());
    }
    match std::fs::symlink_metadata(&to_path) {
        Ok(metadata) if metadata.file_type().is_file() || metadata.file_type().is_symlink() => {
            std::fs::remove_file(&to_path)
                .with_context(|| format!("cannot replace {}", to_path.display()))?;
        }
        Ok(_) => {
            anyhow::bail!("cannot replace {}: not a file", to_path.display());
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => {
            return Err(error).with_context(|| format!("cannot inspect {}", to_path.display()));
        }
    }
    std::fs::rename(&from_path, &to_path).with_context(|| {
        format!(
            "cannot rename {} to {}",
            from_path.display(),
            to_path.display()
        )
    })
}

/// The environment variable the harness itself reads for the API key. A
/// custom `apiKeyEnv` changes where baton reads the key, not where the child
/// expects it.
pub fn native_api_key_env(provider: ProviderId) -> &'static str {
    api_key_env(provider)
}

/// The environment variables a harness reads for a custom API base URL. Some
/// CLIs use separate chat and model-list variables. Antigravity appends its
/// own `/v1beta` paths, so its value is the endpoint root; Cursor and Grok
/// use the OpenAI-compatible `/v1` base.
pub fn base_url_envs(provider: ProviderId) -> &'static [&'static str] {
    match provider {
        ProviderId::Antigravity => &["GOOGLE_GEMINI_BASE_URL"],
        ProviderId::Grok => &["GROK_XAI_API_BASE_URL", "GROK_MODELS_BASE_URL"],
        _ => &[],
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProviderCapabilities {
    /// The harness accepts a provider-neutral API base URL.
    pub custom_base_url: bool,
    /// The harness can use an API key.
    pub api_key: bool,
    /// The harness has its own interactive login.
    pub vendor_login: bool,
}

pub fn capabilities(provider: ProviderId) -> ProviderCapabilities {
    match provider {
        ProviderId::Antigravity => ProviderCapabilities {
            custom_base_url: true,
            api_key: true,
            vendor_login: false,
        },
        ProviderId::Grok => ProviderCapabilities {
            custom_base_url: true,
            api_key: true,
            vendor_login: true,
        },
        // Cursor validates its own keys and has no custom-endpoint mode.
        ProviderId::Cursor => ProviderCapabilities {
            custom_base_url: false,
            api_key: true,
            vendor_login: true,
        },
        ProviderId::Claude | ProviderId::Codex | ProviderId::OpenCode => ProviderCapabilities {
            custom_base_url: false,
            api_key: true,
            vendor_login: true,
        },
    }
}

pub fn api_key_env(provider: ProviderId) -> &'static str {
    match provider {
        ProviderId::Claude => "ANTHROPIC_API_KEY",
        ProviderId::Codex => "OPENAI_API_KEY",
        ProviderId::Cursor => "CURSOR_API_KEY",
        ProviderId::Grok => "XAI_API_KEY",
        ProviderId::OpenCode => "OPENCODE_API_KEY",
        ProviderId::Antigravity => "GEMINI_API_KEY",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn antigravity_display_labels_map_to_ids_and_levels() {
        assert_eq!(
            antigravity_model_id("Gemini 4 Carbon (High)").as_deref(),
            Some("gemini-4-carbon-high")
        );
        assert_eq!(
            antigravity_model_id("Gemini 4 Neon (XHigh)").as_deref(),
            Some("gemini-4-neon-xhigh")
        );
        assert_eq!(
            antigravity_model_id("Gemini 3.1 Pro").as_deref(),
            Some("gemini-3.1-pro")
        );
        assert_eq!(
            antigravity_model_id("Claude Opus 5.5").as_deref(),
            Some("claude-opus-5-5")
        );
        assert_eq!(
            antigravity_model_id("gemini-4-neon-high").as_deref(),
            Some("gemini-4-neon-high")
        );
        assert_eq!(antigravity_model_id("Gemini 9 Unknown (High)"), None);
        assert_eq!(antigravity_model_id("Gemini 4 Carbon (Extreme)"), None);
    }

    #[test]
    fn antigravity_inherits_a_configured_level_only_for_the_same_family() {
        assert_eq!(
            antigravity_inherited_effort("gemini-4-neon", None, Some("gemini-4-neon-xhigh"))
                .as_deref(),
            Some("xhigh")
        );
        assert_eq!(
            antigravity_inherited_effort("gemini-4-neon", Some("low"), Some("gemini-4-neon-xhigh")),
            None
        );
        assert_eq!(
            antigravity_inherited_effort("gemini-4-neon-low", None, Some("gemini-4-neon-xhigh")),
            None
        );
        assert_eq!(
            antigravity_inherited_effort("gemini-4-carbon", None, Some("gemini-4-neon-xhigh")),
            None
        );
        assert_eq!(
            antigravity_inherited_effort("gemini-4-neon", None, Some("gemini-4-neon")),
            None
        );
        assert_eq!(
            antigravity_inherited_effort("gemini-4-carbon", None, Some("Gemini 4 Carbon (High)"))
                .as_deref(),
            Some("high")
        );
        assert_eq!(
            antigravity_inherited_effort("Gemini 4 Carbon", None, Some("Gemini 4 Carbon (High)"))
                .as_deref(),
            Some("high")
        );
        assert_eq!(
            antigravity_inherited_effort("gemini-4-neon", None, Some("Gemini 9 Unknown (High)")),
            None
        );
    }

    #[test]
    fn only_harnesses_with_a_custom_endpoint_mode_advertise_one() {
        assert!(!capabilities(ProviderId::Cursor).custom_base_url);
        assert!(capabilities(ProviderId::Grok).custom_base_url);
        assert!(capabilities(ProviderId::Antigravity).custom_base_url);
        assert!(base_url_envs(ProviderId::Cursor).is_empty());
        assert!(base_url_envs(ProviderId::Grok).contains(&"GROK_XAI_API_BASE_URL"));
    }

    #[test]
    fn codex_catalog_includes_the_default_role_models() {
        let catalog = catalog(ProviderId::Codex);
        assert!(catalog.contains(&"gpt-6.2-sol"));
        assert!(catalog.contains(&"gpt-6.2-astra"));
    }

    #[test]
    fn codex_catalog_opens_on_the_current_default_model() {
        assert_eq!(default_model(ProviderId::Codex), "gpt-6.3-astra");
        assert_eq!(catalog(ProviderId::Codex)[0], "gpt-6.3-astra");
        assert!(catalog(ProviderId::Codex).contains(&"gpt-6.1-sol"));
        assert!(catalog(ProviderId::Codex).contains(&"gpt-6.2-astra"));
    }

    #[test]
    fn live_catalog_merge_keeps_live_order_and_adds_known_models() {
        let merged = merge_live_catalog(
            ProviderId::Codex,
            vec![
                " gpt-6.1-sol ".to_string(),
                "new-model".to_string(),
                "gpt-6.1-sol".to_string(),
                String::new(),
            ],
        );
        assert_eq!(merged[0], "gpt-6.1-sol");
        assert_eq!(merged[1], "new-model");
        assert!(merged.contains(&"gpt-6.2-sol".to_string()));
        assert_eq!(
            merged
                .iter()
                .filter(|model| model.as_str() == "gpt-6.1-sol")
                .count(),
            1
        );
    }

    #[test]
    fn live_catalog_merge_keeps_250_distinct_models() {
        let live: Vec<String> = (0..250).map(|index| format!("model-{index}")).collect();
        let merged = merge_live_catalog(ProviderId::Cursor, live.clone());
        assert_eq!(merged[..250], live[..]);
    }

    #[test]
    fn live_catalog_merge_bounds_1001_distinct_models_to_1000() {
        let live: Vec<String> = (0..1001).map(|index| format!("model-{index}")).collect();
        let cleaned = cleaned_models(live.clone());
        assert_eq!(cleaned.len(), 1000);
        assert_eq!(cleaned[..], live[..1000]);

        // The known catalog is appended after the bounded live part.
        let merged = merge_live_catalog(ProviderId::Cursor, live);
        assert_eq!(merged[..1000], cleaned[..]);
        assert!(!merged.contains(&"model-1000".to_string()));
    }

    #[test]
    fn a_large_catalog_round_trips_through_the_cache() {
        let home = tempfile::tempdir().unwrap();
        let models: Vec<String> = (0..1000)
            .map(|index| format!("model-{index}-{}", "x".repeat(100)))
            .collect();
        write_cached_catalog(home.path(), ProviderId::OpenCode, &models).unwrap();
        assert_eq!(
            read_cached_catalog(home.path(), ProviderId::OpenCode),
            models
        );
    }

    #[test]
    fn merge_catalogs_keeps_live_then_cached_then_known() {
        let merged = merge_catalogs(
            ProviderId::Codex,
            vec!["live-only".to_string(), "shared".to_string()],
            &["cached-only".to_string(), "shared".to_string()],
        );
        assert_eq!(merged[0], "live-only");
        assert_eq!(merged[1], "shared");
        assert_eq!(merged[2], "cached-only");
        assert!(merged.contains(&"gpt-6.2-sol".to_string()));
        assert_eq!(merged.iter().filter(|model| *model == "shared").count(), 1);
    }

    #[test]
    fn model_cache_round_trips_and_rejects_unsafe_files() {
        let home = tempfile::tempdir().unwrap();
        assert!(read_cached_catalog(home.path(), ProviderId::Codex).is_empty());

        write_cached_catalog(
            home.path(),
            ProviderId::Codex,
            &[
                " gpt-6.1-sol ".to_string(),
                "new-model".to_string(),
                "new-model".to_string(),
                "bad\nmodel".to_string(),
                String::new(),
            ],
        )
        .unwrap();
        assert_eq!(
            read_cached_catalog(home.path(), ProviderId::Codex),
            vec!["gpt-6.1-sol".to_string(), "new-model".to_string()]
        );

        let path = model_cache_path(home.path(), ProviderId::Codex);
        std::fs::write(&path, vec![b'x'; (MAX_MODEL_CACHE_BYTES + 1) as usize]).unwrap();
        assert!(
            read_cached_catalog(home.path(), ProviderId::Codex).is_empty(),
            "an oversized file is ignored"
        );

        std::fs::remove_file(&path).unwrap();
        let target = home.path().join("target.json");
        std::fs::write(&target, r#"{"models":["from-a-symlink"]}"#).unwrap();
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&target, &path).unwrap();
            assert!(
                read_cached_catalog(home.path(), ProviderId::Codex).is_empty(),
                "a symlink is ignored"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_symlinked_model_cache_directory_is_refused() {
        let home = tempfile::tempdir().unwrap();
        let target = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(target.path(), home.path().join("model-cache")).unwrap();

        let result = write_cached_catalog(home.path(), ProviderId::Codex, &["m".to_string()]);
        assert!(result.is_err(), "a symlinked cache directory is refused");
        assert_eq!(
            std::fs::read_dir(target.path()).unwrap().count(),
            0,
            "nothing is written through the symlink"
        );
        assert!(read_cached_catalog(home.path(), ProviderId::Codex).is_empty());
        assert!(read_cached_catalog_age_for(home.path(), ProviderId::Codex, None).is_none());
    }

    #[test]
    fn model_cache_separates_named_profiles() {
        let home = tempfile::tempdir().unwrap();
        write_cached_catalog(home.path(), ProviderId::Codex, &["base-model".to_string()]).unwrap();
        write_cached_catalog_for(
            home.path(),
            ProviderId::Codex,
            Some("work"),
            &["gateway-model".to_string()],
        )
        .unwrap();

        assert_eq!(
            read_cached_catalog(home.path(), ProviderId::Codex),
            vec!["base-model".to_string()]
        );
        assert_eq!(
            read_cached_catalog_for(home.path(), ProviderId::Codex, Some("work")),
            vec!["gateway-model".to_string()]
        );
        assert_eq!(
            model_cache_path_for(home.path(), ProviderId::Codex, Some("work"))
                .file_name()
                .and_then(|name| name.to_str()),
            Some("codex-work.json")
        );
        assert_eq!(
            model_cache_path_for(home.path(), ProviderId::Codex, Some("../escape")),
            model_cache_path(home.path(), ProviderId::Codex),
            "an unsafe profile name cannot escape the cache directory"
        );
    }

    #[test]
    fn remove_cached_catalog_for_deletes_only_a_safe_named_profile() {
        let home = tempfile::tempdir().unwrap();
        write_cached_catalog(home.path(), ProviderId::Codex, &["base-model".to_string()]).unwrap();
        write_cached_catalog_for(
            home.path(),
            ProviderId::Codex,
            Some("work"),
            &["gateway-model".to_string()],
        )
        .unwrap();
        write_cached_catalog_for(
            home.path(),
            ProviderId::Codex,
            Some("personal"),
            &["personal-model".to_string()],
        )
        .unwrap();

        remove_cached_catalog_for(home.path(), ProviderId::Codex, "work").unwrap();
        assert!(
            read_cached_catalog_for(home.path(), ProviderId::Codex, Some("work")).is_empty(),
            "the deleted profile cache is gone"
        );
        assert_eq!(
            read_cached_catalog_for(home.path(), ProviderId::Codex, Some("personal")),
            vec!["personal-model".to_string()]
        );
        assert_eq!(
            read_cached_catalog(home.path(), ProviderId::Codex),
            vec!["base-model".to_string()]
        );

        remove_cached_catalog_for(home.path(), ProviderId::Codex, "../escape").unwrap();
        assert_eq!(
            read_cached_catalog(home.path(), ProviderId::Codex),
            vec!["base-model".to_string()],
            "an unsafe name never deletes the provider cache"
        );
        remove_cached_catalog_for(home.path(), ProviderId::Codex, "missing").unwrap();
    }

    #[test]
    fn rename_cached_catalog_for_moves_only_a_safe_named_profile() {
        let home = tempfile::tempdir().unwrap();
        write_cached_catalog(home.path(), ProviderId::Codex, &["base-model".to_string()]).unwrap();
        write_cached_catalog_for(
            home.path(),
            ProviderId::Codex,
            Some("work"),
            &["gateway-model".to_string()],
        )
        .unwrap();
        write_cached_catalog_for(
            home.path(),
            ProviderId::Codex,
            Some("office"),
            &["stale-model".to_string()],
        )
        .unwrap();

        rename_cached_catalog_for(home.path(), ProviderId::Codex, "work", "office").unwrap();
        assert!(
            read_cached_catalog_for(home.path(), ProviderId::Codex, Some("work")).is_empty(),
            "the old cache is gone"
        );
        assert_eq!(
            read_cached_catalog_for(home.path(), ProviderId::Codex, Some("office")),
            vec!["gateway-model".to_string()],
            "the stale destination cache is replaced"
        );
        assert_eq!(
            read_cached_catalog(home.path(), ProviderId::Codex),
            vec!["base-model".to_string()]
        );

        rename_cached_catalog_for(home.path(), ProviderId::Codex, "../escape", "other").unwrap();
        rename_cached_catalog_for(home.path(), ProviderId::Codex, "missing", "other").unwrap();
        assert_eq!(
            read_cached_catalog(home.path(), ProviderId::Codex),
            vec!["base-model".to_string()],
            "unsafe or missing names never touch the provider cache"
        );
    }

    #[cfg(unix)]
    #[test]
    fn cache_age_is_recorded_and_old_files_are_unknown() {
        let home = tempfile::tempdir().unwrap();
        assert!(read_cached_catalog_age_for(home.path(), ProviderId::Codex, None).is_none());
        write_cached_catalog(home.path(), ProviderId::Codex, &["gpt-6.1-sol".to_string()]).unwrap();
        let age = read_cached_catalog_age_for(home.path(), ProviderId::Codex, None).unwrap();
        assert!(age < std::time::Duration::from_secs(60));
        let path = model_cache_path(home.path(), ProviderId::Codex);
        std::fs::write(&path, r#"{"models":["legacy"]}"#).unwrap();
        assert!(read_cached_catalog_age_for(home.path(), ProviderId::Codex, None).is_none());
        std::fs::write(&path, r#"{"models":["legacy"],"updatedAt":"not-a-date"}"#).unwrap();
        assert!(read_cached_catalog_age_for(home.path(), ProviderId::Codex, None).is_none());
    }

    #[cfg(unix)]
    #[test]
    fn model_cache_files_are_private() {
        use std::os::unix::fs::PermissionsExt;
        let home = tempfile::tempdir().unwrap();
        write_cached_catalog(home.path(), ProviderId::Codex, &["gpt-6.1-sol".to_string()]).unwrap();
        let directory = std::fs::metadata(home.path().join("model-cache"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        let file = std::fs::metadata(model_cache_path(home.path(), ProviderId::Codex))
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(directory, 0o700);
        assert_eq!(file, 0o600);
    }

    #[test]
    fn live_catalog_merge_returns_the_known_catalog_when_live_is_empty() {
        let merged = merge_live_catalog(ProviderId::Antigravity, Vec::new());
        let expected = catalog(ProviderId::Antigravity)
            .iter()
            .map(|model| (*model).to_string())
            .collect::<Vec<_>>();
        assert_eq!(merged, expected);
    }

    #[test]
    fn model_cache_is_tagged_by_digest() {
        let home = tempfile::tempdir().unwrap();
        let models = vec!["gpt-6.4".to_string()];
        write_cached_catalog_tagged(
            home.path(),
            ProviderId::Codex,
            Some("work"),
            Some("b90a7eabd017798e"),
            &models,
        )
        .unwrap();
        assert_eq!(
            read_cached_catalog_tagged(
                home.path(),
                ProviderId::Codex,
                Some("work"),
                Some("b90a7eabd017798e")
            ),
            models
        );
        assert!(read_cached_catalog_tagged(
            home.path(),
            ProviderId::Codex,
            Some("work"),
            Some("0123456789abcdef")
        )
        .is_empty());
        assert!(
            read_cached_catalog_tagged(home.path(), ProviderId::Codex, Some("work"), None)
                .is_empty()
        );
        assert!(read_cached_catalog_age_tagged(
            home.path(),
            ProviderId::Codex,
            Some("work"),
            Some("0123456789abcdef")
        )
        .is_none());
        assert!(read_cached_catalog_age_tagged(
            home.path(),
            ProviderId::Codex,
            Some("work"),
            Some("b90a7eabd017798e")
        )
        .is_some());

        // An untagged cache never matches a tagged read, and a tagged cache
        // never matches an untagged read.
        write_cached_catalog_for(home.path(), ProviderId::Codex, Some("base"), &models).unwrap();
        assert_eq!(
            read_cached_catalog_for(home.path(), ProviderId::Codex, Some("base")),
            models
        );
        assert!(read_cached_catalog_tagged(
            home.path(),
            ProviderId::Codex,
            Some("base"),
            Some("b90a7eabd017798e")
        )
        .is_empty());
    }

    #[test]
    fn model_effort_choices_follow_the_reported_model_levels() {
        let reported = vec!["low".to_string(), "high".to_string(), "ultra".to_string()];
        assert_eq!(
            model_effort_choices(ProviderId::Codex, &reported),
            vec!["default", "low", "high", "ultra"],
            "only the levels the model reported are offered"
        );
        assert!(
            !model_effort_choices(ProviderId::Codex, &reported).contains(&"persistent".to_string()),
            "a model that lists its levels but not persistent does not offer it"
        );
        assert!(
            !model_effort_choices(ProviderId::Codex, &reported).contains(&"xhigh".to_string()),
            "levels the model did not report are not offered"
        );

        let with_none = vec!["none".to_string(), "low".to_string(), "none".to_string()];
        assert_eq!(
            model_effort_choices(ProviderId::Codex, &with_none),
            vec!["default", "low"],
            "a model-reported none collapses into default and duplicates are dropped"
        );

        let with_persistent = vec!["high".to_string(), "persistent".to_string()];
        assert_eq!(
            model_effort_choices(ProviderId::Codex, &with_persistent),
            vec!["default", "high", "persistent"],
            "a model that advertises persistent keeps it"
        );

        assert_eq!(
            model_effort_choices(ProviderId::Codex, &[]),
            crate::types::effort_values(&ProviderId::Codex.into()).to_vec(),
            "no reported levels fall back to the provider list"
        );
        assert_eq!(
            model_effort_choices(ProviderId::Claude, &[]),
            crate::types::effort_values(&ProviderId::Claude.into()).to_vec()
        );
        assert_eq!(
            model_effort_choices(ProviderId::Claude, &["high".to_string()]),
            vec!["default", "high"],
            "providers without a Codex extension keep only the reported levels"
        );
    }

    #[test]
    fn codex_replaces_an_effort_the_model_does_not_list() {
        let levels = |values: &[&str]| values.iter().map(|value| value.to_string()).collect::<Vec<_>>();
        let up_to_xhigh = levels(&["low", "medium", "high", "xhigh"]);
        let full = levels(&["low", "medium", "high", "xhigh", "max"]);

        assert_eq!(
            codex_effort_to_run("persistent", &full, Some("max")).as_deref(),
            Some("max"),
            "persistent runs as the model default"
        );
        assert_eq!(
            codex_effort_to_run("max", &up_to_xhigh, Some("medium")).as_deref(),
            Some("xhigh"),
            "a known level above the model lowers to its highest listed level"
        );
        assert_eq!(
            codex_effort_to_run("max", &up_to_xhigh, None).as_deref(),
            Some("xhigh"),
            "no listed default still lowers to the strongest listed level"
        );
        assert_eq!(
            codex_effort_to_run("ultra", &full, Some("medium")).as_deref(),
            Some("medium"),
            "ultra runs as the model default"
        );
        assert_eq!(
            codex_effort_to_run("persistent", &full, Some("minimal")).as_deref(),
            None,
            "a default the model does not list sends no effort"
        );
        assert_eq!(
            codex_effort_to_run("none", &full, Some("max")).as_deref(),
            Some("none"),
            "reasoning off is kept"
        );
        assert_eq!(
            codex_effort_to_run("turbo", &full, Some("max")).as_deref(),
            Some("turbo"),
            "a level Orca does not know is kept"
        );
        assert_eq!(
            codex_effort_to_run("high", &full, Some("max")).as_deref(),
            Some("high"),
            "a listed level is kept"
        );
        assert_eq!(
            strongest_effort_level_up_to(&up_to_xhigh, "max").as_deref(),
            Some("xhigh")
        );
        assert_eq!(strongest_effort_level_up_to(&up_to_xhigh, "low").as_deref(), Some("low"));
        assert_eq!(strongest_effort_level_up_to(&up_to_xhigh, "minimal"), None);
    }

    #[test]
    fn read_codex_model_catalog_reads_the_default_effort() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("catalog.json");
        std::fs::write(
            &path,
            r#"{"models":[{"slug":"sample/deepseek","default_reasoning_level":"max","supported_reasoning_levels":[{"effort":"low"},{"effort":"max"}]},{"slug":"plain"}]}"#,
        )
        .unwrap();
        let listings = read_codex_model_catalog(&path);
        assert_eq!(listings.len(), 2);
        assert_eq!(listings[0].id, "sample/deepseek");
        assert_eq!(listings[0].efforts, vec!["low", "max"]);
        assert_eq!(listings[0].default_effort.as_deref(), Some("max"));
        assert_eq!(listings[1].default_effort, None);
    }

    #[test]
    fn model_mention_matches_provider_and_model_words() {
        let search = model_mention_search_text("opencode", "openrouter/moonshotai/kimi-k3");
        for query in [
            "openrouter kimi",
            "moonshotai kimi",
            "kimi openrouter",
            "opencode kimi",
            "openrouter/moonshotai",
            "opencode:moonshotai",
            "opencode-moonshotai",
            "kimi-k3",
        ] {
            assert!(
                model_mention_matches(&search, query),
                "expected a match for {query}"
            );
        }
        for query in ["", " ", ":", "/", "g", "openrouter other", "kimi missing"] {
            assert!(
                !model_mention_matches(&search, query),
                "expected no match for {query}"
            );
        }
    }

    #[test]
    fn model_mention_matches_requires_a_word_start() {
        let search = model_mention_search_text("codex", "gpt-6.1-sol");
        assert!(model_mention_matches(&search, "gpt"));
        assert!(model_mention_matches(&search, "6.1"));
        assert!(model_mention_matches(&search, "sol"));
        assert!(!model_mention_matches(&search, "pt"));
        assert!(!model_mention_matches(&search, "odex"));
        let opener = model_mention_search_text("opencode", "anthropic/claude-opus-5-5");
        assert!(!model_mention_matches(&opener, "pus"));
        assert!(model_mention_matches(&opener, "opus"));
    }

    #[test]
    fn model_mention_matches_folds_accents_and_keeps_non_latin_marks() {
        let cafe = model_mention_search_text("pi", "Café Pro");
        assert!(model_mention_matches(&cafe, "cafe\u{301}"));
        let cyrillic = model_mention_search_text("pi", "Х\u{308}уз");
        assert!(!model_mention_matches(&cyrillic, "уз"));
    }
}
