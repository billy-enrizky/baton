//! Host-side speech transcription: local whisper.cpp first, then an
//! OpenAI-compatible endpoint resolved from the Codex provider config.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use base64::Engine;
use serde_json::{json, Value};

use crate::config::{self, ApiSource};
use crate::types::ProviderId;

pub const MAX_AUDIO_BYTES: usize = 8 * 1024 * 1024;
pub const ACCEPTED_MIME_TYPES: &[&str] = &[
    "audio/wav",
    "audio/webm",
    "audio/ogg",
    "audio/mp4",
    "audio/mpeg",
];
pub const DEFAULT_SPEECH_MODEL: &str = "gpt-4o-mini-transcribe";
pub const DEFAULT_OPENAI_ENDPOINT: &str = "https://api.openai.com/v1";
const WHISPER_TIMEOUT: Duration = Duration::from_secs(120);
const OPENAI_TIMEOUT: Duration = Duration::from_secs(60);
const MAX_RESPONSE_BYTES: usize = 2 * 1024 * 1024;
const MAX_WHISPER_TEXT_BYTES: usize = 256 * 1024;
const AZURE_API_VERSION: &str = "2024-10-21";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpeechError {
    pub code: &'static str,
    pub message: String,
    pub hint: Option<String>,
}

impl SpeechError {
    fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            hint: None,
        }
    }

    fn with_hint(mut self, hint: impl Into<String>) -> Self {
        self.hint = Some(hint.into());
        self
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Transcription {
    pub text: String,
    pub backend: String,
    pub model: Option<String>,
}

impl Transcription {
    pub fn to_json(&self) -> Value {
        let mut payload = json!({
            "text": self.text,
            "backend": self.backend,
        });
        if let Some(model) = &self.model {
            payload["model"] = json!(model);
        }
        payload
    }
}

/// A cooperative cancel flag a caller can flip while a transcription is in
/// flight. The worker stops the whisper child, or abandons a pending HTTP
/// request, and returns a `cancelled` error promptly.
#[derive(Debug, Clone, Default)]
pub struct SpeechCancel(Arc<AtomicBool>);

impl SpeechCancel {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel(&self) {
        self.0.store(true, Ordering::SeqCst);
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }
}

fn cancelled_error() -> SpeechError {
    SpeechError::new("cancelled", "The transcription was cancelled.")
}

/// The outcome of one transcription request, recorded without the audio or
/// the recognized text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpeechAudit {
    pub backend: String,
    pub bytes: usize,
    pub duration_ms: u64,
    pub ok: bool,
}

impl SpeechAudit {
    /// The audit row result: a failed request is never recorded as `ok`.
    pub fn result(&self) -> &'static str {
        if self.ok {
            "ok"
        } else {
            "error"
        }
    }

    /// The readable, non-sensitive fields kept in the audit row metadata
    /// column: backend, byte count, and duration.
    pub fn metadata_json(&self) -> Value {
        json!({
            "backend": self.backend,
            "bytes": self.bytes,
            "duration_ms": self.duration_ms,
        })
    }

    /// The digested payload. It repeats the metadata, adds the outcome, and
    /// never carries the audio or the transcript text.
    pub fn payload_json(&self) -> Value {
        json!({
            "backend": self.backend,
            "bytes": self.bytes,
            "duration_ms": self.duration_ms,
            "ok": self.ok,
        })
    }
}

pub fn transcribe(
    home: &Path,
    audio_base64: &str,
    mime: &str,
    language: Option<&str>,
) -> (Result<Transcription, SpeechError>, SpeechAudit) {
    let started = Instant::now();
    let bytes = match decode_audio_with_limit(audio_base64, mime, MAX_AUDIO_BYTES) {
        Ok(bytes) => bytes,
        Err(error) => {
            return (
                Err(error),
                SpeechAudit {
                    backend: "none".to_string(),
                    bytes: 0,
                    duration_ms: started.elapsed().as_millis() as u64,
                    ok: false,
                },
            )
        }
    };
    transcribe_bytes_audited_cancellable(home, &bytes, mime, language, &SpeechCancel::new())
}

pub fn transcribe_bytes(
    home: &Path,
    bytes: &[u8],
    mime: &str,
    language: Option<&str>,
) -> Result<Transcription, SpeechError> {
    transcribe_bytes_audited(home, bytes, mime, language).0
}

pub fn transcribe_bytes_audited(
    home: &Path,
    bytes: &[u8],
    mime: &str,
    language: Option<&str>,
) -> (Result<Transcription, SpeechError>, SpeechAudit) {
    transcribe_bytes_audited_cancellable(home, bytes, mime, language, &SpeechCancel::new())
}

pub fn transcribe_bytes_audited_cancellable(
    home: &Path,
    bytes: &[u8],
    mime: &str,
    language: Option<&str>,
    cancel: &SpeechCancel,
) -> (Result<Transcription, SpeechError>, SpeechAudit) {
    let started = Instant::now();
    let (result, backend) = match transcribe_bytes_with_backend(home, bytes, mime, language, cancel)
    {
        Ok((transcription, backend)) => (Ok(transcription), backend),
        Err((error, backend)) => (Err(error), backend),
    };
    let audit = SpeechAudit {
        backend,
        bytes: bytes.len(),
        duration_ms: started.elapsed().as_millis() as u64,
        ok: result.is_ok(),
    };
    (result, audit)
}

/// whisper.cpp builds without its optional FFmpeg decoder read only these
/// containers; WebM and MP4 clips go to the configured endpoint instead.
fn whisper_decodes(mime: &str) -> bool {
    matches!(
        normalized_mime(mime),
        Some("audio/wav") | Some("audio/ogg") | Some("audio/mpeg")
    )
}

fn mime_label(mime: &str) -> &'static str {
    match normalized_mime(mime) {
        Some("audio/webm") => "WebM",
        Some("audio/mp4") => "MP4",
        Some("audio/ogg") => "Ogg",
        Some("audio/mpeg") => "MP3",
        _ => "WAV",
    }
}

