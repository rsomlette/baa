//! The adapter: everything that differs between operating systems lives behind `Platform`.
//! Rules, ranking and output live outside this folder and are written once.
use crate::model::{percent, Disk, Memory, Process};
use std::collections::{HashMap, HashSet};
#[cfg(unix)]
use std::ffi::CString;
use std::io;
use std::path::Path;

#[cfg(target_os = "linux")]
mod linux;
#[allow(dead_code)] // parsed on every OS so its tests run everywhere; only macOS calls it
pub(crate) mod lsof;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(windows)]
mod windows;
pub(crate) mod winparse;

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

#[cfg(windows)]
pub fn start_time(pid: u32) -> Option<u64> {
    windows::start_time(pid)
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

#[cfg(windows)]
pub fn current() -> impl Platform + Copy + Send + Sync + 'static {
    windows::Windows
}

/// The id processes are matched against to find "mine". Windows only lists processes this user may
/// open, so every id is the same there.
pub fn current_uid() -> u32 {
    #[cfg(unix)]
    return unsafe { libc::getuid() };
    #[cfg(windows)]
    return 0;
}

/// The user's home folder.
pub fn home_dir() -> std::path::PathBuf {
    #[cfg(unix)]
    return std::env::var_os("HOME").map(Into::into).unwrap_or_else(|| "/".into());
    #[cfg(windows)]
    return std::env::var_os("USERPROFILE").map(Into::into).unwrap_or_else(|| "C:\\".into());
}

/// Ask a process to stop (SIGTERM; `taskkill` on Windows).
pub fn ask_to_stop(pid: u32) {
    #[cfg(unix)]
    unsafe {
        libc::kill(pid as libc::pid_t, libc::SIGTERM);
    }
    #[cfg(windows)]
    windows::terminate(pid);
}

/// Stop a process that ignored the request (SIGKILL; TerminateProcess on Windows).
pub fn force_stop(pid: u32) {
    #[cfg(unix)]
    unsafe {
        libc::kill(pid as libc::pid_t, libc::SIGKILL);
    }
    #[cfg(windows)]
    windows::kill(pid);
}

/// Can `p` be run? Unix: any execute bit. Windows: a file with an executable extension.
pub fn is_executable(p: &Path) -> bool {
    #[cfg(unix)]
    return p.is_file() && p.metadata().map(|m| std::os::unix::fs::PermissionsExt::mode(&m.permissions()) & 0o111 != 0).unwrap_or(false);
    #[cfg(windows)]
    return p.is_file() && p.extension().and_then(|e| e.to_str()).map(|e| ["exe", "cmd", "bat", "com"].contains(&e.to_ascii_lowercase().as_str())).unwrap_or(false);
}

/// Is `p` owned by the current user? Windows folders under the user's profile are, and the
/// callers only look inside it.
pub fn owned_by_me(p: &Path) -> bool {
    #[cfg(unix)]
    return p.metadata().map(|m| std::os::unix::fs::MetadataExt::uid(&m) == current_uid()).unwrap_or(false);
    #[cfg(windows)]
    return p.exists();
}

/// Free space on the filesystem holding `path`. statvfs behaves the same on Linux and macOS,
/// so this is shared instead of being part of the trait; on macOS the space the system can
/// reclaim on demand is added, as Finder counts it.
#[cfg(unix)]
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

#[cfg(windows)]
pub fn disk(path: &Path) -> io::Result<Disk> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    let (mut available, mut total, mut free) = (0u64, 0u64, 0u64);
    if unsafe { GetDiskFreeSpaceExW(wide.as_ptr(), &mut available, &mut total, &mut free) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(Disk { path: path.display().to_string(), total_bytes: total, available_bytes: available, free_percent: percent(available, total) })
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
