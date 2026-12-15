//! Folder walks in plain Rust, for systems with no `du` or `find` (Windows). Tested everywhere,
//! used where the shell tools are missing.
#![allow(dead_code)]
use std::fs;
use std::path::{Path, PathBuf};

fn is_link(meta: &fs::Metadata) -> bool {
    meta.file_type().is_symlink()
}

/// Bytes in `path`, not following links (so a junction cannot count a folder twice or loop).
pub fn size(path: &Path) -> u64 {
    let Ok(meta) = fs::symlink_metadata(path) else { return 0 };
    if is_link(&meta) {
        return 0;
    }
    if !meta.is_dir() {
        return meta.len();
    }
    fs::read_dir(path).map(|rd| rd.flatten().map(|e| size(&e.path())).sum()).unwrap_or(0)
}

/// Which filesystem `meta` lives on, where the system says (Unix). Elsewhere nothing is compared.
pub fn device(meta: &fs::Metadata) -> u64 {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        meta.dev()
    }
    #[cfg(not(unix))]
    {
        let _ = meta;
        0
    }
}

/// Bytes `path` takes on disk (whole blocks where the system says), not following links and, like
/// `du -x`, never stepping onto another filesystem: a network share mounted in a folder is not
/// walked (it would be slow, and it is not this disk).
pub fn used(path: &Path) -> u64 {
    let Ok(meta) = fs::symlink_metadata(path) else { return 0 };
    used_on(path, &meta, device(&meta))
}

pub fn used_on(path: &Path, meta: &fs::Metadata, dev: u64) -> u64 {
    if is_link(meta) || device(meta) != dev {
        return 0;
    }
    let own = {
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            meta.blocks() * 512
        }
        #[cfg(not(unix))]
        {
            meta.len()
        }
    };
    if !meta.is_dir() {
        return own;
    }
    own + fs::read_dir(path)
        .map(|rd| rd.flatten().map(|e| fs::symlink_metadata(e.path()).map(|m| used_on(&e.path(), &m, dev)).unwrap_or(0)).sum::<u64>())
        .unwrap_or(0)
}

/// Folders called `name` at most `max_depth` levels under `root`. Hidden folders and `skip` are not
/// entered, and a match is not searched further (a node_modules inside node_modules is one hit).
pub fn named_dirs(root: &Path, name: &str, max_depth: usize, skip: &[&str]) -> Vec<PathBuf> {
    let mut found = Vec::new();
    fn go(dir: &Path, name: &str, depth: usize, max: usize, skip: &[&str], found: &mut Vec<PathBuf>) {
        if depth > max {
            return;
        }
        let Ok(rd) = fs::read_dir(dir) else { return };
        for e in rd.flatten() {
            let Ok(t) = e.file_type() else { continue };
            if !t.is_dir() {
                continue; // files and links are never entered
            }
            let n = e.file_name().to_string_lossy().into_owned();
            if n == name {
                found.push(e.path());
            } else if !n.starts_with('.') && !skip.contains(&n.as_str()) {
                go(&e.path(), name, depth + 1, max, skip, found);
            }
        }
    }
    go(root, name, 1, max_depth, skip, &mut found);
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("baa walk {name} {}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn size_adds_up_files_in_nested_folders() {
        let d = temp("size");
        fs::create_dir_all(d.join("a/b")).unwrap();
        fs::write(d.join("a/one"), vec![0u8; 100]).unwrap();
        fs::write(d.join("a/b/two"), vec![0u8; 250]).unwrap();
        assert_eq!(size(&d), 350);
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn named_dirs_skip_hidden_and_do_not_descend_into_a_hit() {
        let d = temp("named");
        for p in ["app/node_modules/dep/node_modules", "app/src", ".hidden/node_modules", "AppData/x/node_modules", "deep/a/b/c/d/e/node_modules"] {
            fs::create_dir_all(d.join(p)).unwrap();
        }
        let found = named_dirs(&d, "node_modules", 5, &["AppData"]);
        assert_eq!(found, vec![d.join("app/node_modules")]);
        let _ = fs::remove_dir_all(&d);
    }
}