fn transcribe_bytes_with_backend(
    home: &Path,
    bytes: &[u8],
    mime: &str,
    language: Option<&str>,
    cancel: &SpeechCancel,
) -> Result<(Transcription, String), (SpeechError, String)> {
    let mime = normalized_mime(mime).ok_or_else(|| {
        (
            SpeechError::new("unsupported_audio", "That audio format is not supported.")
                .with_hint("Use wav, webm, ogg, mp4, or mp3 audio."),
            "none".to_string(),
        )
    })?;
    if bytes.is_empty() {
        return Err((
            SpeechError::new("no_audio", "The audio was empty.")
                .with_hint("Record a clip or pick an audio file."),
            "none".to_string(),
        ));
    }
    if bytes.len() > MAX_AUDIO_BYTES {
        return Err((
            SpeechError::new("audio_too_large", "The audio is larger than 8 MB.")
                .with_hint("Record a shorter clip."),
            "none".to_string(),
        ));
    }
    if cancel.is_cancelled() {
        return Err((cancelled_error(), "none".to_string()));
    }
    let whisper = whisper_plan_from(&|name| std::env::var(name).ok(), &crate::paths::user_home());
    if let Some(plan) = whisper.as_ref() {
        if whisper_decodes(mime) {
            return match run_whisper_plan(plan, bytes, mime, language, cancel) {
                Ok(transcription) => Ok((transcription, "whisper".to_string())),
                Err(error) => Err((error, "whisper".to_string())),
            };
        }
    }
    if let Some(plan) = openai_plan(home) {
        return match run_openai_plan(&plan, bytes, mime, language, cancel) {
            Ok(transcription) => Ok((transcription, "openai".to_string())),
            Err(error) => Err((error, "openai".to_string())),
        };
    }
    if whisper.is_some() {
        return Err((
            SpeechError::new(
                "unsupported_audio",
                format!(
                    "The local Whisper install cannot decode {} audio.",
                    mime_label(mime)
                ),
            )
            .with_hint("Convert the clip to WAV, or add an OpenAI API key in Settings."),
            "none".to_string(),
        ));
    }
    Err((
        SpeechError::new(
            "no_speech_backend",
            "Speech to text needs an OpenAI API key or a local Whisper install.",
        )
        .with_hint("Add an OpenAI API key in Settings, or install whisper.cpp."),
        "none".to_string(),
    ))
}

fn decode_audio_with_limit(
    audio_base64: &str,
    mime: &str,
    limit: usize,
) -> Result<Vec<u8>, SpeechError> {
    if normalized_mime(mime).is_none() {
        return Err(
            SpeechError::new("unsupported_audio", "That audio format is not supported.")
                .with_hint("Use wav, webm, ogg, mp4, or mp3 audio."),
        );
    }
    let trimmed = audio_base64.trim();
    if trimmed.is_empty() {
        return Err(SpeechError::new("no_audio", "The audio was empty.")
            .with_hint("Record a clip or pick an audio file."));
    }
    let decoded_len = base64_decoded_len(trimmed);
    if decoded_len > limit {
        return Err(
            SpeechError::new("audio_too_large", "The audio is larger than 8 MB.")
                .with_hint("Record a shorter clip."),
        );
    }
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(trimmed)
        .map_err(|_| {
            SpeechError::new("invalid_audio", "The audio could not be decoded.")
                .with_hint("Send a base64 audio clip.")
        })?;
    if bytes.len() > limit {
        return Err(
            SpeechError::new("audio_too_large", "The audio is larger than 8 MB.")
                .with_hint("Record a shorter clip."),
        );
    }
    Ok(bytes)
}

fn base64_decoded_len(encoded: &str) -> usize {
    let trimmed = encoded.trim_end_matches('=');
    (trimmed.len() / 4) * 3 + (trimmed.len() % 4) * 3 / 4
}

fn normalized_mime(mime: &str) -> Option<&'static str> {
    let base = mime
        .split(';')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    ACCEPTED_MIME_TYPES
        .iter()
        .copied()
        .find(|accepted| *accepted == base)
}

fn audio_extension(mime: &str) -> &'static str {
    match normalized_mime(mime) {
        Some("audio/webm") => "webm",
        Some("audio/ogg") => "ogg",
        Some("audio/mp4") => "m4a",
        Some("audio/mpeg") => "mp3",
        _ => "wav",
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct WhisperPlan {
    program: PathBuf,
    model: PathBuf,
}

fn whisper_plan_from(env: &dyn Fn(&str) -> Option<String>, home: &Path) -> Option<WhisperPlan> {
    let configured = env("BATON_WHISPER_BIN")
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty());
    let program = match configured {
        Some(path) => PathBuf::from(path),
        None => crate::doctor::find_executable("whisper-cli")
            .or_else(|| crate::doctor::find_executable("whisper"))?,
    };
    if !program.is_file() {
        return None;
    }
    let configured_model = env("BATON_WHISPER_MODEL")
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty());
    let model = match configured_model {
        Some(path) => PathBuf::from(path),
        None => [
            home.join(".cache/whisper/ggml-base.en.bin"),
            home.join(".cache/whisper/ggml-base.bin"),
        ]
        .into_iter()
        .find(|candidate| candidate.is_file())?,
    };
    if !model.is_file() {
        return None;
    }
    Some(WhisperPlan { program, model })
}

fn private_temp_dir(prefix: &str) -> Result<PathBuf, SpeechError> {
    let dir = std::env::temp_dir().join(format!("baton-{prefix}-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).map_err(|_| {
        SpeechError::new("internal", "Could not prepare a temporary file.")
            .with_hint("Check that the temp directory is writable.")
    })?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700));
    }
    Ok(dir)
}

fn write_private(path: &Path, bytes: &[u8]) -> Result<(), SpeechError> {
    use std::io::Write;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path).map_err(|_| {
        SpeechError::new("internal", "Could not write a temporary audio file.")
            .with_hint("Check that the temp directory is writable.")
    })?;
    file.write_all(bytes).map_err(|_| {
        SpeechError::new("internal", "Could not write a temporary audio file.")
            .with_hint("Check that the temp directory is writable.")
    })
}

fn safe_language(language: &str) -> Option<&str> {
    let trimmed = language.trim();
    if trimmed.is_empty()
        || trimmed.len() > 16
        || !trimmed
            .chars()
            .all(|ch| ch.is_ascii_alphabetic() || ch == '-' || ch == '_')
    {
        return None;
    }
    Some(trimmed)
}

/// The argv whisper.cpp receives after the program name.
fn whisper_args(model: &Path, input: &Path, language: Option<&str>) -> Vec<String> {
    let mut args = vec![
        "-m".to_string(),
        model.display().to_string(),
        "-f".to_string(),
        input.display().to_string(),
        "-nt".to_string(),
        "-otxt".to_string(),
    ];
    if let Some(language) = language.and_then(safe_language) {
        args.push("-l".to_string());
        args.push(language.to_string());
    }
    args
}

