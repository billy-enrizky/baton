//! Detects the terminal background from an OSC 11 reply at startup.
//!
//! The light palette is chosen from the terminal's own background color, so a
//! light terminal needs no setting. The probe reads stdin itself, so it must
//! run while no event stream exists; a terminal that does not answer costs at
//! most the probe budget and falls back to the dark palette.

use super::capability::Background;
use std::io::Write;
use std::time::{Duration, Instant};

/// The OSC 11 background query, terminated with ST.
pub const QUERY: &[u8] = b"\x1b]11;?\x1b\\";

/// Unanswered terminals pay this much startup at most. A terminal that
/// supports the query answers in a few milliseconds, so a short budget keeps
/// the fallback cheap while still catching a local reply.
pub const BUDGET: Duration = Duration::from_millis(40);

const MAX_BYTES: usize = 1024;

/// `true` when the background is light enough that the dark palette would be
/// unreadable. The threshold is the WCAG relative luminance midpoint: near
/// white and the common light themes sit far above it, dark themes far below.
pub fn is_light((red, green, blue): (u8, u8, u8)) -> bool {
    fn channel(value: u8) -> f64 {
        let value = f64::from(value) / 255.0;
        if value <= 0.039_28 {
            value / 12.92
        } else {
            ((value + 0.055) / 1.055).powf(2.4)
        }
    }
    0.2126 * channel(red) + 0.7152 * channel(green) + 0.0722 * channel(blue) > 0.5
}

pub fn from_rgb(rgb: (u8, u8, u8)) -> Background {
    if is_light(rgb) {
        Background::Light
    } else {
        Background::Dark
    }
}

/// Finds a complete OSC 11 color reply in `buffer`. Both BEL and ST
/// terminators are accepted, and the payload may be `rgb:` or `rgba:`.
pub fn parse_reply(buffer: &[u8]) -> Option<(u8, u8, u8)> {
    let prefix = b"\x1b]11;";
    let start = buffer
        .windows(prefix.len())
        .position(|window| window == prefix)?;
    let rest = &buffer[start + prefix.len()..];
    let end = rest
        .iter()
        .enumerate()
        .find_map(|(index, byte)| match byte {
            0x07 => Some(index),
            0x1b if rest.get(index + 1) == Some(&b'\\') => Some(index),
            _ => None,
        })?;
    parse_rgb(std::str::from_utf8(&rest[..end]).ok()?)
}

fn parse_rgb(payload: &str) -> Option<(u8, u8, u8)> {
    let components = payload
        .strip_prefix("rgb:")
        .or_else(|| payload.strip_prefix("rgba:"))?;
    let mut parts = components.split('/');
    let red = component(parts.next()?)?;
    let green = component(parts.next()?)?;
    let blue = component(parts.next()?)?;
    Some((red, green, blue))
}

/// One to four hex digits of a 16-bit component, scaled to 8 bits.
fn component(text: &str) -> Option<u8> {
    if text.is_empty() || text.len() > 4 || !text.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    let value = u32::from_str_radix(text, 16).ok()?;
    let maximum = 16u32.pow(text.len() as u32) - 1;
    Some(((value * 255 + maximum / 2) / maximum) as u8)
}

/// Written before the alternate screen so the reply lands before any other
/// output. Call `finish` before the event stream starts reading stdin.
pub struct Probe {
    #[cfg(unix)]
    reader: Option<Reader>,
    #[cfg(unix)]
    started: Instant,
}

impl Probe {
    pub fn start() -> Self {
        let mut stdout = std::io::stdout();
        let _ = stdout.write_all(QUERY);
        let _ = stdout.flush();
        Self {
            #[cfg(unix)]
            reader: Reader::open(),
            #[cfg(unix)]
            started: Instant::now(),
        }
    }

    /// A probe that never queried, for monochrome output and non-Unix hosts.
    pub fn disabled() -> Self {
        Self {
            #[cfg(unix)]
            reader: None,
            #[cfg(unix)]
            started: Instant::now(),
        }
    }

    pub fn finish(self) -> Background {
        self.finish_with_budget(BUDGET)
    }

    fn finish_with_budget(self, budget: Duration) -> Background {
        #[cfg(unix)]
        {
            let deadline = self.started + budget;
            let Some(mut reader) = self.reader else {
                return Background::Dark;
            };
            read_reply(&mut reader, deadline)
                .map(from_rgb)
                .unwrap_or(Background::Dark)
        }
        #[cfg(not(unix))]
        {
            let _ = budget;
            Background::Dark
        }
    }
}

#[cfg(unix)]
fn read_reply(reader: &mut Reader, deadline: Instant) -> Option<(u8, u8, u8)> {
    let mut buffer = Vec::new();
    loop {
        if let Some(rgb) = parse_reply(&buffer) {
            return Some(rgb);
        }
        if buffer.len() >= MAX_BYTES || !reader.wait_ready(deadline) {
            return None;
        }
        if reader.read_some(&mut buffer).is_err() && buffer.is_empty() {
            return None;
        }
    }
}

