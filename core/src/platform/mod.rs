//! The adapter: everything that differs between operating systems lives behind `Platform`.
//! Rules, ranking and output live outside this folder and are written once.
use crate::model::{percent, Disk, Memory, Process};
use std::ffi::CString;
use std::io;
use std::path::Path;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;

pub trait Platform {
    fn name(&self) -> &'static str;
    fn memory(&self) -> io::Result<Memory>;
    /// The current user's processes, in any order.
    fn processes(&self) -> io::Result<Vec<Process>>;
}

#[cfg(target_os = "linux")]
pub fn current() -> impl Platform {
    linux::Linux
}

#[cfg(target_os = "macos")]
pub fn current() -> impl Platform {
    macos::MacOs
}

/// Free space on the filesystem holding `path`. statvfs behaves the same on Linux and macOS,
/// so this is shared instead of being part of the trait.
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
    Ok(Disk {
        path: path.display().to_string(),
        total_bytes: total,
        available_bytes: available,
        free_percent: percent(available, total),
    })
}