fn run_whisper_plan(
    plan: &WhisperPlan,
    bytes: &[u8],
    mime: &str,
    language: Option<&str>,
    cancel: &SpeechCancel,
) -> Result<Transcription, SpeechError> {
    let dir = private_temp_dir("whisper")?;
    let result = run_whisper_in(plan, bytes, mime, language, &dir, cancel);
    let _ = std::fs::remove_dir_all(&dir);
    result
}

fn run_whisper_in(
    plan: &WhisperPlan,
    bytes: &[u8],
    mime: &str,
    language: Option<&str>,
    dir: &Path,
    cancel: &SpeechCancel,
) -> Result<Transcription, SpeechError> {
    let input = dir.join(format!("audio.{}", audio_extension(mime)));
    write_private(&input, bytes)?;
    let stdout_path = dir.join("stdout.log");
    let stderr_path = dir.join("stderr.log");
    let stdout = std::fs::File::create(&stdout_path)
        .map_err(|_| SpeechError::new("internal", "Could not prepare the whisper output."))?;
    let stderr = std::fs::File::create(&stderr_path)
        .map_err(|_| SpeechError::new("internal", "Could not prepare the whisper output."))?;
    let mut child = std::process::Command::new(&plan.program)
        .args(whisper_args(&plan.model, &input, language))
        .stdin(Stdio::null())
        .stdout(Stdio::from(stdout))
        .stderr(Stdio::from(stderr))
        .spawn()
        .map_err(|_| {
            SpeechError::new("whisper_failed", "The local transcription could not start.")
                .with_hint("Check that whisper.cpp runs on this machine.")
        })?;
    let deadline = Instant::now() + WHISPER_TIMEOUT;
    let status = loop {
        if cancel.is_cancelled() {
            let _ = child.kill();
            let _ = child.wait();
            return Err(cancelled_error());
        }
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(SpeechError::new(
                    "whisper_timeout",
                    "The local transcription timed out.",
                )
                .with_hint("Try a shorter clip or a smaller model."));
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(20)),
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(
                    SpeechError::new("whisper_failed", "The local transcription failed.")
                        .with_hint("Check the whisper.cpp install and model file."),
                );
            }
        }
    };
    if !status.success() {
        return Err(
            SpeechError::new("whisper_failed", "The local transcription failed.")
                .with_hint("Check the whisper.cpp install and model file."),
        );
    }
    let text_path = dir.join(format!("{}.txt", input.display()));
    let text = std::fs::read_to_string(&text_path)
        .ok()
        .filter(|text| !text.trim().is_empty())
        .or_else(|| std::fs::read_to_string(&stdout_path).ok())
        .unwrap_or_default();
    let text = bounded_text(&text);
    if text.is_empty() {
        return Err(SpeechError::new("no_speech", "No speech was recognized."));
    }
    Ok(Transcription {
        text,
        backend: "whisper".to_string(),
        model: plan
            .model
            .file_name()
            .map(|name| name.to_string_lossy().to_string()),
    })
}

fn bounded_text(text: &str) -> String {
    let trimmed = text.trim();
    if trimmed.len() <= MAX_WHISPER_TEXT_BYTES {
        return trimmed.to_string();
    }
    let mut end = MAX_WHISPER_TEXT_BYTES;
    while !trimmed.is_char_boundary(end) {
        end -= 1;
    }
    trimmed[..end].trim().to_string()
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct OpenAiPlan {
    url: String,
    key: String,
    model: String,
    azure: bool,
}

/// The credential and endpoint Codex itself would use for the active profile:
/// the same `provider_auth_env` precedence (inline key, key variable, recipe
/// `apiEnv`, cached `apiKeyCommand`) and the same inherited endpoint variables.
fn openai_plan(home: &Path) -> Option<OpenAiPlan> {
    let resolved = config::resolve_provider_config_pinned(
        ProviderId::Codex,
        home,
        home,
        None,
        None,
        None,
        None,
    );
    let azure = resolved.api_source == Some(ApiSource::Azure);
    let auth_env = config::provider_auth_env(&resolved);
    let env_value = |name: &str| {
        auth_env
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.trim().to_string())
            .filter(|value| !value.is_empty())
    };
    let inherited = |name: &str| {
        std::env::var(name)
            .ok()
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty())
    };
    let key = env_value("OPENAI_API_KEY")
        .or_else(|| azure.then(|| env_value("AZURE_OPENAI_API_KEY")).flatten())?;
    let endpoint = resolved
        .api_base_url
        .clone()
        .filter(|value| !value.trim().is_empty())
        .or_else(|| env_value("OPENAI_BASE_URL"))
        .or_else(|| azure.then(|| env_value("AZURE_OPENAI_ENDPOINT")).flatten())
        .or_else(|| inherited("OPENAI_BASE_URL"))
        .or_else(|| azure.then(|| inherited("AZURE_OPENAI_ENDPOINT")).flatten());
    let model = std::env::var("BATON_SPEECH_MODEL")
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| DEFAULT_SPEECH_MODEL.to_string());
    let url = openai_transcription_url(endpoint.as_deref(), &model, azure).ok()?;
    Some(OpenAiPlan {
        url,
        key,
        model,
        azure,
    })
}

fn openai_transcription_url(
    endpoint: Option<&str>,
    model: &str,
    azure: bool,
) -> Result<String, SpeechError> {
    let raw = endpoint
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or(if azure { "" } else { DEFAULT_OPENAI_ENDPOINT });
    if raw.is_empty() {
        return Err(SpeechError::new(
            "no_speech_backend",
            "Speech to text needs an OpenAI API key or a local Whisper install.",
        )
        .with_hint("Add an OpenAI API key in Settings, or install whisper.cpp."));
    }
    let normalized = config::normalize_custom_endpoint(raw).map_err(|_| {
        SpeechError::new(
            "openai_endpoint",
            "The transcription endpoint is not an http or https URL.",
        )
        .with_hint("Use an http or https URL.")
    })?;
    let Some(endpoint) = normalized else {
        return Err(SpeechError::new(
            "openai_endpoint",
            "The transcription endpoint is not an http or https URL.",
        )
        .with_hint("Use an http or https URL."));
    };
    let trimmed = endpoint.trim_end_matches('/');
    if azure && !trimmed.ends_with("/openai/v1") && !trimmed.contains("/openai/v1/") {
        let version = std::env::var("OPENAI_API_VERSION")
            .ok()
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| AZURE_API_VERSION.to_string());
        return Ok(format!(
            "{trimmed}/openai/deployments/{model}/audio/transcriptions?api-version={version}"
        ));
    }
    if trimmed.ends_with("/audio/transcriptions") {
        return Ok(trimmed.to_string());
    }
    Ok(format!("{trimmed}/audio/transcriptions"))
}

