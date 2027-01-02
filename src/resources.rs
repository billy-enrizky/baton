//! One-shot host resource sample for doctor and the status line.
//!
//! The upstream surface samples continuously, keeps hysteresis, and ranks the
//! heaviest agents. A terminal check reads once on demand, so it reports raw
//! values and levels without holding previous state.

use std::path::Path;

const MIB: u64 = 1024 * 1024;
const GIB: u64 = 1024 * MIB;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Level {
    #[default]
    None,
    /// The kind could not be measured: not calm, and not a warning either.
    Unknown,
    Elevated,
    Severe,
}

impl Level {
    pub fn as_str(self) -> &'static str {
        match self {
            Level::None => "none",
            Level::Unknown => "unknown",
            Level::Elevated => "elevated",
            Level::Severe => "severe",
        }
    }
}

/// A level worth a warning marker, an instant, or a badge part. Unknown is
/// none of those; it only keeps a calm reading from standing in for it.
fn is_raised(level: Level) -> bool {
    matches!(level, Level::Elevated | Level::Severe)
}

/// An unreadable sample keeps a raised level (the last reading still stands)
/// and otherwise reports unknown rather than calm.
fn unread_level(previous: Level) -> Level {
    if is_raised(previous) {
        previous
    } else {
        Level::Unknown
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct HostResources {
    pub cpu_count: Option<usize>,
    pub load1: Option<f64>,
    pub memory_total_bytes: Option<u64>,
    pub memory_available_bytes: Option<u64>,
    pub disk_total_bytes: Option<u64>,
    pub disk_free_bytes: Option<u64>,
}

impl HostResources {
    pub fn sample(home: &Path) -> Self {
        let (memory_total_bytes, memory_available_bytes) = read_memory();
        let (disk_total_bytes, disk_free_bytes) = read_disk(home);
        Self {
            cpu_count: std::thread::available_parallelism()
                .ok()
                .map(|count| count.get()),
            load1: read_load1(),
            memory_total_bytes,
            memory_available_bytes,
            disk_total_bytes,
            disk_free_bytes,
        }
    }

    pub fn memory_share(&self) -> Option<f64> {
        share(self.memory_available_bytes, self.memory_total_bytes)
    }

    pub fn load_per_cpu(&self) -> Option<f64> {
        let load = self.load1?;
        let count = self.cpu_count?;
        (count > 0).then(|| load / count as f64)
    }

    pub fn memory_level(&self) -> Level {
        grade_memory(self.memory_available_bytes, self.memory_total_bytes)
    }

    pub fn disk_level(&self) -> Level {
        grade_disk(self.disk_free_bytes, self.disk_total_bytes)
    }

    pub fn cpu_level(&self) -> Level {
        grade_cpu(self.load_per_cpu())
    }

    /// The worst of the graded kinds, for a future status badge. An unread
    /// kind outranks calm, so an unmeasured host never reads as calm.
    pub fn worst_level(&self) -> Level {
        let levels = [self.memory_level(), self.disk_level(), self.cpu_level()];
        if levels.contains(&Level::Severe) {
            Level::Severe
        } else if levels.contains(&Level::Elevated) {
            Level::Elevated
        } else if levels.contains(&Level::Unknown) {
            Level::Unknown
        } else {
            Level::None
        }
    }
}

fn share(part: Option<u64>, total: Option<u64>) -> Option<f64> {
    let (part, total) = (part?, total?);
    (total > 0).then(|| part as f64 / total as f64)
}

/// A one-shot availability level, not the upstream stall level: severe below
/// five percent free and elevated below twelve. An unreadable sample, or a
/// zero total, grades unknown instead of calm.
pub fn grade_memory(available: Option<u64>, total: Option<u64>) -> Level {
    match share(available, total) {
        Some(share) if share < 0.05 => Level::Severe,
        Some(share) if share < 0.12 => Level::Elevated,
        Some(_) => Level::None,
        None => Level::Unknown,
    }
}

/// The upstream disk limits: severe below 5 GiB or five percent, whichever is
/// smaller, and elevated below 20 GiB or fifteen percent.
pub fn grade_disk(free: Option<u64>, total: Option<u64>) -> Level {
    let (Some(free), Some(total)) = (free, total) else {
        return Level::Unknown;
    };
    if total == 0 {
        return Level::Unknown;
    }
    let limit = |short: u64, share_percent: u128| {
        let shared = (total as u128 * share_percent / 100).min(u64::MAX as u128) as u64;
        short.min(shared)
    };
    if free < limit(5 * GIB, 5) {
        Level::Severe
    } else if free < limit(20 * GIB, 15) {
        Level::Elevated
    } else {
        Level::None
    }
}

/// A ten percent dead band, so a value hovering at a threshold does not make
/// the status badge flicker between samples.
const DEAD_BAND: f64 = 1.1;

/// Keeps the previous memory level until the available share clears its
/// threshold by the dead band. An upgrade always applies immediately.
pub fn grade_memory_with_previous(
    previous: Level,
    available: Option<u64>,
    total: Option<u64>,
) -> Level {
    let Some(share) = share(available, total) else {
        return unread_level(previous);
    };
    match previous {
        Level::Severe if share < 0.05 * DEAD_BAND => Level::Severe,
        Level::Severe | Level::Elevated if share < 0.12 * DEAD_BAND => Level::Elevated,
        _ => grade_memory(available, total),
    }
}

/// The disk equivalent of `grade_memory_with_previous`, with the same dead
/// band applied to both the byte and the share limit.
pub fn grade_disk_with_previous(previous: Level, free: Option<u64>, total: Option<u64>) -> Level {
    let (Some(free), Some(total)) = (free, total) else {
        return unread_level(previous);
    };
    if total == 0 {
        return unread_level(previous);
    }
    let limit = |short: u64, share_percent: u128| {
        let shared = (total as u128 * share_percent / 100).min(u64::MAX as u128) as u64;
        short.min(shared)
    };
    let banded = |short: u64, share_percent: u128| {
        ((limit(short, share_percent) as f64) * DEAD_BAND).min(u64::MAX as f64) as u64
    };
    match previous {
        Level::Severe if free < banded(5 * GIB, 5) => Level::Severe,
        Level::Severe | Level::Elevated if free < banded(20 * GIB, 15) => Level::Elevated,
        _ => grade_disk(Some(free), Some(total)),
    }
}

/// Grades CPU pressure from one-minute load per CPU. One runnable thread per
/// CPU is elevated; two is severe.
pub fn grade_cpu(load_per_cpu: Option<f64>) -> Level {
    let Some(load) = load_per_cpu else {
        return Level::Unknown;
    };
    if load >= 2.0 {
        Level::Severe
    } else if load >= 1.0 {
        Level::Elevated
    } else {
        Level::None
    }
}

/// The CPU dead band mirrors memory: a level holds until load per CPU drops
/// below its threshold minus ten percent.
pub fn grade_cpu_with_previous(previous: Level, load_per_cpu: Option<f64>) -> Level {
    let Some(load) = load_per_cpu else {
        return unread_level(previous);
    };
    match previous {
        Level::Severe if load >= 1.8 => Level::Severe,
        Level::Severe | Level::Elevated if load >= 0.9 => Level::Elevated,
        _ => grade_cpu(Some(load)),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Badge {
    pub text: String,
    pub level: Level,
}

fn level_marker(level: Level) -> &'static str {
    match level {
        Level::None | Level::Unknown => "",
        Level::Elevated => "!",
        Level::Severe => "!!",
    }
}

fn format_bytes_compact(bytes: u64) -> String {
    if bytes >= GIB {
        format!("{:.1}G", bytes as f64 / GIB as f64)
    } else if bytes >= MIB {
        format!("{:.0}M", bytes as f64 / MIB as f64)
    } else {
        format!("{bytes}B")
    }
}

/// A compact status-bar badge for the kinds under pressure. `None` while both
/// are calm, so a healthy host leaves the status bar unchanged.
pub fn badge(resources: &HostResources) -> Option<Badge> {
    badge_with_levels(
        resources,
        resources.memory_level(),
        resources.disk_level(),
        resources.cpu_level(),
    )
}

/// Builds the badge from levels the caller already decided, so the TUI can
/// keep a level across samples instead of re-grading every time.
pub fn badge_with_levels(
    resources: &HostResources,
    memory: Level,
    disk: Level,
    cpu: Level,
) -> Option<Badge> {
    let mut parts = Vec::new();
    if is_raised(memory) {
        parts.push(match resources.memory_share() {
            Some(share) => format!("{} mem {:.0}%", level_marker(memory), share * 100.0),
            None => format!("{} mem unavailable", level_marker(memory)),
        });
    }
    if is_raised(disk) {
        parts.push(match resources.disk_free_bytes {
            Some(free) => format!("{} disk {}", level_marker(disk), format_bytes_compact(free)),
            None => format!("{} disk unavailable", level_marker(disk)),
        });
    }
    if is_raised(cpu) {
        parts.push(match resources.load_per_cpu() {
            Some(load) => format!("{} cpu {load:.1}x", level_marker(cpu)),
            None => format!("{} cpu unavailable", level_marker(cpu)),
        });
    }
    if parts.is_empty() {
        return None;
    }
    let level = match (memory, disk, cpu) {
        (Level::Severe, _, _) | (_, Level::Severe, _) | (_, _, Level::Severe) => Level::Severe,
        (Level::Elevated, _, _) | (_, Level::Elevated, _) | (_, _, Level::Elevated) => {
            Level::Elevated
        }
        _ => Level::None,
    };
    Some(Badge {
        text: parts.join(" | "),
        level,
    })
}

pub fn format_bytes(bytes: u64) -> String {
    if bytes >= GIB {
        format!("{:.1} GiB", bytes as f64 / GIB as f64)
    } else if bytes >= MIB {
        format!("{:.0} MiB", bytes as f64 / MIB as f64)
    } else {
        format!("{bytes} B")
    }
}

/// One line with no leading label, for the shared doctor and status surface.
/// Levels and the instant each non-calm level began. The file under the baton
/// home keeps the instant across restarts, so a warning can say how long a
/// condition has held instead of only that it holds.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PressureState {
    pub memory: Level,
    pub memory_since: Option<String>,
    pub disk: Level,
    pub disk_since: Option<String>,
    pub cpu: Level,
    pub cpu_since: Option<String>,
}

const PRESSURE_STATE_MAX_BYTES: u64 = 4096;

pub fn pressure_state_path(home: &Path) -> std::path::PathBuf {
    home.join("resources-state.json")
}

fn level_from_str(value: Option<&str>) -> Level {
    match value {
        Some("severe") => Level::Severe,
        Some("elevated") => Level::Elevated,
        Some("unknown") => Level::Unknown,
        _ => Level::None,
    }
}

/// Reads the persisted state. A missing, symlinked, oversized, or malformed
/// file starts calm instead of failing the caller.
pub fn load_pressure_state(home: &Path) -> PressureState {
    let path = pressure_state_path(home);
    let Ok(metadata) = std::fs::symlink_metadata(&path) else {
        return PressureState::default();
    };
    if metadata.file_type().is_symlink() || !metadata.is_file() {
        return PressureState::default();
    }
    if metadata.len() > PRESSURE_STATE_MAX_BYTES {
        return PressureState::default();
    }
    let Ok(text) = std::fs::read_to_string(&path) else {
        return PressureState::default();
    };
    let Ok(value) = serde_json::from_str::<serde_json::Value>(&text) else {
        return PressureState::default();
    };
    PressureState {
        memory: level_from_str(value.get("memory").and_then(|level| level.as_str())),
        memory_since: value
            .get("memory_since")
            .and_then(|since| since.as_str())
            .map(str::to_string),
        disk: level_from_str(value.get("disk").and_then(|level| level.as_str())),
        disk_since: value
            .get("disk_since")
            .and_then(|since| since.as_str())
            .map(str::to_string),
        cpu: level_from_str(value.get("cpu").and_then(|level| level.as_str())),
        cpu_since: value
            .get("cpu_since")
            .and_then(|since| since.as_str())
            .map(str::to_string),
    }
}

/// Writes the state with mode 0600 through a temporary file and a rename, so a
/// reader never sees a half-written file.
pub fn save_pressure_state(home: &Path, state: &PressureState) -> std::io::Result<()> {
    let path = pressure_state_path(home);
    let text = serde_json::json!({
        "memory": state.memory.as_str(),
        "memory_since": state.memory_since,
        "disk": state.disk.as_str(),
        "disk_since": state.disk_since,
        "cpu": state.cpu.as_str(),
        "cpu_since": state.cpu_since,
    });
    let temporary = path.with_extension("json.tmp");
    {
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&temporary)?;
        std::io::Write::write_all(&mut file, text.to_string().as_bytes())?;
    }
    std::fs::rename(&temporary, &path)
}

fn next_since(level: Level, previous: Level, since: Option<String>, now: &str) -> Option<String> {
    if !is_raised(level) {
        return None;
    }
    if level == previous && since.is_some() {
        return since;
    }
    Some(now.to_string())
}

/// Updates the persisted state from levels the caller already decided. The
/// instant is kept while a level holds and replaced when it changes.
pub fn observe_levels(
    home: &Path,
    memory: Level,
    disk: Level,
    cpu: Level,
    now: &str,
) -> PressureState {
    let previous = load_pressure_state(home);
    let state = PressureState {
        memory,
        memory_since: next_since(memory, previous.memory, previous.memory_since.clone(), now),
        disk,
        disk_since: next_since(disk, previous.disk, previous.disk_since.clone(), now),
        cpu,
        cpu_since: next_since(cpu, previous.cpu, previous.cpu_since.clone(), now),
    };
    if state != previous {
        let _ = save_pressure_state(home, &state);
    }
    state
}

/// Samples the levels with the saved level as the hysteresis starting point,
/// then updates the persisted state.
pub fn observe_pressure(home: &Path, resources: &HostResources, now: &str) -> PressureState {
    let previous = load_pressure_state(home);
    let memory = grade_memory_with_previous(
        previous.memory,
        resources.memory_available_bytes,
        resources.memory_total_bytes,
    );
    let disk = grade_disk_with_previous(
        previous.disk,
        resources.disk_free_bytes,
        resources.disk_total_bytes,
    );
    let cpu = grade_cpu_with_previous(previous.cpu, resources.load_per_cpu());
    observe_levels(home, memory, disk, cpu, now)
}

fn elapsed_label(since: &str, now_ms: i64) -> Option<String> {
    let since = chrono::DateTime::parse_from_rfc3339(since).ok()?;
    let seconds = ((now_ms - since.timestamp_millis()) / 1000).max(0);
    Some(match seconds {
        0..=59 => "under a minute".to_string(),
        60..=3599 => format!("{}m", seconds / 60),
        3600..=86399 => format!("{}h", seconds / 3600),
        _ => format!("{}d", seconds / 86400),
    })
}

/// The severe-since sentence for the badge or a status line, empty while
/// nothing is severe.
pub fn severe_since_text(state: &PressureState, now_ms: i64) -> String {
    let mut parts = Vec::new();
    if state.memory == Level::Severe {
        if let Some(since) = state
            .memory_since
            .as_deref()
            .and_then(|since| elapsed_label(since, now_ms))
        {
            parts.push(format!("memory severe for {since}"));
        }
    }
    if state.disk == Level::Severe {
        if let Some(since) = state
            .disk_since
            .as_deref()
            .and_then(|since| elapsed_label(since, now_ms))
        {
            parts.push(format!("disk severe for {since}"));
        }
    }
    if is_raised(state.cpu) {
        if let Some(since) = state
            .cpu_since
            .as_deref()
            .and_then(|since| elapsed_label(since, now_ms))
        {
            parts.push(format!("cpu {} for {since}", state.cpu.as_str()));
        }
    }
    parts.join(" | ")
}

pub fn describe_with_pressure(
    resources: &HostResources,
    state: &PressureState,
    now_ms: i64,
) -> String {
    let mut text = describe(resources);
    let since = severe_since_text(state, now_ms);
    if !since.is_empty() {
        text.push_str(" | ");
        text.push_str(&since);
    }
    text
}

fn with_level(part: String, level: Level) -> String {
    if level == Level::None {
        part
    } else {
        format!("{part} ({})", level.as_str())
    }
}

pub fn describe(resources: &HostResources) -> String {
    let mut parts = Vec::new();
    match (
        resources.memory_available_bytes,
        resources.memory_total_bytes,
    ) {
        (Some(available), Some(total)) => parts.push(with_level(
            format!(
                "memory {} free of {}",
                format_bytes(available),
                format_bytes(total)
            ),
            resources.memory_level(),
        )),
        (Some(available), None) => parts.push(with_level(
            format!("memory {} free", format_bytes(available)),
            resources.memory_level(),
        )),
        _ => parts.push("memory unavailable".to_string()),
    }
    match (resources.disk_free_bytes, resources.disk_total_bytes) {
        (Some(free), Some(total)) => parts.push(with_level(
            format!(
                "disk {} free of {}",
                format_bytes(free),
                format_bytes(total)
            ),
            resources.disk_level(),
        )),
        (Some(free), None) => parts.push(with_level(
            format!("disk {} free", format_bytes(free)),
            resources.disk_level(),
        )),
        _ => parts.push("disk unavailable".to_string()),
    }
    match (resources.load1, resources.cpu_count) {
        (Some(load), Some(count)) if count > 0 => parts.push(with_level(
            format!("load {:.2} per cpu ({count} cpus)", load / count as f64),
            resources.cpu_level(),
        )),
        (Some(load), _) => parts.push(with_level(
            format!("load {load:.2} total"),
            resources.cpu_level(),
        )),
        _ => parts.push("load unavailable".to_string()),
    }
    parts.join(" | ")
}

/// One tracked provider process ranked by resident memory.
#[derive(Debug, Clone, PartialEq)]
pub struct AgentUsage {
    pub provider: String,
    pub pid: u32,
    pub rss_bytes: u64,
    pub cpu_percent: f64,
}

/// Heaviest tracked provider processes first, capped at five rows.
pub fn rank_agents(rows: &[(String, u32)]) -> Vec<AgentUsage> {
    let mut agents: Vec<AgentUsage> = rows
        .iter()
        .filter_map(|(provider, pid)| {
            crate::process::usage(*pid).map(|usage| AgentUsage {
                provider: provider.clone(),
                pid: *pid,
                rss_bytes: usage.rss_bytes,
                cpu_percent: usage.cpu_percent,
            })
        })
        .collect();
    agents.sort_by(|left, right| {
        right
            .rss_bytes
            .cmp(&left.rss_bytes)
            .then(left.pid.cmp(&right.pid))
    });
    agents.truncate(5);
    agents
}

pub fn describe_agents(agents: &[AgentUsage]) -> String {
    agents
        .iter()
        .map(|agent| {
            format!(
                "{} pid {} {} {:.1}% cpu",
                agent.provider,
                agent.pid,
                format_bytes_compact(agent.rss_bytes),
                agent.cpu_percent
            )
        })
        .collect::<Vec<_>>()
        .join(" | ")
}

pub fn status_line(home: &Path) -> String {
    let resources = HostResources::sample(home);
    let now = crate::store::now_iso();
    let state = observe_pressure(home, &resources, &now);
    let now_ms = chrono::Utc::now().timestamp_millis();
    format!(
        "resources: {}",
        describe_with_pressure(&resources, &state, now_ms)
    )
}

pub fn to_json(resources: &HostResources) -> serde_json::Value {
    serde_json::json!({
        "cpu_count": resources.cpu_count,
        "load1": resources.load1,
        "load_per_cpu": resources.load_per_cpu(),
        "memory_total_bytes": resources.memory_total_bytes,
        "memory_available_bytes": resources.memory_available_bytes,
        "memory_share": resources.memory_share(),
        "disk_total_bytes": resources.disk_total_bytes,
        "disk_free_bytes": resources.disk_free_bytes,
        "memory_level": resources.memory_level().as_str(),
        "disk_level": resources.disk_level().as_str(),
        "cpu_level": resources.cpu_level().as_str(),
        "worst_level": resources.worst_level().as_str(),
    })
}

#[cfg(target_os = "linux")]
fn read_load1() -> Option<f64> {
    parse_loadavg(&std::fs::read_to_string("/proc/loadavg").ok()?)
}

#[cfg(target_os = "macos")]
fn read_load1() -> Option<f64> {
    let mut loads = [0f64; 1];
    let count = unsafe { libc::getloadavg(loads.as_mut_ptr(), 1) };
    (count == 1).then_some(loads[0])
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn read_load1() -> Option<f64> {
    None
}

pub fn parse_loadavg(text: &str) -> Option<f64> {
    text.split_whitespace().next()?.parse().ok()
}

#[cfg(target_os = "linux")]
fn read_memory() -> (Option<u64>, Option<u64>) {
    match std::fs::read_to_string("/proc/meminfo") {
        Ok(text) => parse_meminfo(&text),
        Err(_) => (None, None),
    }
}

#[cfg(target_os = "macos")]
fn read_memory() -> (Option<u64>, Option<u64>) {
    let total = darwin_total_memory();
    let available = std::process::Command::new("vm_stat")
        .output()
        .ok()
        .and_then(|output| String::from_utf8(output.stdout).ok())
        .and_then(|text| parse_vm_stat(&text));
    (total, available)
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn read_memory() -> (Option<u64>, Option<u64>) {
    (None, None)
}

/// Reads `MemTotal` and `MemAvailable` in kilobytes. Kernels without
/// `MemAvailable` fall back to free, buffers, and cached memory.
pub fn parse_meminfo(text: &str) -> (Option<u64>, Option<u64>) {
    let mut total = None;
    let mut available = None;
    let mut free = 0u64;
    let mut buffers = 0u64;
    let mut cached = 0u64;
    let mut saw_fallback = false;
    for line in text.lines() {
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let Some(kibibytes) = value
            .split_whitespace()
            .next()
            .and_then(|number| number.parse::<u64>().ok())
        else {
            continue;
        };
        match key {
            "MemTotal" => total = Some(kibibytes * 1024),
            "MemAvailable" => available = Some(kibibytes * 1024),
            "MemFree" => {
                free = kibibytes * 1024;
                saw_fallback = true;
            }
            "Buffers" => buffers = kibibytes * 1024,
            "Cached" => cached = kibibytes * 1024,
            _ => {}
        }
    }
    if available.is_none() && saw_fallback {
        available = Some(free + buffers + cached);
    }
    (total, available)
}

#[cfg(target_os = "macos")]
fn darwin_total_memory() -> Option<u64> {
    use std::ffi::CString;
    let name = CString::new("hw.memsize").ok()?;
    let mut value: u64 = 0;
    let mut size = std::mem::size_of::<u64>();
    let result = unsafe {
        libc::sysctlbyname(
            name.as_ptr(),
            &mut value as *mut u64 as *mut libc::c_void,
            &mut size,
            std::ptr::null_mut(),
            0,
        )
    };
    (result == 0 && value > 0).then_some(value)
}

/// `vm_stat` leaves speculative pages out of free, while File-backed pages
/// already includes them; Pages inactive also counts anonymous pages macOS
/// must compress or swap before reuse. Sum free, purgeable, and file-backed.
pub fn parse_vm_stat(text: &str) -> Option<u64> {
    let page_size = text
        .lines()
        .next()?
        .split("page size of ")
        .nth(1)?
        .split_whitespace()
        .next()?
        .parse::<u64>()
        .ok()?;
    let pages = |name: &str| -> Option<u64> {
        text.lines()
            .find(|line| line.starts_with(name))?
            .split(':')
            .nth(1)?
            .trim()
            .trim_end_matches('.')
            .parse()
            .ok()
    };
    let total_pages = pages("Pages free")?
        .checked_add(pages("Pages purgeable")?)?
        .checked_add(pages("File-backed pages")?)?;
    if page_size == 0 {
        return None;
    }
    total_pages.checked_mul(page_size)
}

#[cfg(unix)]
fn read_disk(home: &Path) -> (Option<u64>, Option<u64>) {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    let Ok(path) = CString::new(home.as_os_str().as_bytes()) else {
        return (None, None);
    };
    let mut stats = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    let result = unsafe { libc::statvfs(path.as_ptr(), stats.as_mut_ptr()) };
    if result != 0 {
        return (None, None);
    }
    let stats = unsafe { stats.assume_init() };
    let block = if stats.f_frsize > 0 {
        stats.f_frsize
    } else {
        stats.f_bsize
    };
    #[cfg(target_os = "linux")]
    let (blocks, available) = (stats.f_blocks, stats.f_bavail);
    #[cfg(not(target_os = "linux"))]
    let (blocks, available) = (stats.f_blocks as u64, stats.f_bavail as u64);
    (Some(blocks * block), Some(available * block))
}

#[cfg(not(unix))]
fn read_disk(_home: &Path) -> (Option<u64>, Option<u64>) {
    (None, None)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn resources() -> HostResources {
        HostResources {
            cpu_count: Some(8),
            load1: Some(2.0),
            memory_total_bytes: Some(32 * GIB),
            memory_available_bytes: Some(8 * GIB),
            disk_total_bytes: Some(100 * GIB),
            disk_free_bytes: Some(40 * GIB),
        }
    }

    #[test]
    fn memory_levels_use_the_available_share() {
        assert_eq!(grade_memory(Some(50), Some(100)), Level::None);
        assert_eq!(grade_memory(Some(10), Some(100)), Level::Elevated);
        assert_eq!(grade_memory(Some(4), Some(100)), Level::Severe);
        assert_eq!(grade_memory(None, Some(100)), Level::Unknown);
        assert_eq!(grade_memory(Some(4), Some(0)), Level::Unknown);
    }

    #[test]
    fn disk_levels_follow_the_smaller_of_bytes_and_share() {
        let total = 100 * GIB;
        assert_eq!(grade_disk(Some(16 * GIB), Some(total)), Level::None);
        assert_eq!(grade_disk(Some(14 * GIB), Some(total)), Level::Elevated);
        assert_eq!(grade_disk(Some(4 * GIB), Some(total)), Level::Severe);

        let large = 1024 * GIB;
        assert_eq!(grade_disk(Some(21 * GIB), Some(large)), Level::None);
        assert_eq!(grade_disk(Some(19 * GIB), Some(large)), Level::Elevated);
        assert_eq!(grade_disk(Some(4 * GIB), Some(large)), Level::Severe);
        assert_eq!(grade_disk(None, Some(large)), Level::Unknown);
        assert_eq!(grade_disk(Some(4 * GIB), Some(0)), Level::Unknown);
    }

    #[test]
    fn meminfo_prefers_available_and_falls_back_to_free_pages() {
        let modern = "MemTotal:       32768000 kB\nMemFree:         1000000 kB\nMemAvailable:    8192000 kB\nBuffers:           10000 kB\nCached:          2000000 kB\n";
        assert_eq!(
            parse_meminfo(modern),
            (Some(32768000 * 1024), Some(8192000 * 1024))
        );
        let old = "MemTotal:       32768000 kB\nMemFree:         1000000 kB\nBuffers:           10000 kB\nCached:          2000000 kB\n";
        assert_eq!(
            parse_meminfo(old),
            (Some(32768000 * 1024), Some(3010000 * 1024))
        );
        assert_eq!(parse_meminfo("not a meminfo file"), (None, None));
    }

    #[test]
    fn vm_stat_sums_free_purgeable_and_file_backed_pages() {
        let text = "Mach Virtual Memory Statistics: (page size of 16384 bytes)\nPages free:                                1234.\nPages active:                              5000.\nPages inactive:                            2000.\nPages speculative:                          10.\nPages purgeable:                            100.\nFile-backed pages:                         2500.\n";
        assert_eq!(parse_vm_stat(text), Some((1234 + 100 + 2500) * 16384));
        let missing_purgeable = "Mach Virtual Memory Statistics: (page size of 16384 bytes)\nPages free: 1234.\nFile-backed pages: 2500.\n";
        assert_eq!(parse_vm_stat(missing_purgeable), None);
        let missing_file_backed = "Mach Virtual Memory Statistics: (page size of 16384 bytes)\nPages free: 1234.\nPages purgeable: 100.\n";
        assert_eq!(parse_vm_stat(missing_file_backed), None);
        assert_eq!(parse_vm_stat("no page size"), None);
    }

    #[test]
    fn load_average_reads_the_first_field() {
        assert_eq!(parse_loadavg("0.52 0.58 0.59 1/1234 5678"), Some(0.52));
        assert_eq!(parse_loadavg(""), None);
    }

    #[test]
    fn describe_names_each_kind_and_marks_pressure() {
        let line = describe(&resources());
        assert!(line.contains("memory 8.0 GiB free of 32.0 GiB"), "{line}");
        assert!(line.contains("disk 40.0 GiB free of 100.0 GiB"), "{line}");
        assert!(line.contains("load 0.25 per cpu (8 cpus)"), "{line}");
        assert!(!line.contains("elevated"), "{line}");

        let pressured = HostResources {
            memory_available_bytes: Some(2 * GIB),
            disk_free_bytes: Some(4 * GIB),
            ..resources()
        };
        let line = describe(&pressured);
        assert!(
            line.contains("memory 2.0 GiB free of 32.0 GiB (elevated)"),
            "{line}"
        );
        assert!(
            line.contains("disk 4.0 GiB free of 100.0 GiB (severe)"),
            "{line}"
        );

        let loaded = HostResources {
            load1: Some(8.0),
            ..resources()
        };
        assert!(
            describe(&loaded).contains("load 1.00 per cpu (8 cpus) (elevated)"),
            "{}",
            describe(&loaded)
        );

        let partial = HostResources {
            memory_total_bytes: None,
            disk_total_bytes: None,
            cpu_count: None,
            ..resources()
        };
        let line = describe(&partial);
        assert!(line.contains("memory 8.0 GiB free (unknown)"), "{line}");
        assert!(line.contains("disk 40.0 GiB free (unknown)"), "{line}");
        assert!(line.contains("load 2.00 total (unknown)"), "{line}");
    }

    #[test]
    fn describe_still_prints_when_a_kind_is_unreadable() {
        let line = describe(&HostResources::default());
        assert_eq!(
            line,
            "memory unavailable | disk unavailable | load unavailable"
        );
    }

    #[test]
    fn unread_kinds_grade_unknown_not_calm() {
        let unread = HostResources::default();
        assert_eq!(unread.memory_level(), Level::Unknown);
        assert_eq!(unread.disk_level(), Level::Unknown);
        assert_eq!(unread.cpu_level(), Level::Unknown);
        assert_eq!(unread.worst_level(), Level::Unknown);
        assert_eq!(badge(&unread), None);
        let value = to_json(&unread);
        assert_eq!(value["memory_level"], "unknown");
        assert_eq!(value["disk_level"], "unknown");
        assert_eq!(value["cpu_level"], "unknown");
        assert_eq!(value["worst_level"], "unknown");
        let line = describe(&unread);
        assert_eq!(
            line,
            "memory unavailable | disk unavailable | load unavailable"
        );
        assert!(!line.contains("none"), "{line}");
    }

    #[test]
    fn a_hovering_value_keeps_its_level_until_it_clears_the_dead_band() {
        let total = 100 * GIB;
        // Memory: severe below 5%, elevated below 12%, dead band 10%.
        let severe_hold = 5 * GIB + (GIB / 2);
        assert_eq!(
            grade_memory_with_previous(Level::Severe, Some(severe_hold), Some(total)),
            Level::Severe,
            "5.5 percent stays severe"
        );
        assert_eq!(
            grade_memory_with_previous(Level::Severe, Some(6 * GIB), Some(total)),
            Level::Elevated,
            "6 percent drops one level"
        );
        assert_eq!(
            grade_memory_with_previous(Level::Elevated, Some(13 * GIB), Some(total)),
            Level::Elevated,
            "13 percent stays elevated under the 13.2 percent band"
        );
        assert_eq!(
            grade_memory_with_previous(Level::Elevated, Some(14 * GIB), Some(total)),
            Level::None
        );
        assert_eq!(
            grade_memory_with_previous(Level::None, Some(4 * GIB), Some(total)),
            Level::Severe,
            "an upgrade applies immediately"
        );
        assert_eq!(
            grade_memory_with_previous(Level::Elevated, None, Some(total)),
            Level::Elevated,
            "an unreadable sample keeps a raised level"
        );
        assert_eq!(
            grade_memory_with_previous(Level::None, None, Some(total)),
            Level::Unknown,
            "an unreadable sample never reads calm"
        );
    }

    #[test]
    fn disk_hysteresis_uses_the_same_band() {
        let total = 100 * GIB;
        // Elevated below 15 GiB, severe below 5 GiB.
        assert_eq!(
            grade_disk_with_previous(Level::Severe, Some(5 * GIB), Some(total)),
            Level::Severe
        );
        assert_eq!(
            grade_disk_with_previous(Level::Severe, Some(6 * GIB), Some(total)),
            Level::Elevated
        );
        assert_eq!(
            grade_disk_with_previous(Level::Elevated, Some(16 * GIB), Some(total)),
            Level::Elevated
        );
        assert_eq!(
            grade_disk_with_previous(Level::Elevated, Some(17 * GIB), Some(total)),
            Level::None
        );
        assert_eq!(
            grade_disk_with_previous(Level::None, Some(4 * GIB), Some(total)),
            Level::Severe
        );
        assert_eq!(
            grade_disk_with_previous(Level::Elevated, None, Some(total)),
            Level::Elevated
        );
        assert_eq!(
            grade_disk_with_previous(Level::None, None, Some(total)),
            Level::Unknown
        );
    }

    #[test]
    fn badge_names_only_the_kinds_under_pressure() {
        assert_eq!(badge(&resources()), None);

        let mut memory = resources();
        memory.memory_available_bytes = Some(2 * GIB);
        let elevated = badge(&memory).unwrap();
        assert_eq!(elevated.text, "! mem 6%");
        assert_eq!(elevated.level, Level::Elevated);

        let mut disk = resources();
        disk.disk_free_bytes = Some(4 * GIB);
        let severe = badge(&disk).unwrap();
        assert_eq!(severe.text, "!! disk 4.0G");
        assert_eq!(severe.level, Level::Severe);

        let both = HostResources {
            memory_available_bytes: Some(2 * GIB),
            disk_free_bytes: Some(4 * GIB),
            ..resources()
        };
        let combined = badge(&both).unwrap();
        assert_eq!(combined.text, "! mem 6% | !! disk 4.0G");
        assert_eq!(combined.level, Level::Severe);

        assert_eq!(
            badge_with_levels(&resources(), Level::Unknown, Level::Unknown, Level::Unknown),
            None,
            "an unread kind adds no badge part"
        );
    }

    #[test]
    fn a_held_raise_keeps_its_badge_part_without_a_reading() {
        let unread = HostResources::default();
        let memory = badge_with_levels(&unread, Level::Elevated, Level::None, Level::None).unwrap();
        assert_eq!(memory.text, "! mem unavailable");
        assert_eq!(memory.level, Level::Elevated);
        let disk = badge_with_levels(&unread, Level::None, Level::Severe, Level::None).unwrap();
        assert_eq!(disk.text, "!! disk unavailable");
        assert_eq!(disk.level, Level::Severe);
        let cpu = badge_with_levels(&unread, Level::None, Level::None, Level::Severe).unwrap();
        assert_eq!(cpu.text, "!! cpu unavailable");
        assert_eq!(cpu.level, Level::Severe);
        assert_eq!(
            badge_with_levels(&unread, Level::Unknown, Level::Unknown, Level::Unknown),
            None
        );
    }

    #[test]
    fn grade_cpu_uses_one_and_two_runnable_threads_per_cpu() {
        assert_eq!(grade_cpu(None), Level::Unknown);
        assert_eq!(grade_cpu(Some(0.5)), Level::None);
        assert_eq!(grade_cpu(Some(1.0)), Level::Elevated);
        assert_eq!(grade_cpu(Some(2.0)), Level::Severe);
        assert_eq!(
            grade_cpu_with_previous(Level::Severe, Some(1.85)),
            Level::Severe
        );
        assert_eq!(
            grade_cpu_with_previous(Level::Elevated, Some(0.95)),
            Level::Elevated
        );
        assert_eq!(
            grade_cpu_with_previous(Level::Severe, Some(0.5)),
            Level::None
        );
        assert_eq!(grade_cpu_with_previous(Level::None, None), Level::Unknown);
        assert_eq!(grade_cpu_with_previous(Level::Severe, None), Level::Severe);
    }

    #[test]
    fn observe_levels_sets_keeps_and_clears_since() {
        let home = tempfile::tempdir().unwrap();
        let first = observe_levels(
            home.path(),
            Level::Severe,
            Level::None,
            Level::None,
            "2026-12-02T10:00:00.000Z",
        );
        assert_eq!(
            first.memory_since.as_deref(),
            Some("2026-12-02T10:00:00.000Z")
        );
        let second = observe_levels(
            home.path(),
            Level::Severe,
            Level::None,
            Level::None,
            "2026-12-02T10:05:00.000Z",
        );
        assert_eq!(second.memory_since, first.memory_since);
        let cleared = observe_levels(
            home.path(),
            Level::None,
            Level::None,
            Level::None,
            "2026-12-02T10:10:00.000Z",
        );
        assert!(cleared.memory_since.is_none());
        let reloaded = load_pressure_state(home.path());
        assert_eq!(reloaded, cleared);
    }

    #[test]
    fn pressure_state_survives_a_reload_and_malformed_files_start_calm() {
        let home = tempfile::tempdir().unwrap();
        let state = PressureState {
            memory: Level::Severe,
            memory_since: Some("2026-12-02T10:00:00.000Z".into()),
            disk: Level::Elevated,
            disk_since: Some("2026-12-02T09:00:00.000Z".into()),
            cpu: Level::None,
            cpu_since: None,
        };
        save_pressure_state(home.path(), &state).unwrap();
        assert_eq!(load_pressure_state(home.path()), state);

        let unread = PressureState {
            memory: Level::Unknown,
            disk: Level::Unknown,
            cpu: Level::Unknown,
            ..PressureState::default()
        };
        save_pressure_state(home.path(), &unread).unwrap();
        assert_eq!(load_pressure_state(home.path()), unread);

        std::fs::write(pressure_state_path(home.path()), "{not json").unwrap();
        assert_eq!(load_pressure_state(home.path()), PressureState::default());
    }

    #[test]
    fn describe_with_pressure_names_how_long_a_severe_level_held() {
        let resources = resources();
        let state = PressureState {
            memory: Level::Severe,
            memory_since: Some("2026-12-02T10:00:00.000Z".into()),
            disk: Level::None,
            disk_since: None,
            cpu: Level::Elevated,
            cpu_since: Some("2026-12-02T10:07:00.000Z".into()),
        };
        let now = chrono::DateTime::parse_from_rfc3339("2026-12-02T10:12:00.000Z")
            .unwrap()
            .timestamp_millis();
        let text = describe_with_pressure(&resources, &state, now);
        assert!(text.contains("memory severe for 12m"), "{text}");
        assert!(text.contains("cpu elevated for 5m"), "{text}");

        let unknown_cpu = PressureState {
            cpu: Level::Unknown,
            cpu_since: Some("2026-12-02T10:07:00.000Z".into()),
            ..PressureState::default()
        };
        assert_eq!(severe_since_text(&unknown_cpu, now), "");
    }

    #[cfg(unix)]
    #[test]
    fn rank_agents_samples_a_live_process_and_describes_it() {
        let pid = std::process::id();
        let agents = rank_agents(&[("codex".to_string(), pid)]);
        assert_eq!(agents.len(), 1, "{agents:?}");
        assert_eq!(agents[0].provider, "codex");
        assert_eq!(agents[0].pid, pid);
        assert!(agents[0].rss_bytes > 0);
        let text = describe_agents(&agents);
        assert!(text.contains("codex pid"), "{text}");
        assert!(text.contains("% cpu"), "{text}");
    }

    #[test]
    fn badge_names_cpu_pressure() {
        let mut value = resources();
        value.load1 = Some(8.0);
        let badge = badge_with_levels(&value, Level::None, Level::None, Level::Elevated).unwrap();
        assert!(badge.text.contains("cpu 1.0x"), "{}", badge.text);
        assert_eq!(badge.level, Level::Elevated);
    }

    #[test]
    fn json_carries_levels_and_shares() {
        let value = to_json(&resources());
        assert_eq!(value["cpu_count"], 8);
        assert_eq!(value["load_per_cpu"], 0.25);
        assert_eq!(value["memory_share"], 0.25);
        assert_eq!(value["memory_level"], "none");
        assert_eq!(value["disk_level"], "none");
        assert_eq!(value["cpu_level"], "none");
        assert_eq!(value["worst_level"], "none");
        assert!(value["disk_free_bytes"].as_u64().unwrap() > 0);

        let busy = HostResources {
            load1: Some(8.0),
            ..resources()
        };
        let value = to_json(&busy);
        assert_eq!(value["cpu_level"], "elevated");
        assert_eq!(value["worst_level"], "elevated");

        let unread_cpu = HostResources {
            load1: None,
            ..resources()
        };
        let value = to_json(&unread_cpu);
        assert_eq!(value["cpu_level"], "unknown");
        assert_eq!(value["worst_level"], "unknown");
    }
}
