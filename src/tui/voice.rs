//! `/voice` dictation: recorder selection, the owned recorder child, and the
//! one-shot transcription request.

use std::io::Write;
use std::path::PathBuf;
use std::process::Child;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::speech::{SpeechError, Transcription};

pub(crate) const NO_RECORDER_HINT: &str =
    "install ffmpeg or set BATON_VOICE_RECORDER, or run /voice <path.wav>";

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RecorderPlan {
    pub program: PathBuf,
    pub args: Vec<String>,
}

/// The recorder command without the output path. `BATON_VOICE_RECORDER` wins;
/// otherwise ffmpeg per platform, then sox/rec, then arecord on Linux.
pub(crate) fn recorder_plan(
    env: &dyn Fn(&str) -> Option<String>,
    find: &dyn Fn(&str) -> Option<PathBuf>,
    target_os: &str,
) -> Option<RecorderPlan> {
    if let Some(overridden) = env("BATON_VOICE_RECORDER")
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
    {
        let mut parts = overridden.split_whitespace();
        let program = PathBuf::from(parts.next()?);
        return Some(RecorderPlan {
            program,
            args: parts.map(str::to_string).collect(),
        });
    }
    let device = env("BATON_VOICE_DEVICE")
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty());
    let ffmpeg = find("ffmpeg");
    match target_os {
        "macos" => {
            if let Some(ffmpeg) = ffmpeg {
                return Some(RecorderPlan {
                    program: ffmpeg,
                    args: vec![
                        "-y".into(),
                        "-loglevel".into(),
                        "error".into(),
                        "-f".into(),
                        "avfoundation".into(),
                        "-i".into(),
                        device.unwrap_or_else(|| ":0".into()),
                        "-ar".into(),
                        "16000".into(),
                        "-ac".into(),
                        "1".into(),
                    ],
                });
            }
        }
        "linux" => {
            if let Some(ffmpeg) = ffmpeg {
                return Some(RecorderPlan {
                    program: ffmpeg,
                    args: vec![
                        "-y".into(),
                        "-loglevel".into(),
                        "error".into(),
                        "-f".into(),
                        "pulse".into(),
                        "-i".into(),
                        device.unwrap_or_else(|| "default".into()),
                        "-ar".into(),
                        "16000".into(),
                        "-ac".into(),
                        "1".into(),
                    ],
                });
            }
            if let Some(arecord) = find("arecord") {
                return Some(RecorderPlan {
                    program: arecord,
                    args: vec![
                        "-q".into(),
                        "-f".into(),
                        "S16_LE".into(),
                        "-r".into(),
                        "16000".into(),
                        "-c".into(),
                        "1".into(),
                    ],
                });
            }
        }
        "windows" => {
            if let (Some(ffmpeg), Some(device)) = (ffmpeg, device) {
                return Some(RecorderPlan {
                    program: ffmpeg,
                    args: vec![
                        "-y".into(),
                        "-loglevel".into(),
                        "error".into(),
                        "-f".into(),
                        "dshow".into(),
                        "-i".into(),
                        format!("audio={device}"),
                        "-ar".into(),
                        "16000".into(),
                        "-ac".into(),
                        "1".into(),
                    ],
                });
            }
        }
        _ => {}
    }
    if let Some(rec) = find("rec") {
        return Some(RecorderPlan {
            program: rec,
            args: vec![
                "-q".into(),
                "-r".into(),
                "16000".into(),
                "-c".into(),
                "1".into(),
            ],
        });
    }
    find("sox").map(|sox| RecorderPlan {
        program: sox,
        args: vec![
            "-q".into(),
            "-d".into(),
            "-r".into(),
            "16000".into(),
            "-c".into(),
            "1".into(),
        ],
    })
}

pub(crate) fn current_recorder_plan() -> Option<RecorderPlan> {
    recorder_plan(
        &|name| std::env::var(name).ok(),
        &crate::doctor::find_executable,
        std::env::consts::OS,
    )
}

/// Starts a recorder with its output path as the last argument. The child
/// leads its own process group on Unix so stopping it also reaches any shell
/// children `BATON_VOICE_RECORDER` started.
pub(crate) fn spawn_recorder(
    plan: &RecorderPlan,
    output: &std::path::Path,
) -> std::io::Result<Child> {
    let mut command = std::process::Command::new(&plan.program);
    command
        .args(&plan.args)
        .arg(output)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    command.spawn()
}

