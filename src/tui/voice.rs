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

/// An owned recorder process. On Unix the process group it leads is saved at
/// spawn, because once the leader is reaped `getpgid(pid)` can no longer find
/// the group its descendants still hold open.
pub(crate) struct RecorderChild {
    child: Child,
    #[cfg(unix)]
    group: Option<i32>,
}

impl RecorderChild {
    /// Adopts a child this process did not start in its own group, such as a
    /// test's direct spawn; only the child itself is signalled.
    #[cfg(all(test, unix))]
    fn adopted(child: Child) -> Self {
        Self { child, group: None }
    }
}

/// Starts a recorder with its output path as the last argument. The child
/// leads its own process group on Unix so stopping it also reaches any shell
/// children `BATON_VOICE_RECORDER` started.
pub(crate) fn spawn_recorder(
    plan: &RecorderPlan,
    output: &std::path::Path,
) -> std::io::Result<RecorderChild> {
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
    let child = command.spawn()?;
    #[cfg(unix)]
    let group = Some(child.id() as i32);
    Ok(RecorderChild {
        child,
        #[cfg(unix)]
        group,
    })
}

/// Asks the recorder to finish, then stops the recorder this process owns and
/// every descendant that stayed in its process group, including when the
/// leader already exited on `q` or on the first signal.
pub(crate) fn stop_recorder(recorder: &mut RecorderChild) {
    let child = &mut recorder.child;
    if let Some(stdin) = child.stdin.as_mut() {
        let _ = stdin.write_all(b"q\n");
        let _ = stdin.flush();
    }
    let _ = child.stdin.take();
    if wait_for_exit(child, Duration::from_millis(2500)) {
        recorder.stop_remaining_group();
        return;
    }
    #[cfg(unix)]
    {
        if let Some(pgid) = recorder.group {
            unsafe {
                libc::kill(-pgid, libc::SIGINT);
            }
        } else {
            let pid = child.id() as i32;
            if pid > 0 {
                unsafe {
                    libc::kill(pid, libc::SIGINT);
                }
            }
        }
        if wait_for_exit(child, Duration::from_millis(1500)) {
            recorder.stop_remaining_group();
            return;
        }
        if let Some(pgid) = recorder.group {
            unsafe {
                libc::kill(-pgid, libc::SIGKILL);
            }
        }
    }
    let _ = child.kill();
    let _ = child.wait();
    recorder.stop_remaining_group();
}

impl RecorderChild {
    /// Signals whatever is left in the recorder's process group after the
    /// leader is gone: SIGTERM first so a shell child can exit cleanly, then
    /// SIGKILL when the group is still alive.
    fn stop_remaining_group(&self) {
        #[cfg(unix)]
        {
            let Some(pgid) = self.group else {
                return;
            };
            if pgid <= 0 {
                return;
            }
            unsafe {
                libc::kill(-pgid, libc::SIGTERM);
            }
            let deadline = Instant::now() + Duration::from_millis(500);
            while group_alive(pgid) && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(20));
            }
            if group_alive(pgid) {
                unsafe {
                    libc::kill(-pgid, libc::SIGKILL);
                }
            }
        }
    }
}

#[cfg(unix)]
fn group_alive(pgid: i32) -> bool {
    pgid > 0 && unsafe { libc::kill(-pgid, 0) } == 0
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
    pub child: Arc<Mutex<Option<RecorderChild>>>,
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
        let child = Command::new(&script)
            .arg(&output)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let mut recorder = RecorderChild::adopted(child);
        stop_recorder(&mut recorder);
        assert!(
            recorder.child.try_wait().unwrap().is_some(),
            "the recorder stopped after q"
        );
        assert_eq!(std::fs::read(&output).unwrap(), b"RIFF");
    }

    #[cfg(unix)]
    #[test]
    fn stop_recorder_stops_a_descendant_after_the_wrapper_exits() {
        let root = tempfile::tempdir().unwrap();
        let output = root.path().join("out.wav");
        let started = root.path().join("descendant-started");
        let marker = root.path().join("descendant-stopped");
        let script = root.path().join("fake-recorder-wrapper");
        crate::test_support::write_executable(
            &script,
            &format!(
                r#"#!/bin/sh
printf 'RIFF' > "$1"
(
  trap 'printf stopped > "{marker}"; exit 0' TERM
  printf started > "{started}"
  while :; do sleep 1; done
) </dev/null >/dev/null 2>&1 &
while IFS= read -r line; do
  [ "$line" = "q" ] && exit 0
done
exit 0
"#,
                marker = marker.display(),
                started = started.display()
            ),
        );
        let plan = RecorderPlan {
            program: script,
            args: Vec::new(),
        };
        let mut recorder = spawn_recorder(&plan, &output).unwrap();
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline && !started.is_file() {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(started.is_file(), "the wrapper started its descendant");
        stop_recorder(&mut recorder);
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline && !marker.is_file() {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(
            marker.is_file(),
            "the recorder descendant was not stopped when the wrapper exited"
        );
    }
}
