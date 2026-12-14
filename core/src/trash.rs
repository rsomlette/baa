//! Moving things to the Trash, the same way on every system (Windows: the Recycle Bin): Linux follows the freedesktop
//! layout (`files/` plus a `.trashinfo` so file managers can restore), macOS uses `~/.Trash`.
#[cfg(unix)]
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
#[cfg(unix)]
use std::process::Command;

#[cfg(unix)]
fn unique(dir: &Path, name: &str) -> PathBuf {
    let mut candidate = dir.join(name);
    let mut n = 2;
    while candidate.symlink_metadata().is_ok() {
        candidate = dir.join(format!("{name}.{n}"));
        n += 1;
    }
    candidate
}

#[cfg(unix)]
/// Rename, or copy then remove when the item lives on another filesystem (`/tmp`).
fn relocate(from: &Path, to: &Path) -> io::Result<()> {
    match fs::rename(from, to) {
        Ok(()) => Ok(()),
        Err(e) if e.raw_os_error() == Some(libc::EXDEV) => {
            let status = Command::new("cp").arg("-a").arg(from).arg(to).status()?;
            if !status.success() {
                let _ = fs::remove_dir_all(to);
                return Err(io::Error::other("copy to the Trash failed"));
            }
            // Only now is the original safe to remove.
            if from.is_dir() && !from.is_symlink() { fs::remove_dir_all(from) } else { fs::remove_file(from) }
        }
        Err(e) => Err(e),
    }
}

#[cfg(unix)]
fn percent_encode(path: &str) -> String {
    let mut out = String::new();
    for b in path.bytes() {
        if b.is_ascii_alphanumeric() || b"/-_.~".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

#[cfg(unix)]
pub(crate) fn local_timestamp() -> String {
    unsafe {
        let now = libc::time(std::ptr::null_mut());
        let mut tm: libc::tm = std::mem::zeroed();
        libc::localtime_r(&now, &mut tm);
        let mut buf = [0u8; 32];
        let fmt = b"%Y-%m-%dT%H:%M:%S\0";
        let n = libc::strftime(buf.as_mut_ptr() as *mut libc::c_char, buf.len(), fmt.as_ptr() as *const libc::c_char, &tm);
        String::from_utf8_lossy(&buf[..n]).into_owned()
    }
}

#[cfg(unix)]
/// Trash `path` into the trash under `home`. Returns where it went.
pub fn trash(home: &Path, path: &Path) -> io::Result<PathBuf> {
    let name = path.file_name().and_then(|n| n.to_str()).ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "no file name"))?;
    path.symlink_metadata()?; // must exist
    if cfg!(target_os = "macos") {
        let dir = home.join(".Trash");
        fs::create_dir_all(&dir)?;
        let to = unique(&dir, name);
        relocate(path, &to)?;
        Ok(to)
    } else {
        let base = home.join(".local/share/Trash");
        let (files, info) = (base.join("files"), base.join("info"));
        fs::create_dir_all(&files)?;
        fs::create_dir_all(&info)?;
        let to = unique(&files, name);
        let stored = to.file_name().and_then(|n| n.to_str()).unwrap_or(name).to_string();
        let absolute = fs::canonicalize(path.parent().unwrap_or(Path::new("/")))?.join(name);
        fs::write(
            info.join(format!("{stored}.trashinfo")),
            format!("[Trash Info]\nPath={}\nDeletionDate={}\n", percent_encode(&absolute.to_string_lossy()), local_timestamp()),
        )?;
        if let Err(e) = relocate(path, &to) {
            let _ = fs::remove_file(info.join(format!("{stored}.trashinfo")));
            return Err(e);
        }
        Ok(to)
    }
}

#[cfg(unix)]
#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("baa trash {name} {}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn a_folder_moves_into_the_trash_and_can_be_restored_from_its_info_file() {
        let home = temp("home");
        let item = home.join("work/old build");
        fs::create_dir_all(&item).unwrap();
        fs::write(item.join("a.txt"), "x").unwrap();
        let to = trash(&home, &item).unwrap();
        assert!(!item.exists());
        assert!(to.join("a.txt").exists());
        if cfg!(target_os = "linux") {
            let info = fs::read_to_string(home.join(".local/share/Trash/info/old build.trashinfo")).unwrap();
            assert!(info.contains("Path=") && info.contains("old%20build"), "{info}");
        }
        let _ = fs::remove_dir_all(&home);
    }

    #[test]
    fn two_items_with_one_name_do_not_overwrite_each_other() {
        let home = temp("dupes");
        for i in 0..2 {
            let item = home.join(format!("d{i}/cache"));
            fs::create_dir_all(&item).unwrap();
            fs::write(item.join("n"), i.to_string()).unwrap();
            trash(&home, &item).unwrap();
        }
        let dir = if cfg!(target_os = "macos") { home.join(".Trash") } else { home.join(".local/share/Trash/files") };
        assert_eq!(fs::read_dir(dir).unwrap().count(), 2);
        let _ = fs::remove_dir_all(&home);
    }

    #[test]
    fn a_missing_item_is_an_error() {
        let home = temp("missing");
        assert!(trash(&home, &home.join("nope")).is_err());
        let _ = fs::remove_dir_all(&home);
    }
}

#[cfg(windows)]
pub(crate) fn local_timestamp() -> String {
    use windows_sys::Win32::System::SystemInformation::GetLocalTime;
    let mut t = unsafe { std::mem::zeroed() };
    unsafe { GetLocalTime(&mut t) };
    format!("{:04}-{:02}-{:02}T{:02}:{:02}:{:02}", t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond)
}

/// Send `path` to the Recycle Bin, so it can be restored from Explorer. Returns the path it had.
#[cfg(windows)]
pub fn trash(_home: &Path, path: &Path) -> io::Result<PathBuf> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::UI::Shell::{SHFileOperationW, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT, FO_DELETE, SHFILEOPSTRUCTW};
    path.symlink_metadata()?; // must exist
    // SHFileOperation wants a double-NUL terminated list and absolute paths.
    let absolute = if path.is_absolute() { path.to_path_buf() } else { std::env::current_dir()?.join(path) };
    let from: Vec<u16> = absolute.as_os_str().encode_wide().chain([0, 0]).collect();
    let mut op: SHFILEOPSTRUCTW = unsafe { std::mem::zeroed() };
    op.wFunc = FO_DELETE;
    op.pFrom = from.as_ptr();
    op.fFlags = (FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_NOERRORUI | FOF_SILENT) as u16;
    let code = unsafe { SHFileOperationW(&mut op) };
    if code != 0 || op.fAnyOperationsAborted != 0 {
        return Err(io::Error::other(format!("the Recycle Bin refused it (code {code})")));
    }
    Ok(absolute)
}