/// Asks the recorder to finish, then stops only the child this process owns.
pub(crate) fn stop_recorder(child: &mut Child) {
    if let Some(stdin) = child.stdin.as_mut() {
        let _ = stdin.write_all(b"q\n");
        let _ = stdin.flush();
    }
    let _ = child.stdin.take();
    if wait_for_exit(child, Duration::from_millis(2500)) {
        return;
    }
    #[cfg(unix)]
    {
        let pid = child.id() as i32;
        if pid > 0 {
            if leads_process_group(pid) {
                unsafe {
                    libc::kill(-pid, libc::SIGINT);
                }
            } else {
                unsafe {
                    libc::kill(pid, libc::SIGINT);
                }
            }
        }
        if wait_for_exit(child, Duration::from_millis(1500)) {
            return;
        }
        if pid > 0 && leads_process_group(pid) {
            unsafe {
                libc::kill(-pid, libc::SIGKILL);
            }
        }
    }
    let _ = child.kill();
    let _ = child.wait();
}

#[cfg(unix)]
fn leads_process_group(pid: i32) -> bool {
    unsafe { libc::getpgid(pid) == pid }
}

fn wait_for_exit(child: &mut Child, wait: Duration) -> bool {
    let deadline = Instant::now() + wait;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => return true,
            Ok(None) if Instant::now() >= deadline => return false,
            Ok(None) => std::thread::sleep(Duration::from_millis(20)),
            Err(_) => return false,
        }
    }
}

/// The audio MIME type a `/voice <path>` argument names by its extension.
pub(crate) fn mime_for_path(path: &std::path::Path) -> Option<&'static str> {
    let extension = path
        .extension()
        .and_then(|value| value.to_str())?
        .to_ascii_lowercase();
    match extension.as_str() {
        "wav" => Some("audio/wav"),
        "webm" => Some("audio/webm"),
        "ogg" | "oga" => Some("audio/ogg"),
        "mp4" | "m4a" => Some("audio/mp4"),
        "mp3" => Some("audio/mpeg"),
        _ => None,
    }
}

pub(crate) struct VoiceRecording {
    pub request: u64,
    pub thread_id: String,
    pub cursor: usize,
    pub path: PathBuf,
    pub child: Arc<Mutex<Option<Child>>>,
    pub started: Instant,
}

pub(crate) enum VoicePhase {
    Recording(VoiceRecording),
    Transcribing { request: u64, thread_id: String },
}

impl VoicePhase {
    pub(crate) fn request(&self) -> u64 {
        match self {
            VoicePhase::Recording(recording) => recording.request,
            VoicePhase::Transcribing { request, .. } => *request,
        }
    }

    pub(crate) fn thread_id(&self) -> &str {
        match self {
            VoicePhase::Recording(recording) => &recording.thread_id,
            VoicePhase::Transcribing { thread_id, .. } => thread_id,
        }
    }

    pub(crate) fn is_recording(&self) -> bool {
        matches!(self, VoicePhase::Recording(_))
    }
}

