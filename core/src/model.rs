//! Data shared by every platform and every UI. This is the JSON contract.
use serde::Serialize;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Memory {
    pub total_bytes: u64,
    pub available_bytes: u64,
    /// 0..=100. Linux: MemAvailable / MemTotal. macOS: kern.memorystatus_level.
    pub free_percent: f64,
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
    /// Full command line; may be empty when the OS hides it.
    pub command: String,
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