#[cfg(unix)]
struct Reader {
    file: std::fs::File,
    original_flags: libc::c_int,
}

#[cfg(unix)]
impl Reader {
    /// Duplicates stdin so the probe can read without owning the shared
    /// handle. The duplicate shares its status flags with the original open
    /// file description, so the flags are restored on drop.
    fn open() -> Option<Self> {
        use std::os::fd::FromRawFd;
        let descriptor = unsafe { libc::dup(libc::STDIN_FILENO) };
        if descriptor < 0 {
            return None;
        }
        let flags = unsafe { libc::fcntl(descriptor, libc::F_GETFL) };
        if flags < 0 {
            unsafe { libc::close(descriptor) };
            return None;
        }
        if unsafe { libc::fcntl(descriptor, libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0 {
            unsafe { libc::close(descriptor) };
            return None;
        }
        Some(Self {
            file: unsafe { std::fs::File::from_raw_fd(descriptor) },
            original_flags: flags,
        })
    }

    /// Waits until the deadline for input. Polling with the exact remaining
    /// budget avoids both a long blocking read and deadline overshoot.
    fn wait_ready(&mut self, deadline: Instant) -> bool {
        use std::os::fd::AsRawFd;
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return false;
        }
        let millis = remaining.as_millis().clamp(1, i32::MAX as u128) as libc::c_int;
        let mut descriptor = libc::pollfd {
            fd: self.file.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        loop {
            let ready = unsafe { libc::poll(&mut descriptor, 1, millis) };
            if ready >= 0 {
                return ready > 0 && descriptor.revents & libc::POLLIN != 0;
            }
            let error = std::io::Error::last_os_error();
            if error.kind() != std::io::ErrorKind::Interrupted {
                return false;
            }
        }
    }

    fn read_some(&mut self, buffer: &mut Vec<u8>) -> std::io::Result<()> {
        use std::io::Read;
        let mut chunk = [0u8; 256];
        let read = self.file.read(&mut chunk)?;
        buffer.extend_from_slice(&chunk[..read]);
        Ok(())
    }
}

#[cfg(unix)]
impl Drop for Reader {
    fn drop(&mut self) {
        use std::os::fd::AsRawFd;
        unsafe {
            libc::fcntl(self.file.as_raw_fd(), libc::F_SETFL, self.original_flags);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_bel_and_st_replies() {
        assert_eq!(
            parse_reply(b"\x1b]11;rgb:ffff/ffff/ffff\x07"),
            Some((255, 255, 255))
        );
        assert_eq!(
            parse_reply(b"\x1b]11;rgb:0000/0000/0000\x1b\\"),
            Some((0, 0, 0))
        );
        assert_eq!(
            parse_reply(b"\x1b]11;rgba:00/80/ff/ff\x1b\\"),
            Some((0, 128, 255))
        );
    }

    #[test]
    fn scales_one_to_four_hex_digits() {
        assert_eq!(parse_reply(b"\x1b]11;rgb:f/e/d\x07"), Some((255, 238, 221)));
        assert_eq!(
            parse_reply(b"\x1b]11;rgb:7f/80/81\x07"),
            Some((127, 128, 129))
        );
        assert_eq!(
            parse_reply(b"\x1b]11;rgb:1b1b/1b1b/1b1b\x07"),
            Some((27, 27, 27))
        );
    }

    #[test]
    fn ignores_other_osc_replies_and_noise() {
        assert_eq!(parse_reply(b"\x1b]10;rgb:eeee/eeee/eeee\x07"), None);
        assert_eq!(
            parse_reply(b"\x1b[I\x1b]11;rgb:ffff/ffff/ffff\x07"),
            Some((255, 255, 255))
        );
        assert_eq!(parse_reply(b"\x1b]11;rgb:ffff/ffff"), None);
        assert_eq!(parse_reply(b"\x1b]11;rgb:ffff/ffff/ffff"), None);
        assert_eq!(parse_reply(b"\x1b]11;not-a-color\x07"), None);
    }

    #[test]
    fn the_luminance_threshold_separates_common_themes() {
        assert!(is_light((255, 255, 255)));
        assert!(is_light((253, 246, 227)));
        assert!(!is_light((0, 0, 0)));
        assert!(!is_light((0x00, 0x2b, 0x36)));
        assert!(!is_light((128, 128, 128)));
        assert_eq!(from_rgb((255, 255, 255)), Background::Light);
        assert_eq!(from_rgb((27, 27, 27)), Background::Dark);
    }

    #[test]
    fn a_disabled_probe_falls_back_to_dark_without_waiting() {
        let start = Instant::now();
        assert_eq!(Probe::disabled().finish(), Background::Dark);
        assert!(start.elapsed() < Duration::from_millis(20));
    }
}
