//! "What is using the disk": the biggest things directly inside one folder under the user's home.
//! The client never names a path. It asks for the home folder, then for the n-th row of what it
//! was last shown, or for the parent, so nothing outside the home folder can be asked for.
use crate::walk;
use serde::Serialize;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct Entry {
    pub name: String,
    pub bytes: u64,
    pub dir: bool,
}

#[derive(Clone, Debug)]
pub struct Listing {
    pub path: PathBuf,
    /// Biggest first.
    pub entries: Vec<Entry>,
}

/// Every child of `path` with its size on disk, biggest first.
pub fn measure(path: &Path) -> Listing {
    // Only what lives on the same filesystem as `path` counts: another disk or a network share
    // mounted inside it is neither this disk's space nor safe to walk.
    let dev = fs::symlink_metadata(path).map(|m| walk::device(&m)).unwrap_or(0);
    let mut entries: Vec<Entry> = fs::read_dir(path)
        .map(|rd| {
            rd.flatten()
                .filter_map(|e| {
                    let meta = fs::symlink_metadata(e.path()).ok()?;
                    if walk::device(&meta) != dev {
                        return None;
                    }
                    Some(Entry { name: e.file_name().to_string_lossy().into_owned(), bytes: walk::used_on(&e.path(), &meta, dev), dir: meta.is_dir() })
                })
                .collect()
        })
        .unwrap_or_default();
    entries.sort_by(|a, b| b.bytes.cmp(&a.bytes).then_with(|| a.name.cmp(&b.name)));
    Listing { path: path.to_path_buf(), entries }
}

/// The folder behind row `n` of `listing`, if that row is a folder. Links are not followed.
pub fn child(listing: &Listing, n: usize) -> Option<PathBuf> {
    let e = listing.entries.get(n)?;
    if !e.dir {
        return None;
    }
    let p = listing.path.join(&e.name);
    let meta = fs::symlink_metadata(&p).ok()?;
    (meta.is_dir() && !meta.file_type().is_symlink()).then_some(p)
}

/// The parent, but never above `home`.
pub fn parent(home: &Path, current: &Path) -> Option<PathBuf> {
    if current == home {
        return None;
    }
    current.parent().filter(|p| p.starts_with(home)).map(Path::to_path_buf)
}

pub const SHOWN: usize = 6;

pub fn json(l: &Listing, home: &Path, disk_total: f64, disk_free: f64) -> serde_json::Value {
    let total: u64 = l.entries.iter().map(|e| e.bytes).sum();
    let rest = l.entries.iter().skip(SHOWN);
    let (other_count, other_bytes) = (rest.clone().count(), rest.map(|e| e.bytes).sum::<u64>());
    let shown: Vec<&Entry> = l.entries.iter().take(SHOWN).collect();
    let at_home = l.path == home;
    let name = if at_home { "Home".to_string() } else { l.path.strip_prefix(home).unwrap_or(&l.path).display().to_string() };
    serde_json::json!({
        "name": name, "home": at_home, "total_bytes": total, "entries": shown,
        "other_count": other_count, "other_bytes": other_bytes,
        // Only meaningful for the home folder: the rest of the disk is what lies outside it.
        "disk_total": disk_total, "disk_free": disk_free,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("baa usage {name} {}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn biggest_first_and_folders_are_summed() {
        let d = temp("order");
        fs::create_dir_all(d.join("big/deep")).unwrap();
        fs::write(d.join("big/deep/f"), vec![1u8; 200_000]).unwrap();
        fs::write(d.join("small"), vec![1u8; 10_000]).unwrap();
        let l = measure(&d);
        assert_eq!(l.entries[0].name, "big");
        assert!(l.entries[0].dir && l.entries[0].bytes >= 200_000);
        assert_eq!(l.entries[1].name, "small");
        assert!(!l.entries[1].dir);
        let _ = fs::remove_dir_all(&d);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn another_filesystem_inside_the_folder_is_left_out() {
        // /proc is a different filesystem from wherever the temp folder lives, so a link-free way to
        // check the rule is to measure /: its mounts (proc, sys, dev) must not be walked or listed.
        let names: Vec<String> = measure(Path::new("/")).entries.into_iter().map(|e| e.name).collect();
        assert!(!names.contains(&"proc".to_string()) && !names.contains(&"sys".to_string()));
    }

    #[test]
    fn rows_beyond_the_top_are_rolled_up() {
        let d = temp("rollup");
        for i in 0..9 {
            fs::write(d.join(format!("f{i}")), vec![1u8; 5_000 * (i + 1)]).unwrap();
        }
        let v = json(&measure(&d), &d, 0.0, 0.0);
        assert_eq!(v["entries"].as_array().unwrap().len(), SHOWN);
        assert_eq!(v["other_count"], 3);
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn you_can_open_a_folder_but_not_a_file_or_a_link_and_never_go_above_home() {
        let d = temp("nav");
        fs::create_dir_all(d.join("sub")).unwrap();
        fs::write(d.join("file"), b"x").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink("/", d.join("link")).unwrap();
        let l = measure(&d);
        let pos = |n: &str| l.entries.iter().position(|e| e.name == n).unwrap();
        assert_eq!(child(&l, pos("sub")), Some(d.join("sub")));
        assert_eq!(child(&l, pos("file")), None);
        #[cfg(unix)]
        assert_eq!(child(&l, pos("link")), None);
        assert_eq!(child(&l, 99), None);
        assert_eq!(parent(&d, &d), None);
        assert_eq!(parent(&d, &d.join("sub")), Some(d.clone()));
        let _ = fs::remove_dir_all(&d);
    }
}