fn multipart_body(
    boundary: &str,
    model: &str,
    language: Option<&str>,
    mime: &str,
    filename: &str,
    bytes: &[u8],
) -> Vec<u8> {
    let mut body = Vec::with_capacity(bytes.len() + 512);
    let field = |body: &mut Vec<u8>, name: &str, value: &str| {
        body.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
        body.extend_from_slice(
            format!("Content-Disposition: form-data; name=\"{name}\"\r\n\r\n").as_bytes(),
        );
        body.extend_from_slice(value.as_bytes());
        body.extend_from_slice(b"\r\n");
    };
    field(&mut body, "model", model);
    if let Some(language) = language.and_then(safe_language) {
        field(&mut body, "language", language);
    }
    body.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
    body.extend_from_slice(
        format!(
            "Content-Disposition: form-data; name=\"file\"; filename=\"{filename}\"\r\nContent-Type: {mime}\r\n\r\n"
        )
        .as_bytes(),
    );
    body.extend_from_slice(bytes);
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    body
}

fn run_openai_plan(
    plan: &OpenAiPlan,
    bytes: &[u8],
    mime: &str,
    language: Option<&str>,
    cancel: &SpeechCancel,
) -> Result<Transcription, SpeechError> {
    if cancel.is_cancelled() {
        return Err(cancelled_error());
    }
    let plan = plan.clone();
    let bytes = bytes.to_vec();
    let mime = mime.to_string();
    let language = language.map(str::to_string);
    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = sender.send(run_openai_on_thread(
            &plan,
            &bytes,
            &mime,
            language.as_deref(),
        ));
    });
    loop {
        match receiver.recv_timeout(Duration::from_millis(20)) {
            Ok(result) => return result,
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                if cancel.is_cancelled() {
                    return Err(cancelled_error());
                }
            }
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                return Err(
                    SpeechError::new("internal", "The transcription stopped unexpectedly.")
                        .with_hint("Try again."),
                )
            }
        }
    }
}