pub(crate) enum VoiceEvent {
    AutoStop {
        request: u64,
    },
    Done {
        request: u64,
        thread_id: String,
        cursor: usize,
        result: Result<Transcription, SpeechError>,
        audio_bytes: usize,
        duration_ms: u64,
        backend: String,
        ok: bool,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plan(env: &[(&str, &str)], found: &[(&str, &str)], os: &str) -> Option<RecorderPlan> {
        let env_map: std::collections::HashMap<String, String> = env
            .iter()
            .map(|(name, value)| (name.to_string(), value.to_string()))
            .collect();
        let found_map: std::collections::HashMap<String, PathBuf> = found
            .iter()
            .map(|(name, path)| (name.to_string(), PathBuf::from(path)))
            .collect();
        recorder_plan(
            &|name| env_map.get(name).cloned(),
            &|name| found_map.get(name).cloned(),
            os,
        )
    }

    #[test]
    fn the_override_wins_over_every_platform_recorder() {
        let selected = plan(
            &[("BATON_VOICE_RECORDER", "/opt/fake-rec --flag")],
            &[("ffmpeg", "/usr/bin/ffmpeg")],
            "macos",
        )
        .unwrap();
        assert_eq!(selected.program, PathBuf::from("/opt/fake-rec"));
        assert_eq!(selected.args, vec!["--flag".to_string()]);
    }

    #[test]
    fn each_platform_selects_its_recorder_and_device() {
        let mac = plan(&[], &[("ffmpeg", "/usr/bin/ffmpeg")], "macos").unwrap();
        assert_eq!(mac.program, PathBuf::from("/usr/bin/ffmpeg"));
        assert!(mac.args.contains(&"avfoundation".to_string()));
        assert!(mac.args.contains(&":0".to_string()));

        let mac_device = plan(
            &[("BATON_VOICE_DEVICE", ":2")],
            &[("ffmpeg", "/usr/bin/ffmpeg")],
            "macos",
        )
        .unwrap();
        assert!(mac_device.args.contains(&":2".to_string()));

        let linux = plan(&[], &[("ffmpeg", "/usr/bin/ffmpeg")], "linux").unwrap();
        assert!(linux.args.contains(&"pulse".to_string()));
        assert!(linux.args.contains(&"default".to_string()));

        let arecord = plan(&[], &[("arecord", "/usr/bin/arecord")], "linux").unwrap();
        assert_eq!(arecord.program, PathBuf::from("/usr/bin/arecord"));
        assert!(arecord.args.contains(&"S16_LE".to_string()));

        let windows_without_device = plan(&[], &[("ffmpeg", "C:/ffmpeg.exe")], "windows");
        assert!(windows_without_device.is_none());
        let windows = plan(
            &[("BATON_VOICE_DEVICE", "Microphone")],
            &[("ffmpeg", "C:/ffmpeg.exe")],
            "windows",
        )
        .unwrap();
        assert!(windows.args.contains(&"dshow".to_string()));
        assert!(windows.args.contains(&"audio=Microphone".to_string()));
    }

    #[test]
    fn sox_and_rec_are_the_last_fallbacks() {
        let rec = plan(&[], &[("rec", "/usr/bin/rec")], "linux").unwrap();
        assert_eq!(rec.program, PathBuf::from("/usr/bin/rec"));
        assert!(rec.args.contains(&"16000".to_string()));
        let sox = plan(&[], &[("sox", "/usr/bin/sox")], "macos").unwrap();
        assert_eq!(sox.program, PathBuf::from("/usr/bin/sox"));
        assert!(sox.args.contains(&"-d".to_string()));
        assert!(plan(&[], &[], "linux").is_none());
    }

    #[test]
    fn mime_for_path_maps_the_audio_extensions() {
        assert_eq!(
            mime_for_path(std::path::Path::new("a.wav")),
            Some("audio/wav")
        );
        assert_eq!(
            mime_for_path(std::path::Path::new("a.WEBM")),
            Some("audio/webm")
        );
        assert_eq!(
            mime_for_path(std::path::Path::new("a.ogg")),
            Some("audio/ogg")
        );
        assert_eq!(
            mime_for_path(std::path::Path::new("a.m4a")),
            Some("audio/mp4")
        );
        assert_eq!(
            mime_for_path(std::path::Path::new("a.mp3")),
            Some("audio/mpeg")
        );
        assert_eq!(mime_for_path(std::path::Path::new("a.txt")), None);
        assert_eq!(mime_for_path(std::path::Path::new("audio")), None);
    }

    #[cfg(unix)]
    #[test]
    fn stop_recorder_asks_over_stdin_then_falls_back_to_a_signal() {
        use std::process::{Command, Stdio};
        let root = tempfile::tempdir().unwrap();
        let output = root.path().join("out.wav");
        let script = root.path().join("fake-recorder");
        crate::test_support::write_executable(
            &script,
            r#"#!/bin/sh
printf 'RIFF' > "$1"
while IFS= read -r line; do
  [ "$line" = "q" ] && exit 0
done
exit 0
"#,
        );
        let mut child = Command::new(&script)
            .arg(&output)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        stop_recorder(&mut child);
        let status = child.try_wait().unwrap();
        assert!(status.is_some(), "the recorder stopped after q");
        assert_eq!(std::fs::read(&output).unwrap(), b"RIFF");
    }
}
