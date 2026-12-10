//! Data shared by every platform and every UI. This is the JSON contract.
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Memory {
    pub total_bytes: u64,
    pub available_bytes: u64,
    /// 0..=100. Linux: MemAvailable / MemTotal. macOS: kern.memorystatus_level.
    pub free_percent: f64,
    /// Swap in use.
    pub swap_used_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Disk {
    pub path: String,
    pub total_bytes: u64,
    pub available_bytes: u64,
    pub free_percent: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Process {
    pub pid: u32,
    pub ppid: u32,
    pub uid: u32,
    pub rss_bytes: u64,
    /// Seconds since the process started.
    pub elapsed_secs: u64,
    /// Short name (executable base name).
    pub name: String,
    /// Full path of the executable, or empty when the OS hides it.
    pub exe: String,
    /// Full command line; may be empty when the OS hides it.
    pub command: String,
    /// Memory the OS charges to the process. macOS: physical footprint (includes compressed
    /// memory, like Activity Monitor). Linux: resident set size.
    pub mem_bytes: u64,
    /// Total CPU time used so far, in seconds.
    pub cpu_secs: f64,
    /// Current (macOS `ps %cpu`) or lifetime-average (Linux) CPU use; 100 = one core.
    pub cpu_percent: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Status {
    pub platform: &'static str,
    pub memory: Memory,
    pub disk: Disk,
    /// This user's processes, largest first.
    pub processes: Vec<Process>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Level {
    Normal,
    Low,
    Critical,
}

pub const WARN_BELOW: f64 = 15.0;
pub const CRITICAL_BELOW: f64 = 8.0;

/// One rule for both platforms, so the colours always agree.
pub fn level_for(free_percent: f64) -> Level {
    if free_percent < CRITICAL_BELOW {
        Level::Critical
    } else if free_percent < WARN_BELOW {
        Level::Low
    } else {
        Level::Normal
    }
}

pub fn percent(part: u64, whole: u64) -> f64 {
    if whole == 0 {
        100.0
    } else {
        part as f64 * 100.0 / whole as f64
    }
}

// ---- findings: what the engine reports ---------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    /// Should have closed but didn't.
    Ghost,
    /// Left running by an AI agent.
    Agent,
    /// Big and idle.
    Idle,
    /// Stuck burning CPU.
    Hot,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Fix {
    /// Stop these processes (SIGTERM, then SIGKILL if they linger).
    Kill(Vec<u32>),
    /// Ask a desktop app to quit (macOS only).
    Quit(String),
    /// Run a command, e.g. `xcrun simctl shutdown all`.
    Run(String, Vec<String>),
    /// Move these files or folders to the Trash.
    Trash(Vec<String>),
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Finding {
    /// Stable between scans while the same processes run, e.g. `agent-4211`.
    pub id: String,
    pub kind: Kind,
    pub title: String,
    pub detail: String,
    pub bytes: f64,
    pub fix: Fix,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct AppUsage {
    pub name: String,
    pub bytes: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Scan {
    /// Biggest apps by memory, grouped by label.
    pub apps: Vec<AppUsage>,
    /// Largest first.
    pub findings: Vec<Finding>,
    pub freeable_bytes: f64,
}

/// Something on disk that can be cleared. Only rebuildable dev junk and agent leftovers, never
/// the user's own files.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Junk {
    /// Stable between scans, e.g. `gradle`, or `leftover-1a2b3c4d` for a single item.
    pub id: String,
    pub icon: String,
    pub title: String,
    pub detail: String,
    pub bytes: f64,
    pub fix: Fix,
    /// Why it cannot be cleared right now, e.g. "quit Xcode first".
    pub blocked_by: Option<String>,
    /// Cheap to rebuild, so a disk-full alert may offer it as a one-click clear.
    pub pingable: bool,
    /// Needs a look before it goes: never part of `clean all`, never offered by an alert.
    pub review: bool,
    /// For review items: whole days since anything inside last changed. Oldest are listed first.
    pub idle_days: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DiskScan {
    /// Largest first.
    pub junk: Vec<Junk>,
    pub reclaimable_bytes: f64,
}

/// A big folder in the home directory, for when the junk list cannot explain a full disk.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Space {
    pub path: String,
    pub bytes: f64,
}

/// The AI's call on one big folder. `verdict` is `safe`, `app`, `yours` or `unsure`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Verdict {
    pub path: String,
    pub name: String,
    pub bytes: f64,
    pub verdict: String,
    pub why: String,
}
