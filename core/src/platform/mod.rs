//! The adapter: everything that differs between operating systems lives behind `Platform`.
//! Rules, ranking and output live outside this folder and are written once.
use crate::model::{percent, Disk, Memory, Process};
use std::collections::{HashMap, HashSet};
use std::ffi::CString;
use std::io;
use std::path::Path;

#[cfg(target_os = "linux")]
mod linux;
#[allow(dead_code)] // parsed on every OS so its tests run everywhere; only macOS calls it
pub(crate) mod lsof;
#[cfg(target_os = "macos")]
mod macos;

/// `sysctl -n vm.swapusage` prints `total = 2048.00M  used = 1024.50M  free = 1023.50M  (encrypted)`.
#[allow(dead_code)] // parsed on every OS so its test runs everywhere; only macOS calls it
pub(crate) fn parse_swap_used(text: &str) -> u64 {
    let Some(rest) = text.split("used =").nth(1) else { return 0 };
    let token = rest.split_whitespace().next().unwrap_or("");
    let (num, unit) = token.split_at(token.len().saturating_sub(1));
    let mult = match unit {
        "K" => 1024.0,
        "M" => 1_048_576.0,
        "G" => 1_073_741_824.0,
        _ => return 0,
    };
    (num.parse::<f64>().unwrap_or(0.0) * mult) as u64
}

pub trait Platform: Send + Sync {
    fn name(&self) -> &'static str;
    fn memory(&self) -> io::Result<Memory>;
    /// The current user's processes, in any order.
    fn processes(&self) -> io::Result<Vec<Process>>;
    /// TCP ports each of the user's processes listens on.
    fn listening_ports(&self) -> HashMap<u32, Vec<u16>>;
    /// Working directory (full path) of each pid that can be read.
    fn working_dirs(&self, pids: &[u32]) -> HashMap<u32, String>;
    /// Processes the OS's service manager started on purpose (launchd / systemd units). Their
    /// parent is init, but they are not orphans.
    fn service_managed(&self, procs: &[Process]) -> HashSet<u32>;
    /// Pids that adopt a process when its parent dies (init, or a user-level subreaper).
    fn orphan_adopters(&self, procs: &[Process]) -> HashSet<u32>;
    /// OS and vendor processes that must never be suggested for stopping.
    fn is_system_process(&self, p: &Process) -> bool;
    /// Ask a desktop app to quit. Not available everywhere.
    fn quit_app(&self, name: &str) -> io::Result<()>;
    /// Discrete GPU memory, when the OS has a way to read it.
    fn gpus(&self) -> Vec<crate::gpu::Gpu> {
        Vec::new()
    }
    /// When `pid` started, in an OS-specific unit; None once it has exited, even while it waits
    /// as a zombie for its parent. Comparing two readings tells "still the same running process"
    /// apart from "gone" and from "the pid now belongs to someone else".
    fn start_time(&self, pid: u32) -> Option<u64> {
        start_time(pid)
    }
}

#[cfg(target_os = "linux")]
pub fn start_time(pid: u32) -> Option<u64> {
    parse_stat_start(&std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?)
}

#[cfg(target_os = "macos")]
pub fn start_time(pid: u32) -> Option<u64> {
    macos::start_time(pid)
}

/// `/proc/<pid>/stat`: state is the first field after the `)` closing the name, start time
/// (clock ticks since boot) the 20th. A zombie (`Z`) or dead (`X`) process has no start time.
#[allow(dead_code)] // parsed on every OS so its test runs everywhere; only Linux calls it
pub(crate) fn parse_stat_start(stat: &str) -> Option<u64> {
    let mut fields = stat.get(stat.rfind(')')? + 2..)?.split_whitespace();
    let state = fields.next()?;
    if state == "Z" || state == "X" {
        return None;
    }
    fields.nth(18)?.parse().ok()
}

#[cfg(target_os = "linux")]
pub fn current() -> impl Platform + Copy + Send + Sync + 'static {
    linux::Linux
}

#[cfg(target_os = "macos")]
pub fn current() -> impl Platform + Copy + Send + Sync + 'static {
    macos::MacOs
}

/// Free space on the filesystem holding `path`. statvfs behaves the same on Linux and macOS,
/// so this is shared instead of being part of the trait; on macOS the space the system can
/// reclaim on demand is added, as Finder counts it.
pub fn disk(path: &Path) -> io::Result<Disk> {
    let c_path = CString::new(path.to_string_lossy().as_bytes())
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
    let mut stats: libc::statvfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statvfs(c_path.as_ptr(), &mut stats) } != 0 {
        return Err(io::Error::last_os_error());
    }
    let block = stats.f_frsize as u64;
    let total = stats.f_blocks as u64 * block;
    let available = stats.f_bavail as u64 * block;
    #[cfg(target_os = "macos")]
    let available = macos::available_for_important_use(path).map_or(available, |a| a.max(available).min(total));
    Ok(Disk {
        path: path.display().to_string(),
        total_bytes: total,
        available_bytes: available,
        free_percent: percent(available, total),
    })
}

#[cfg(test)]
mod tests {
    use super::{parse_stat_start, parse_swap_used};

    #[test]
    fn stat_start_time_is_read_past_names_with_spaces_and_parens() {
        let tail = "1 1 1 0 -1 4194560 100 0 0 0 5 3 0 0 20 0 1 0 98765 1000 50";
        assert_eq!(parse_stat_start(&format!("42 (my (odd) app) S {tail}")), Some(98765));
        assert_eq!(parse_stat_start(&format!("42 (sleep) Z {tail}")), None);
        assert_eq!(parse_stat_start("42 (sleep) S 1 2"), None);
    }

    #[test]
    fn swap_usage_is_read_in_any_unit() {
        assert_eq!(parse_swap_used("vm.swapusage: total = 2048.00M  used = 1024.50M  free = 1023.50M  (encrypted)"), 1074266112);
        assert_eq!(parse_swap_used("total = 1.00G  used = 0.50G  free = 0.50G"), 536870912);
        assert_eq!(parse_swap_used("total = 0.00M  used = 0.00M  free = 0.00M"), 0);
        assert_eq!(parse_swap_used("garbage"), 0);
    }
}