fn run_openai_on_thread(
    plan: &OpenAiPlan,
    bytes: &[u8],
    mime: &str,
    language: Option<&str>,
) -> Result<Transcription, SpeechError> {
    let client = reqwest::blocking::Client::builder()
        .timeout(OPENAI_TIMEOUT)
        .redirect(reqwest::redirect::Policy::none())
        .user_agent("Baton")
        .build()
        .map_err(|_| {
            SpeechError::new("internal", "Could not start the transcription request.")
                .with_hint("Try again.")
        })?;
    let boundary = format!("baton-speech-{}", uuid::Uuid::new_v4().simple());
    let filename = format!("audio.{}", audio_extension(mime));
    let body = multipart_body(&boundary, &plan.model, language, mime, &filename, bytes);
    let mut request = client
        .post(&plan.url)
        .header(
            "Content-Type",
            format!("multipart/form-data; boundary={boundary}"),
        )
        .body(body);
    request = if plan.azure {
        request.header("api-key", &plan.key)
    } else {
        request.header("Authorization", format!("Bearer {}", plan.key))
    };
    let response = match request.send() {
        Ok(response) => response,
        Err(error) if error.is_timeout() => {
            return Err(
                SpeechError::new("openai_timeout", "The transcription request timed out.")
                    .with_hint("Check that the server is reachable and try again."),
            )
        }
        Err(_) => {
            return Err(SpeechError::new(
                "openai_unreachable",
                "Could not reach the transcription endpoint.",
            )
            .with_hint("Check the URL and your network connection."))
        }
    };
    let status = response.status();
    let code = status.as_u16();
    if status.is_redirection() {
        return Err(SpeechError::new(
            "openai_redirect",
            "The transcription endpoint redirected the request.",
        )
        .with_hint("Use the final URL instead of a redirecting address."));
    }
    let mut body = Vec::new();
    if response
        .take((MAX_RESPONSE_BYTES + 1) as u64)
        .read_to_end(&mut body)
        .is_err()
    {
        return Err(SpeechError::new(
            "openai_invalid_response",
            "The transcription response could not be read.",
        )
        .with_hint("Try again."));
    }
    if body.len() > MAX_RESPONSE_BYTES {
        return Err(SpeechError::new(
            "openai_response_too_large",
            "The transcription response was larger than 2 MB.",
        )
        .with_hint("Use an endpoint that returns a plain transcript."));
    }
    let text_body = String::from_utf8_lossy(&body).to_string();
    if !status.is_success() {
        let message = match code {
            401 | 403 => "The transcription API key was rejected.",
            429 => "The transcription service is rate limited.",
            _ => "The transcription service refused the request.",
        };
        return Err(SpeechError::new("openai_status", message)
            .with_hint(format!("The endpoint answered with status {code}.")));
    }
    let parsed: Value = serde_json::from_str(&text_body).map_err(|_| {
        SpeechError::new(
            "openai_invalid_response",
            "The transcription service answered without text.",
        )
        .with_hint("Use an endpoint that returns a JSON text field.")
    })?;
    let text = parsed
        .get("text")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or_default()
        .to_string();
    if text.is_empty() {
        return Err(SpeechError::new("no_speech", "No speech was recognized."));
    }
    Ok(Transcription {
        text,
        backend: "openai".to_string(),
        model: Some(plan.model.clone()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;

    fn encode(bytes: &[u8]) -> String {
        base64::engine::general_purpose::STANDARD.encode(bytes)
    }

    fn write_config(home: &Path, value: Value) {
        std::fs::write(home.join("config.json"), value.to_string()).unwrap();
    }

    /// One hermetic speech test environment: the codex harness home points at
    /// the test's temp dir and ambient provider keys are cleared while it is
    /// held. Callers hold `crate::test_support::ENV_LOCK`.
    struct SpeechEnv {
        saved: Vec<(&'static str, Option<std::ffi::OsString>)>,
    }

    impl SpeechEnv {
        fn isolate(home: &Path) -> Self {
            const CLEARED: [&str; 9] = [
                "OPENAI_API_KEY",
                "OPENAI_BASE_URL",
                "AZURE_OPENAI_API_KEY",
                "AZURE_OPENAI_ENDPOINT",
                "AZURE_OPENAI_API_VERSION",
                "OPENAI_API_VERSION",
                "BATON_SPEECH_MODEL",
                "BATON_WHISPER_BIN",
                "BATON_WHISPER_MODEL",
            ];
            let mut saved: Vec<(&'static str, Option<std::ffi::OsString>)> = Vec::new();
            for name in CLEARED {
                saved.push((name, std::env::var_os(name)));
                std::env::remove_var(name);
            }
            saved.push(("CODEX_HOME", std::env::var_os("CODEX_HOME")));
            std::env::set_var("CODEX_HOME", home);
            // Ambient whisper-cli or ~/.cache/whisper must never shadow the
            // endpoint mock, so point discovery at missing files, not at PATH.
            std::env::set_var("BATON_WHISPER_BIN", home.join("no-whisper"));
            std::env::set_var("BATON_WHISPER_MODEL", home.join("no-whisper-model.bin"));
            Self { saved }
        }
    }

    impl Drop for SpeechEnv {
        fn drop(&mut self) {
            for (name, value) in self.saved.drain(..) {
                match value {
                    Some(value) => std::env::set_var(name, value),
                    None => std::env::remove_var(name),
                }
            }
        }
    }

    struct MockResponse {
        status: u16,
        body: Vec<u8>,
        headers: Vec<(String, String)>,
    }

    type MockHttp = (
        String,
        Arc<AtomicBool>,
        std::thread::JoinHandle<(String, Vec<u8>)>,
    );

    /// Accepts one HTTP request, captures its head and body, and answers with
    /// the fixed response.
    fn mock_http(response: MockResponse) -> MockHttp {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let redirected = Arc::new(AtomicBool::new(false));
        let redirected_flag = Arc::clone(&redirected);
        let handle = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(4)))
                .unwrap();
            let mut raw = Vec::new();
            let head_end = loop {
                let mut buffer = [0u8; 4096];
                match stream.read(&mut buffer) {
                    Ok(0) => break None,
                    Ok(count) => {
                        raw.extend_from_slice(&buffer[..count]);
                        if let Some(position) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                            break Some(position + 4);
                        }
                    }
                    Err(_) => break None,
                }
            };
            let mut head = String::new();
            let mut body = Vec::new();
            if let Some(head_end) = head_end {
                head = String::from_utf8_lossy(&raw[..head_end]).to_string();
                body = raw[head_end..].to_vec();
                let length = head
                    .lines()
                    .find_map(|line| {
                        let (name, value) = line.split_once(':')?;
                        (name.eq_ignore_ascii_case("content-length"))
                            .then(|| value.trim().parse::<usize>().ok())
                            .flatten()
                    })
                    .unwrap_or(0);
                while body.len() < length {
                    let mut buffer = [0u8; 8192];
                    match stream.read(&mut buffer) {
                        Ok(0) => break,
                        Ok(count) => body.extend_from_slice(&buffer[..count]),
                        Err(_) => break,
                    }
                }
            }
            let mut head_out = format!(
                "HTTP/1.1 {} Test\r\nContent-Length: {}\r\nConnection: close\r\n",
                response.status,
                response.body.len()
            );
            for (name, value) in &response.headers {
                head_out.push_str(&format!("{name}: {value}\r\n"));
            }
            head_out.push_str("\r\n");
            if stream.write_all(head_out.as_bytes()).is_err() {
                redirected_flag.store(true, Ordering::Relaxed);
                return (head, body);
            }
            let _ = stream.write_all(&response.body);
            let _ = stream.flush();
            drop(stream);
            std::thread::sleep(Duration::from_millis(100));
            listener.set_nonblocking(true).unwrap();
            while listener.accept().is_ok() {
                redirected_flag.store(true, Ordering::Relaxed);
            }
            (head, body)
        });
        (format!("http://{address}/v1"), redirected, handle)
    }

    fn openai_home(endpoint: &str, key: &str) -> tempfile::TempDir {
        let home = tempfile::tempdir().unwrap();
        write_config(
            home.path(),
            json!({
                "codex": {
                    "mode": "api",
                    "api_key": key,
                    "api_base_url": endpoint,
                }
            }),
        );
        home
    }

    #[test]
    fn decode_audio_accepts_the_five_types_and_strips_parameters() {
        let encoded = encode(b"abc");
        for mime in [
            "audio/wav",
            "audio/webm",
            "audio/ogg",
            "audio/mp4",
            "audio/mpeg",
            "audio/webm;codecs=opus",
            " Audio/WAV ",
        ] {
            let bytes = decode_audio_with_limit(&encoded, mime, MAX_AUDIO_BYTES).unwrap();
            assert_eq!(bytes, b"abc", "{mime}");
        }
        for mime in ["video/mp4", "audio/flac", "text/plain", ""] {
            let error = decode_audio_with_limit(&encoded, mime, MAX_AUDIO_BYTES).unwrap_err();
            assert_eq!(error.code, "unsupported_audio", "{mime}");
        }
    }

    #[test]
    fn decode_audio_rejects_bad_base64_empty_audio_and_oversized_audio() {
        let bad =
            decode_audio_with_limit("not base64!!", "audio/wav", MAX_AUDIO_BYTES).unwrap_err();
        assert_eq!(bad.code, "invalid_audio");
        let empty = decode_audio_with_limit("  ", "audio/wav", MAX_AUDIO_BYTES).unwrap_err();
        assert_eq!(empty.code, "no_audio");
        let over = encode(&[1u8, 2, 3, 4]);
        let too_large = decode_audio_with_limit(&over, "audio/wav", 3).unwrap_err();
        assert_eq!(too_large.code, "audio_too_large");
        assert!(too_large.message.contains("8 MB"));
    }

    #[test]
    fn openai_url_builds_direct_custom_azure_and_full_paths() {
        assert_eq!(
            openai_transcription_url(None, "gpt-4o-mini-transcribe", false).unwrap(),
            "https://api.openai.com/v1/audio/transcriptions"
        );
        assert_eq!(
            openai_transcription_url(Some("http://127.0.0.1:9/v1/"), "m", false).unwrap(),
            "http://127.0.0.1:9/v1/audio/transcriptions"
        );
        assert_eq!(
            openai_transcription_url(
                Some("http://127.0.0.1:9/v1/audio/transcriptions"),
                "m",
                false
            )
            .unwrap(),
            "http://127.0.0.1:9/v1/audio/transcriptions"
        );
        assert_eq!(
            openai_transcription_url(Some("https://res.openai.azure.com"), "deploy", true)
                .unwrap(),
            "https://res.openai.azure.com/openai/deployments/deploy/audio/transcriptions?api-version=2024-10-21"
        );
        assert_eq!(
            openai_transcription_url(
                Some("https://res.services.ai.azure.com/openai/v1"),
                "m",
                true
            )
            .unwrap(),
            "https://res.services.ai.azure.com/openai/v1/audio/transcriptions"
        );
        assert_eq!(
            openai_transcription_url(
                Some("https://res.services.ai.azure.com/openai/v1/"),
                "m",
                true
            )
            .unwrap(),
            "https://res.services.ai.azure.com/openai/v1/audio/transcriptions"
        );
        assert_eq!(
            openai_transcription_url(
                Some("https://res.services.ai.azure.com/openai/v1/audio/transcriptions"),
                "m",
                true
            )
            .unwrap(),
            "https://res.services.ai.azure.com/openai/v1/audio/transcriptions"
        );
        assert!(openai_transcription_url(Some("ftp://host/v1"), "m", false).is_err());
    }

    #[test]
    fn multipart_body_carries_model_file_language_and_mime() {
        let body = multipart_body(
            "boundary-x",
            "gpt-4o-mini-transcribe",
            Some("en"),
            "audio/wav",
            "audio.wav",
            b"RIFF",
        );
        let text = String::from_utf8_lossy(&body).to_string();
        assert!(text.contains("name=\"model\"\r\n\r\ngpt-4o-mini-transcribe\r\n"));
        assert!(text.contains("name=\"language\"\r\n\r\nen\r\n"));
        assert!(text.contains(
            "name=\"file\"; filename=\"audio.wav\"\r\nContent-Type: audio/wav\r\n\r\nRIFF\r\n"
        ));
        assert!(text.ends_with("--boundary-x--\r\n"));
    }

    #[test]
    fn openai_transcription_posts_multipart_and_reads_the_text() {
        let _env = crate::test_support::ENV_LOCK.lock().unwrap();
        let (endpoint, redirected, handle) = mock_http(MockResponse {
            status: 200,
            body: br#"{"text":"hello from the endpoint"}"#.to_vec(),
            headers: Vec::new(),
        });
        let home = openai_home(&endpoint, "sk-speech-secret");
        let _speech = SpeechEnv::isolate(home.path());
        let transcription = transcribe_bytes(home.path(), b"RIFFdata", "audio/wav", Some("en"))
            .expect("openai transcription");
        assert_eq!(transcription.text, "hello from the endpoint");
        assert_eq!(transcription.backend, "openai");
        assert_eq!(transcription.model.as_deref(), Some(DEFAULT_SPEECH_MODEL));
        let (head, body) = handle.join().unwrap();
        assert!(
            head.starts_with("POST /v1/audio/transcriptions HTTP/1.1"),
            "{head}"
        );
        let lower = head.to_ascii_lowercase();
        assert!(
            lower.contains("authorization: bearer sk-speech-secret"),
            "{head}"
        );
        assert!(
            lower.contains("content-type: multipart/form-data; boundary="),
            "{head}"
        );
        let body_text = String::from_utf8_lossy(&body);
        assert!(body_text.contains("name=\"model\"\r\n\r\ngpt-4o-mini-transcribe"));
        assert!(body_text.contains("name=\"language\"\r\n\r\nen"));
        assert!(body_text.contains("RIFFdata"));
        assert!(!redirected.load(Ordering::Relaxed));
    }

    #[test]
    fn openai_transcription_reports_status_redirect_and_empty_text() {
        let _env = crate::test_support::ENV_LOCK.lock().unwrap();
        let (endpoint, _, handle) = mock_http(MockResponse {
            status: 401,
            body: b"{\"error\":\"bad key\"}".to_vec(),
            headers: Vec::new(),
        });
        let home = openai_home(&endpoint, "sk-rejected-secret");
        let _speech = SpeechEnv::isolate(home.path());
        let error = transcribe_bytes(home.path(), b"RIFF", "audio/wav", None).unwrap_err();
        assert_eq!(error.code, "openai_status");
        assert_eq!(error.message, "The transcription API key was rejected.");
        assert!(!format!("{error:?}").contains("sk-rejected-secret"));
        let _ = handle.join();

        let (endpoint, _, handle) = mock_http(MockResponse {
            status: 302,
            body: Vec::new(),
            headers: vec![(
                "Location".to_string(),
                "http://127.0.0.1:1/other".to_string(),
            )],
        });
        let home = openai_home(&endpoint, "sk-redirect");
        let error = transcribe_bytes(home.path(), b"RIFF", "audio/wav", None).unwrap_err();
        assert_eq!(error.code, "openai_redirect");
        let _ = handle.join();

        let (endpoint, _, handle) = mock_http(MockResponse {
            status: 200,
            body: br#"{"text":"   "}"#.to_vec(),
            headers: Vec::new(),
        });
        let home = openai_home(&endpoint, "sk-empty");
        let error = transcribe_bytes(home.path(), b"RIFF", "audio/wav", None).unwrap_err();
        assert_eq!(error.code, "no_speech");
        assert_eq!(error.message, "No speech was recognized.");
        let _ = handle.join();
    }

    #[test]
    fn openai_transcription_caps_the_response_body() {
        let _env = crate::test_support::ENV_LOCK.lock().unwrap();
        let (endpoint, _, handle) = mock_http(MockResponse {
            status: 200,
            body: vec![b'x'; MAX_RESPONSE_BYTES + 64],
            headers: Vec::new(),
        });
        let home = openai_home(&endpoint, "sk-big");
        let _speech = SpeechEnv::isolate(home.path());
        let error = transcribe_bytes(home.path(), b"RIFF", "audio/wav", None).unwrap_err();
        assert_eq!(error.code, "openai_response_too_large");
        let _ = handle.join();
    }

    #[cfg(unix)]
    #[test]
    fn whisper_runs_with_the_model_flags_and_reads_the_text_file() {
        let root = tempfile::tempdir().unwrap();
        let model = root.path().join("ggml-base.en.bin");
        std::fs::write(&model, b"model").unwrap();
        let script = root.path().join("fake-whisper");
        crate::test_support::write_executable(
            &script,
            r#"#!/bin/sh
[ "$1" = "baton-readiness-probe" ] && exit 0
while [ $# -gt 0 ]; do
  case "$1" in
    -m) model="$2"; shift 2 ;;
    -f) input="$2"; shift 2 ;;
    -l) lang="$2"; shift 2 ;;
    -otxt|-nt) shift ;;
    *) shift ;;
  esac
done
printf 'local whisper words\n' > "$input.txt"
printf 'model=%s lang=%s\n' "$model" "${lang:-none}" >&2
"#,
        );
        let plan = WhisperPlan {
            program: script,
            model: model.clone(),
        };
        let dir = private_temp_dir("whisper-test").unwrap();
        let transcription = run_whisper_in(
            &plan,
            b"RIFFdata",
            "audio/wav",
            Some("en"),
            &dir,
            &SpeechCancel::new(),
        )
        .unwrap();
        assert_eq!(transcription.text, "local whisper words");
        assert_eq!(transcription.backend, "whisper");
        assert_eq!(transcription.model.as_deref(), Some("ggml-base.en.bin"));
        let args = whisper_args(&plan.model, &dir.join("audio.wav"), Some("en"));
        assert_eq!(
            args,
            vec![
                "-m".to_string(),
                model.display().to_string(),
                "-f".to_string(),
                dir.join("audio.wav").display().to_string(),
                "-nt".to_string(),
                "-otxt".to_string(),
                "-l".to_string(),
                "en".to_string(),
            ]
        );
        // The input audio was written privately and the temp dir is removed by
        // the caller.
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn whisper_plan_needs_both_the_binary_and_the_model() {
        let home = tempfile::tempdir().unwrap();
        let binary = tempfile::NamedTempFile::new().unwrap();
        let model = home.path().join("model.bin");
        std::fs::write(&model, b"m").unwrap();
        let env = |name: &str| match name {
            "BATON_WHISPER_BIN" => Some(binary.path().display().to_string()),
            "BATON_WHISPER_MODEL" => Some(model.display().to_string()),
            _ => None,
        };
        assert!(whisper_plan_from(&env, home.path()).is_some());
        let missing_model = |name: &str| match name {
            "BATON_WHISPER_BIN" => Some(binary.path().display().to_string()),
            "BATON_WHISPER_MODEL" => Some(home.path().join("missing.bin").display().to_string()),
            _ => None,
        };
        assert!(whisper_plan_from(&missing_model, home.path()).is_none());
        let missing_bin = |name: &str| match name {
            "BATON_WHISPER_BIN" => Some(home.path().join("missing-bin").display().to_string()),
            _ => None,
        };
        assert!(whisper_plan_from(&missing_bin, home.path()).is_none());
    }

    #[test]
    fn transcribe_bytes_reports_the_plain_no_backend_error() {
        let _env = crate::test_support::ENV_LOCK.lock().unwrap();
        let home = tempfile::tempdir().unwrap();
        write_config(home.path(), json!({}));
        let _speech = SpeechEnv::isolate(home.path());
        std::env::set_var("BATON_WHISPER_BIN", home.path().join("no-whisper"));
        std::env::set_var("BATON_WHISPER_MODEL", home.path().join("no-model"));
        let error = transcribe_bytes(home.path(), b"RIFF", "audio/wav", None).unwrap_err();
        assert_eq!(error.code, "no_speech_backend");
        assert_eq!(
            error.message,
            "Speech to text needs an OpenAI API key or a local Whisper install."
        );
        assert_eq!(
            error.hint.as_deref(),
            Some("Add an OpenAI API key in Settings, or install whisper.cpp.")
        );
    }

    #[test]
    fn openai_plan_uses_the_recipe_key_and_command_credentials() {
        let _env = crate::test_support::ENV_LOCK.lock().unwrap();
        let home = tempfile::tempdir().unwrap();
        write_config(
            home.path(),
            json!({
                "codex": {
                    "mode": "api",
                    "apiEnv": {
                        "OPENAI_API_KEY": "recipe-key",
                        "OPENAI_BASE_URL": "https://gateway.example/v1"
                    }
                }
            }),
        );
        let _speech = SpeechEnv::isolate(home.path());
        let plan = openai_plan(home.path()).expect("recipe credentials");
        assert_eq!(plan.key, "recipe-key");
        assert_eq!(plan.url, "https://gateway.example/v1/audio/transcriptions");

        #[cfg(unix)]
        {
            let command_home = tempfile::tempdir().unwrap();
            write_config(
                command_home.path(),
                json!({
                    "codex": {
                        "mode": "api",
                        "apiKeyEnv": format!("BATON_TEST_SPEECH_ABSENT_KEY_{}", std::process::id()),
                        "apiKeyCommand": ["sh", "-c", "printf command-speech-key"]
                    }
                }),
            );
            let plan = openai_plan(command_home.path()).expect("command credentials");
            assert_eq!(plan.key, "command-speech-key");
            assert_eq!(
                plan.url,
                format!("{DEFAULT_OPENAI_ENDPOINT}/audio/transcriptions")
            );
        }
    }

    #[test]
    fn openai_plan_honors_the_inherited_base_url() {
        let _env = crate::test_support::ENV_LOCK.lock().unwrap();
        let (endpoint, _, handle) = mock_http(MockResponse {
            status: 200,
            body: br#"{"text":"from the inherited gateway"}"#.to_vec(),
            headers: Vec::new(),
        });
        let home = tempfile::tempdir().unwrap();
        write_config(
            home.path(),
            json!({ "codex": { "mode": "api", "api_key": "sk-inherited" } }),
        );
        let _speech = SpeechEnv::isolate(home.path());
        std::env::set_var("OPENAI_BASE_URL", &endpoint);
        let plan = openai_plan(home.path()).expect("inherited endpoint");
        assert_eq!(plan.url, format!("{endpoint}/audio/transcriptions"));
        let transcription =
            transcribe_bytes(home.path(), b"RIFF", "audio/wav", None).expect("inherited");
        assert_eq!(transcription.text, "from the inherited gateway");
        let (head, _) = handle.join().unwrap();
        assert!(
            head.starts_with("POST /v1/audio/transcriptions HTTP/1.1"),
            "{head}"
        );
        assert!(head
            .to_ascii_lowercase()
            .contains("authorization: bearer sk-inherited"));
    }

    #[cfg(unix)]
    #[test]
    fn webm_goes_to_the_endpoint_when_whisper_cannot_decode_it() {
        let _env = crate::test_support::ENV_LOCK.lock().unwrap();
        let root = tempfile::tempdir().unwrap();
        let marker = root.path().join("whisper-ran");
        let whisper = root.path().join("fake-whisper");
        crate::test_support::write_executable(
            &whisper,
            &format!(
                "#!/bin/sh\n[ \"$1\" = \"baton-readiness-probe\" ] && exit 0\nprintf ran > \"{}\"\n",
                marker.display()
            ),
        );
        let model = root.path().join("ggml-test.bin");
        std::fs::write(&model, b"m").unwrap();
        let (endpoint, _, handle) = mock_http(MockResponse {
            status: 200,
            body: br#"{"text":"from the endpoint"}"#.to_vec(),
            headers: Vec::new(),
        });
        let home = openai_home(&endpoint, "sk-webm");
        let _speech = SpeechEnv::isolate(home.path());
        std::env::set_var("BATON_WHISPER_BIN", &whisper);
        std::env::set_var("BATON_WHISPER_MODEL", &model);
        let transcription =
            transcribe_bytes(home.path(), b"webm-bytes", "audio/webm", None).expect("endpoint");
        assert_eq!(transcription.backend, "openai");
        assert!(!marker.exists(), "whisper must not receive WebM audio");
        let _ = handle.join();
    }

    #[cfg(unix)]
    #[test]
    fn webm_with_only_whisper_installed_names_the_format() {
        let _env = crate::test_support::ENV_LOCK.lock().unwrap();
        let root = tempfile::tempdir().unwrap();
        let whisper = root.path().join("fake-whisper");
        crate::test_support::write_executable(&whisper, "#!/bin/sh\nexit 1\n");
        let model = root.path().join("ggml-test.bin");
        std::fs::write(&model, b"m").unwrap();
        let home = tempfile::tempdir().unwrap();
        write_config(home.path(), json!({}));
        let _speech = SpeechEnv::isolate(home.path());
        std::env::set_var("BATON_WHISPER_BIN", &whisper);
        std::env::set_var("BATON_WHISPER_MODEL", &model);
        let error = transcribe_bytes(home.path(), b"webm-bytes", "audio/webm", None).unwrap_err();
        assert_eq!(error.code, "unsupported_audio");
        assert!(error.message.contains("WebM"), "{}", error.message);
        let audio_error =
            transcribe_bytes(home.path(), b"mp4-bytes", "audio/mp4", None).unwrap_err();
        assert!(
            audio_error.message.contains("MP4"),
            "{}",
            audio_error.message
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_cancelled_whisper_run_stops_the_child_and_reports_cancelled() {
        let _env = crate::test_support::ENV_LOCK.lock().unwrap();
        let root = tempfile::tempdir().unwrap();
        let pid_file = root.path().join("whisper.pid");
        let whisper = root.path().join("fake-whisper");
        crate::test_support::write_executable(
            &whisper,
            &format!(
                "#!/bin/sh\n[ \"$1\" = \"baton-readiness-probe\" ] && exit 0\nprintf '%s' \"$$\" > \"{}\"\nsleep 30\n",
                pid_file.display()
            ),
        );
        let model = root.path().join("ggml-test.bin");
        std::fs::write(&model, b"m").unwrap();
        let home = tempfile::tempdir().unwrap();
        write_config(home.path(), json!({}));
        let _speech = SpeechEnv::isolate(home.path());
        std::env::set_var("BATON_WHISPER_BIN", &whisper);
        std::env::set_var("BATON_WHISPER_MODEL", &model);
        let cancel = SpeechCancel::new();
        let worker_cancel = cancel.clone();
        let worker_home = home.path().to_path_buf();
        let handle = std::thread::spawn(move || {
            transcribe_bytes_audited_cancellable(
                &worker_home,
                b"RIFF",
                "audio/wav",
                None,
                &worker_cancel,
            )
        });
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline && !pid_file.is_file() {
            std::thread::sleep(Duration::from_millis(20));
        }
        let pid: i32 = std::fs::read_to_string(&pid_file)
            .expect("whisper started")
            .trim()
            .parse()
            .unwrap();
        cancel.cancel();
        let (result, audit) = handle.join().unwrap();
        assert_eq!(result.unwrap_err().code, "cancelled");
        assert_eq!(audit.backend, "whisper");
        assert!(!audit.ok);
        assert_eq!(audit.result(), "error");
        let mut gone = false;
        for _ in 0..100 {
            if unsafe { libc::kill(pid, 0) } != 0 {
                gone = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(gone, "the cancelled whisper child still runs");
    }

    #[test]
    fn a_pre_cancelled_request_reports_cancelled_without_a_backend_call() {
        let _env = crate::test_support::ENV_LOCK.lock().unwrap();
        let home = openai_home("http://127.0.0.1:9/v1", "sk-cancelled");
        let _speech = SpeechEnv::isolate(home.path());
        let cancel = SpeechCancel::new();
        cancel.cancel();
        let (result, audit) =
            transcribe_bytes_audited_cancellable(home.path(), b"RIFF", "audio/wav", None, &cancel);
        assert_eq!(result.unwrap_err().code, "cancelled");
        assert_eq!(audit.backend, "none");
        assert!(!audit.ok);
    }

    #[test]
    fn transcribe_returns_an_audit_row_without_audio_or_text() {
        let _env = crate::test_support::ENV_LOCK.lock().unwrap();
        let (endpoint, _, handle) = mock_http(MockResponse {
            status: 200,
            body: br#"{"text":"private transcript words"}"#.to_vec(),
            headers: Vec::new(),
        });
        let home = openai_home(&endpoint, "sk-audit");
        let _speech = SpeechEnv::isolate(home.path());
        let audio = encode(b"RIFF-audit-bytes");
        let (result, audit) = transcribe(home.path(), &audio, "audio/wav", None);
        let transcription = result.expect("transcription");
        assert_eq!(transcription.text, "private transcript words");
        assert_eq!(audit.backend, "openai");
        assert_eq!(audit.bytes, b"RIFF-audit-bytes".len());
        assert!(audit.ok);
        let debug = format!("{audit:?}");
        assert!(!debug.contains("private transcript words"));
        assert!(!debug.contains(&audio));
        let _ = handle.join();
    }
}
