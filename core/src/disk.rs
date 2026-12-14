//! Disk cleanup: the Swift `Disk`/`Junk` rules written once, plus the agent-leftover review items.
//! Per-OS differences are only *which folders* hold a cache; the rules are shared.
use crate::model::{DiskScan, Fix, Junk, Space};
use crate::platform::Platform;
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, SystemTime};

pub const MB: u64 = 1_048_576;
const DAY: u64 = 86_400;

pub struct Opts {
    /// Smallest item worth listing (200 MB in the apps).
    pub min_bytes: u64,
    /// Smallest top-level folder shown by `space` (1 GB in the apps).
    pub min_space: u64,
}

impl Default for Opts {
    fn default() -> Self {
        Opts { min_bytes: 200 * MB, min_space: 1_000_000_000 }
    }
}

fn run(program: &str, args: &[&str]) -> Option<String> {
    let out = Command::new(program).args(args).output().ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

/// What `find` printed, even if it exits 1. On a Mac it always does when it walks the home
/// folder: Music, Photos Library and TV are privacy-protected and cannot be read, yet every
/// match elsewhere was still printed. Only for listing; a "nothing found" check stays on `run`,
/// where an error must not read as "nothing changed".
#[cfg_attr(windows, allow(dead_code))]
fn find_paths(args: &[&str]) -> String {
    Command::new("find").args(args).output().map(|o| String::from_utf8_lossy(&o.stdout).into_owned()).unwrap_or_default()
}

/// `du -sk` over the paths that exist; bytes.
pub fn du(paths: &[PathBuf]) -> u64 {
    let existing: Vec<&PathBuf> = paths.iter().filter(|p| p.symlink_metadata().is_ok()).collect();
    if existing.is_empty() {
        return 0;
    }
    #[cfg(windows)]
    return existing.iter().map(|p| crate::walk::size(p)).sum();
    #[cfg(not(windows))]
    {
        let mut cmd = Command::new("du");
        cmd.arg("-sk").args(existing);
        let Ok(out) = cmd.output() else { return 0 };
        // du exits non-zero on unreadable subfolders but still prints sizes, so read stdout regardless.
        String::from_utf8_lossy(&out.stdout)
            .lines()
            .filter_map(|l| l.split('\t').next()?.parse::<u64>().ok())
            .sum::<u64>()
            * 1024
    }
}

fn modified(p: &Path) -> SystemTime {
    p.metadata().and_then(|m| m.modified()).unwrap_or(SystemTime::UNIX_EPOCH)
}

fn older_than(p: &Path, days: u64, now: SystemTime) -> bool {
    now.duration_since(modified(p)).unwrap_or(Duration::ZERO) > Duration::from_secs(days * DAY)
}

fn children(dir: &Path) -> Vec<PathBuf> {
    fs::read_dir(dir)
        .map(|rd| rd.flatten().map(|e| e.path()).filter(|p| !p.file_name().map(|n| n.to_string_lossy().starts_with('.')).unwrap_or(true)).collect())
        .unwrap_or_default()
}

/// True when nothing under `dir` changed in the last `days` days.
fn untouched(dir: &Path, days: u64) -> bool {
    run("find", &[&dir.to_string_lossy(), "-mtime", &format!("-{days}"), "-print", "-quit"]).map(|o| o.trim().is_empty()).unwrap_or(false)
}

/// Newest modification time of anything inside `dir`, not counting git's own bookkeeping.
fn newest_mtime(dir: &Path) -> Option<SystemTime> {
    let mut newest: Option<SystemTime> = None;
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(rd) = fs::read_dir(&d) else { continue };
        for e in rd.flatten() {
            if e.file_name() == ".git" {
                continue;
            }
            let Ok(meta) = e.path().symlink_metadata() else { continue };
            if let Ok(t) = meta.modified() {
                newest = Some(newest.map_or(t, |n| n.max(t)));
            }
            if meta.is_dir() {
                stack.push(e.path());
            }
        }
    }
    newest
}

/// Whole days since `dir` last changed, as far as it can be told.
fn idle_days(dir: &Path, now: SystemTime) -> Option<u64> {
    let newest = newest_mtime(dir).or_else(|| dir.symlink_metadata().ok()?.modified().ok())?;
    Some(now.duration_since(newest).unwrap_or(Duration::ZERO).as_secs() / DAY)
}

/// Days since the item itself (not its contents) last changed.
fn now_idle(p: &Path, now: SystemTime) -> u64 {
    now.duration_since(modified(p)).unwrap_or(Duration::ZERO).as_secs() / DAY
}

/// "12 days", "9 weeks", "5 months": exact enough to tell two stale folders apart.
fn span(days: u64) -> String {
    match days {
        0..=1 => format!("{days} day"),
        2..=59 => format!("{days} days"),
        60..=729 => format!("{} months", days / 30),
        _ => format!("{} years", days / 365),
    }
}

/// "2.3GB (45%)" -> bytes, as `docker system df` prints it.
pub fn parse_size(s: &str) -> f64 {
    let t = s.split(' ').next().unwrap_or("");
    for (unit, mult) in [("TB", 1e12), ("GB", 1e9), ("MB", 1e6), ("kB", 1e3), ("B", 1.0)] {
        if let Some(n) = t.strip_suffix(unit) {
            return n.parse::<f64>().unwrap_or(0.0) * mult;
        }
    }
    0.0
}

/// Short stable id for a path.
fn hash(s: &str) -> String {
    let mut h: u32 = 0x811c9dc5;
    for b in s.bytes() {
        h = (h ^ b as u32).wrapping_mul(16777619);
    }
    format!("{h:08x}")
}

fn which(name: &str, extra: &[&str]) -> Option<String> {
    for dir in std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()).map(|d| d.to_string_lossy().into_owned()).filter(|d| !d.is_empty()).chain(extra.iter().map(|d| d.to_string()))
    {
        // On Windows a tool is `npm.cmd` or `git.exe`, not the bare name.
        let candidates: &[&str] = if cfg!(windows) { &["", ".exe", ".cmd", ".bat"] } else { &[""] };
        for ext in candidates {
            let p = Path::new(&dir).join(format!("{name}{ext}"));
            if crate::platform::is_executable(&p) {
                return Some(p.to_string_lossy().into_owned());
            }
        }
    }
    None
}

pub struct Scanner<'a> {
    pub platform: &'a dyn Platform,
    pub home: PathBuf,
    pub now: SystemTime,
    pub opts: Opts,
    /// Hugging Face models cleaned before; one that comes back means an app needs it.
    pub cleaned_models: HashSet<String>,
}

impl Scanner<'_> {
    fn h(&self, p: &str) -> PathBuf {
        self.home.join(p)
    }

    /// `%LOCALAPPDATA%` on Windows, where most per-user caches live.
    fn local(&self, p: &str) -> PathBuf {
        std::env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap_or_else(|| self.h("AppData/Local")).join(p)
    }

    fn win(&self) -> bool {
        cfg!(windows)
    }

    fn mac(&self) -> bool {
        cfg!(target_os = "macos")
    }

    fn running(&self, name: &str) -> bool {
        self.platform.processes().map(|ps| ps.iter().any(|p| p.name == name)).unwrap_or(false)
    }

    pub fn scan(&self) -> DiskScan {
        let mut out: Vec<Junk> = Vec::new();
        out.extend(self.dev_junk());
        out.extend(self.agent_leftovers());
        // Dev junk biggest first. Review items oldest first, so the ones most likely forgotten lead.
        out.sort_by(|a, b| {
            a.review.cmp(&b.review).then_with(|| {
                if a.review {
                    b.idle_days.cmp(&a.idle_days).then(b.bytes.partial_cmp(&a.bytes).unwrap_or(std::cmp::Ordering::Equal))
                } else {
                    b.bytes.partial_cmp(&a.bytes).unwrap_or(std::cmp::Ordering::Equal)
                }
            })
        });
        let reclaimable = out.iter().filter(|j| !j.review && j.blocked_by.is_none()).map(|j| j.bytes).sum();
        DiskScan { junk: out, reclaimable_bytes: reclaimable }
    }

    /// A trash-the-folders item, listed only when big enough.
    fn add(&self, out: &mut Vec<Junk>, id: &str, icon: &str, title: &str, detail: String, paths: Vec<PathBuf>, blocked: Option<&str>) {
        let paths: Vec<PathBuf> = paths.into_iter().filter(|p| p.symlink_metadata().is_ok()).collect();
        let bytes = du(&paths);
        if bytes < self.opts.min_bytes {
            return;
        }
        out.push(Junk {
            id: id.into(),
            icon: icon.into(),
            title: title.into(),
            detail,
            bytes: bytes as f64,
            fix: Fix::Trash(paths.iter().map(|p| p.to_string_lossy().into_owned()).collect()),
            blocked_by: blocked.map(String::from),
            pingable: true,
            review: false, idle_days: None,
        });
    }

    fn dev_junk(&self) -> Vec<Junk> {
        let mut out = Vec::new();
        let mac = self.mac();
        if mac {
            self.mac_junk(&mut out);
        }

        self.add(&mut out, "gradle", "🐘", "Gradle caches", "re-download on your next Android build".into(),
            vec![self.h(".gradle/caches"), self.h(".gradle/daemon"), self.h(".gradle/wrapper/dists")], None);
        self.add(&mut out, "js", "📦", "npm / yarn / bun caches", "re-download next time you install".into(),
            vec![if self.win() { self.local("npm-cache") } else { self.h(".npm/_cacache") },
                 if mac { self.h("Library/Caches/Yarn") } else if self.win() { self.local("Yarn/Cache") } else { self.h(".cache/yarn") }, self.h(".bun/install/cache")], None);
        self.add(&mut out, "python", "🐍", "pip / uv caches", "re-download next time you install".into(),
            if self.win() { vec![self.local("pip/Cache"), self.local("uv/cache")] } else { vec![if mac { self.h("Library/Caches/pip") } else { self.h(".cache/pip") }, self.h(".cache/uv")] }, None);
        let c = |name: &str| if mac { self.h(&format!("Library/Caches/{name}")) } else if self.win() { self.local(name) } else { self.h(&format!(".cache/{name}")) };
        self.add(&mut out, "brew", "🍺", "Homebrew / CocoaPods / SwiftPM caches", "old downloads".into(),
            vec![c("Homebrew"), c("CocoaPods"), c("org.swift.swiftpm")], None);
        self.add(&mut out, "test-browsers", "🧪", "Test browsers (Playwright / Puppeteer)", "reinstall with npx playwright install".into(),
            vec![c("ms-playwright"), self.h(".cache/puppeteer")], None);

        // Models: only ones not opened in 2 weeks. One that returns after a clean is needed by an app, so leave it.
        let models: Vec<PathBuf> = children(&self.h(".cache/huggingface/hub"))
            .into_iter()
            .filter(|m| {
                let name = m.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                name.starts_with("models--")
                    && !self.cleaned_models.contains(&name)
                    && run("find", &[&m.to_string_lossy(), "-type", "f", "-atime", "-14", "-print", "-quit"]).map(|o| o.trim().is_empty()).unwrap_or(false)
            })
            .collect();
        let names: Vec<String> = models.iter().take(2).map(|m| m.file_name().unwrap().to_string_lossy().rsplit("--").next().unwrap_or("").to_string()).collect();
        let before = out.len();
        self.add(&mut out, "hf", "🤗", "Unused Hugging Face models", format!("{} not opened in 2+ weeks · {}", models.len(), names.join(", ")), models, None);
        if out.len() > before {
            out.last_mut().unwrap().pingable = false;
        }

        // Installers sitting in Downloads for over a week.
        let exts: &[&str] = if mac { &["dmg", "pkg", "iso"] } else if self.win() { &["exe", "msi", "iso"] } else { &["iso", "deb", "rpm", "appimage"] };
        let installers: Vec<PathBuf> = children(&self.h("Downloads"))
            .into_iter()
            .filter(|p| {
                p.extension().map(|e| exts.contains(&e.to_string_lossy().to_lowercase().as_str())).unwrap_or(false) && older_than(p, 7, self.now)
            })
            .collect();
        let kinds = if mac { ".dmg / .pkg" } else if self.win() { ".exe / .msi / .iso" } else { ".deb / .AppImage / .iso" };
        self.add(&mut out, "installers", "💿", "Old installers in Downloads", format!("{} {kinds} files, older than a week", installers.len()), installers, None);

        // node_modules, and Rust build output, in projects nobody has touched in a month.
        let nm = self.project_dirs("node_modules", None);
        self.add(&mut out, "node-modules", "📦", "Old node_modules", format!("{} projects untouched for 30+ days · npm install brings them back", nm.len()), nm, None);
        let targets = self.project_dirs("target", Some("Cargo.toml"));
        self.add(&mut out, "rust-target", "🦀", "Old Rust build output", format!("{} projects untouched for 30+ days · cargo build brings them back", targets.len()), targets, None);

        // Docker: whatever it says is reclaimable.
        if let Some(cli) = which("docker", &["/usr/local/bin", "/opt/homebrew/bin", "/Applications/Docker.app/Contents/Resources/bin"]) {
            if let Some(text) = run(&cli, &["system", "df", "--format", "{{.Reclaimable}}"]) {
                let bytes: f64 = text.lines().map(parse_size).sum();
                if bytes >= self.opts.min_bytes as f64 {
                    out.push(Junk {
                        id: "docker".into(), icon: "🐳".into(), title: "Docker leftovers".into(),
                        detail: "stopped containers, unused images, build cache".into(), bytes,
                        fix: Fix::Run(cli, vec!["system".into(), "prune".into(), "-f".into()]),
                        blocked_by: None, pingable: true, review: false, idle_days: None,
                    });
                }
            }
        }

        if !mac && which("flatpak", &[]).is_some() {
            // `--assumeno` lists what would go without removing anything (and exits non-zero).
            let listing = Command::new("flatpak").args(["uninstall", "--unused", "--assumeno"]).output().ok()
                .map(|o| String::from_utf8_lossy(&o.stdout).into_owned()).unwrap_or_default();
            let unused = listing.lines().filter(|l| l.trim_start().chars().next().map(|c| c.is_ascii_digit()).unwrap_or(false)).count();
            if unused > 0 {
                out.push(Junk {
                    id: "flatpak-unused".into(), icon: "📦".into(), title: "Unused Flatpak runtimes".into(),
                    detail: format!("{unused} runtimes no app needs · reinstalled automatically if one does"), bytes: 0.0,
                    fix: Fix::Run("flatpak".into(), vec!["uninstall".into(), "--unused".into(), "-y".into()]),
                    blocked_by: None, pingable: false, review: false, idle_days: None,
                });
            }
        }
        out
    }

    /// Folders called `name` (with `marker` next to them if given) inside projects untouched for 30 days.
    fn project_dirs(&self, name: &str, marker: Option<&str>) -> Vec<PathBuf> {
        #[cfg(windows)]
        let found: Vec<PathBuf> = crate::walk::named_dirs(&self.home, name, 5, &["AppData"]);
        #[cfg(not(windows))]
        let found: Vec<PathBuf> = {
            let lib = self.h("Library");
            find_paths(&[&self.home.to_string_lossy(), "-maxdepth", "5", "(", "-path", &lib.to_string_lossy(), "-o", "-name", ".*", ")", "-prune",
                "-o", "-type", "d", "-name", name, "-print", "-prune"]).lines().map(PathBuf::from).collect()
        };
        found.into_iter().filter(|dir| {
            let project = dir.parent().unwrap_or(dir);
            if let Some(m) = marker {
                if !project.join(m).exists() {
                    return false;
                }
            }
            let newest = std::iter::once(project.to_path_buf())
                .chain(children(project).into_iter().filter(|c| c.file_name().map(|n| n != name).unwrap_or(true)))
                .map(|p| modified(&p))
                .max()
                .unwrap_or(SystemTime::UNIX_EPOCH);
            self.now.duration_since(newest).unwrap_or(Duration::ZERO) > Duration::from_secs(30 * DAY)
        }).collect()
    }

    // ---- macOS only: Xcode and the simulators -------------------------------------------------

    fn mac_junk(&self, out: &mut Vec<Junk>) {
        let blocked = self.running("Xcode").then_some("quit Xcode first");
        self.add(out, "xcode-build", "🔨", "Xcode build files", "DerivedData · rebuilds on your next build".into(),
            vec![self.h("Library/Developer/Xcode/DerivedData")], blocked);

        // Device support: keep the newest version for each device model.
        let mut old: Vec<PathBuf> = Vec::new();
        for os in ["iOS", "watchOS", "tvOS", "visionOS"] {
            let mut by_model: std::collections::BTreeMap<String, Vec<PathBuf>> = Default::default();
            for d in children(&self.h(&format!("Library/Developer/Xcode/{os} DeviceSupport"))) {
                let model = d.file_name().unwrap().to_string_lossy().split(' ').next().unwrap_or("").to_string();
                by_model.entry(model).or_default().push(d);
            }
            for (_, mut dirs) in by_model {
                dirs.sort_by_key(|d| std::cmp::Reverse(modified(d)));
                old.extend(dirs.into_iter().skip(1));
            }
        }
        self.add(out, "device-support", "📲", "Old iOS device support", "versions your phone isn't on anymore · Xcode re-adds them if needed".into(), old, blocked);

        // Simulator runtimes: keep the newest per platform.
        if let Some(text) = run("/usr/bin/xcrun", &["simctl", "runtime", "list", "-j"]) {
            if let Ok(serde_json::Value::Object(all)) = serde_json::from_str::<serde_json::Value>(&text) {
                let mut by_platform: std::collections::BTreeMap<String, Vec<(String, String, f64)>> = Default::default();
                for (id, v) in all {
                    let platform = v["platformIdentifier"].as_str().unwrap_or("").to_string();
                    let version = v["version"].as_str().unwrap_or("").to_string();
                    by_platform.entry(platform).or_default().push((id, version, v["sizeBytes"].as_f64().unwrap_or(0.0)));
                }
                let mut stale: Vec<(String, String, f64)> = Vec::new();
                for (_, mut group) in by_platform {
                    group.sort_by(|a, b| version_cmp(&b.1, &a.1));
                    stale.extend(group.into_iter().skip(1));
                }
                let bytes: f64 = stale.iter().map(|s| s.2).sum();
                if bytes >= self.opts.min_bytes as f64 {
                    let mut versions: Vec<String> = stale.iter().map(|s| format!("iOS {}", s.1)).collect();
                    versions.sort();
                    out.push(Junk {
                        id: "sim-runtimes".into(), icon: "📱".into(), title: "Old simulator versions".into(),
                        detail: format!("{} · keeps your newest one", versions.join(", ")), bytes,
                        // One shell line, so every stale runtime is deleted by a single fix.
                        fix: Fix::Run("/bin/sh".into(), vec!["-c".into(), stale.iter().map(|s| format!("/usr/bin/xcrun simctl runtime delete '{}'", s.0.replace('\'', ""))).collect::<Vec<_>>().join(" ; ")]),
                        blocked_by: blocked.map(String::from), pingable: true, review: false, idle_days: None,
                    });
                }
            }
        }
        self.add(out, "sim-caches", "📱", "Simulator caches", "rebuild automatically".into(), vec![self.h("Library/Developer/CoreSimulator/Caches")], None);
    }

    // ---- what AI agents leave behind ----------------------------------------------------------

    /// One review item per finding. Never offered when something changed in the last days, a process
    /// is working inside it, or git has commits that exist nowhere else.
    pub fn agent_leftovers(&self) -> Vec<Junk> {
        let mut out = Vec::new();
        let busy: Vec<String> = {
            let pids: Vec<u32> = self.platform.processes().map(|ps| ps.iter().map(|p| p.pid).collect()).unwrap_or_default();
            self.platform.working_dirs(&pids).into_values().collect()
        };
        // Compare resolved paths: /var and /private/var are one folder on a Mac.
        let resolve = |p: &Path| p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
        let busy: Vec<PathBuf> = busy.iter().map(|cwd| resolve(Path::new(cwd))).collect();
        let in_use = |p: &Path| {
            let p = resolve(p);
            busy.iter().any(|cwd| cwd.starts_with(&p))
        };

        // Git worktrees that live under ~/worktrees or a repo's .claude/worktrees.
        let mut repos: Vec<PathBuf> = children(&self.h("Documents")).into_iter().filter(|r| r.join(".git").exists()).collect();
        repos.extend(children(&self.h("worktrees")).into_iter().flat_map(|d| children(&d)).filter(|r| r.join(".git").is_dir()));
        let worktrees_root = self.h("worktrees").canonicalize().unwrap_or_else(|_| self.h("worktrees"));
        let mut seen: HashSet<PathBuf> = HashSet::new();
        for repo in repos {
            let Some(list) = run("git", &["-C", &repo.to_string_lossy(), "worktree", "list", "--porcelain"]) else { continue };
            let mut path: Option<PathBuf> = None;
            let mut branch = String::new();
            for line in list.lines().chain(std::iter::once("")) {
                if let Some(p) = line.strip_prefix("worktree ") {
                    path = Some(PathBuf::from(p));
                    branch.clear();
                } else if let Some(b) = line.strip_prefix("branch ") {
                    branch = b.trim_start_matches("refs/heads/").to_string();
                } else if line.is_empty() {
                    if let Some(wt) = path.take() {
                        if wt == repo || !seen.insert(wt.clone()) {
                            continue;
                        }
                        // git prints resolved paths (/private/var/… on a Mac), so compare against the resolved home.
                        let managed = wt.starts_with(&worktrees_root) || wt.components().any(|c| c.as_os_str() == ".claude") && wt.to_string_lossy().replace('\\', "/").contains("/.claude/worktrees/");
                        if !managed || in_use(&wt) || !untouched(&wt, 3) {
                            continue;
                        }
                        let w = wt.to_string_lossy().into_owned();
                        let clean = run("git", &["-C", &w, "status", "--porcelain"]).map(|s| s.trim().is_empty()).unwrap_or(false);
                        let pushed = run("git", &["-C", &w, "branch", "-r", "--contains", "HEAD"]).map(|s| !s.trim().is_empty()).unwrap_or(false);
                        if !clean || !pushed {
                            continue;
                        }
                        let bytes = du(&[wt.clone()]);
                        if bytes < self.opts.min_bytes / 10 {
                            continue;
                        }
                        let name = repo.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                        let idle = idle_days(&wt, self.now).unwrap_or(3);
                        out.push(Junk {
                            id: format!("leftover-{}", hash(&w)), icon: "🌿".into(), title: format!("Worktree of {name}"),
                            detail: format!("{} idle · {} · {} · clean and pushed", span(idle),
                                wt.file_name().unwrap().to_string_lossy(), if branch.is_empty() { "detached".to_string() } else { branch.clone() }),
                            bytes: bytes as f64,
                            fix: Fix::Run("git".into(), vec!["-C".into(), repo.to_string_lossy().into_owned(), "worktree".into(), "remove".into(), w]),
                            blocked_by: None, pingable: false, review: true, idle_days: Some(idle),
                        });
                    }
                }
            }
        }

        // Scratch folders of agent sessions.
        if let Ok(rd) = fs::read_dir(if self.win() { std::env::temp_dir() } else { PathBuf::from("/tmp") }) {
            for e in rd.flatten() {
                let p = e.path();
                let name = e.file_name().to_string_lossy().into_owned();
                if !name.starts_with("claude-") || !p.is_dir() || in_use(&p) || !untouched(&p, 2) {
                    continue;
                }
                if !owned_by_me(&p) {
                    continue;
                }
                let bytes = du(&[p.clone()]);
                if bytes < self.opts.min_bytes / 10 {
                    continue;
                }
                let idle = idle_days(&p, self.now).unwrap_or(2);
                out.push(Junk {
                    id: format!("leftover-{}", hash(&p.to_string_lossy())), icon: "🗂".into(), title: format!("Agent scratch folder {name}"),
                    detail: format!("in {} · {} idle", if self.win() { "Temp" } else { "/tmp" }, span(idle)), bytes: bytes as f64,
                    fix: Fix::Trash(vec![p.to_string_lossy().into_owned()]), blocked_by: None, pingable: false, review: true, idle_days: Some(idle),
                });
            }
        }

        // Old shell snapshots Claude Code leaves in ~/.claude.
        let snaps: Vec<PathBuf> = children(&self.h(".claude/shell-snapshots")).into_iter().filter(|p| older_than(p, 7, self.now)).collect();
        let bytes = du(&snaps);
        if bytes >= self.opts.min_bytes / 40 && !snaps.is_empty() {
            out.push(Junk {
                id: "leftover-shell-snapshots".into(), icon: "🐚".into(), title: "Old Claude shell snapshots".into(),
                detail: format!("{} files in ~/.claude, older than a week", snaps.len()), bytes: bytes as f64,
                fix: Fix::Trash(snaps.iter().map(|p| p.to_string_lossy().into_owned()).collect()), blocked_by: None, pingable: false, review: true, idle_days: None,
            });
        }

        // Big things sitting in Downloads that you have not opened for a while.
        for p in children(&self.h("Downloads")) {
            if !older_than(&p, 14, self.now) || in_use(&p) {
                continue;
            }
            let ext = p.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
            if ["dmg", "pkg", "iso", "deb", "rpm", "appimage"].contains(&ext.as_str()) {
                continue; // the installers item covers these
            }
            let bytes = du(&[p.clone()]);
            if bytes < self.opts.min_bytes * 5 / 2 {
                continue;
            }
            let name = p.file_name().unwrap().to_string_lossy().into_owned();
            let idle = now_idle(&p, self.now);
            out.push(Junk {
                id: format!("leftover-{}", hash(&p.to_string_lossy())), icon: "⬇️".into(), title: format!("Big item in Downloads: {name}"),
                detail: format!("{} since you touched it · check it before it goes", span(idle)), bytes: bytes as f64,
                fix: Fix::Trash(vec![p.to_string_lossy().into_owned()]), blocked_by: None, pingable: false, review: true, idle_days: Some(idle),
            });
        }
        out
    }

    /// Biggest folders in the home directory, with the cache-like containers split into their children.
    pub fn space(&self) -> Vec<Space> {
        let containers: &[&str] = if self.mac() { &["Library"] } else if self.win() { &["AppData/Local", "AppData/Roaming"] } else { &[".cache", ".local/share"] };
        let skip_top: Vec<&str> = if self.mac() { vec!["Library", ".Trash"] } else if self.win() { vec!["AppData"] } else { vec![".local"] };
        let mut dirs: Vec<PathBuf> = Vec::new();
        if let Ok(rd) = fs::read_dir(&self.home) {
            for e in rd.flatten() {
                let name = e.file_name().to_string_lossy().into_owned();
                if skip_top.contains(&name.as_str()) || (!self.mac() && name == ".cache") || !e.path().is_dir() {
                    continue;
                }
                dirs.push(e.path());
            }
        }
        for c in containers {
            dirs.extend(fs::read_dir(self.h(c)).map(|rd| rd.flatten().map(|e| e.path()).collect::<Vec<_>>()).unwrap_or_default());
        }
        if self.mac() {
            dirs.push(self.h(".Trash"));
        }
        dirs.retain(|d| d.is_dir());
        let mut out = Vec::new();
        if dirs.is_empty() {
            return out;
        }
        #[cfg(windows)]
        for d in &dirs {
            let bytes = crate::walk::size(d);
            if bytes >= self.opts.min_space {
                out.push(Space { path: d.display().to_string(), bytes: bytes as f64 });
            }
        }
        #[cfg(not(windows))]
        {
            let mut cmd = Command::new("du");
            cmd.arg("-skx").args(&dirs);
            if let Ok(o) = cmd.output() {
                for l in String::from_utf8_lossy(&o.stdout).lines() {
                    let mut f = l.splitn(2, '\t');
                    if let (Some(kb), Some(path)) = (f.next().and_then(|k| k.parse::<u64>().ok()), f.next()) {
                        if kb * 1024 >= self.opts.min_space {
                            out.push(Space { path: path.to_string(), bytes: (kb * 1024) as f64 });
                        }
                    }
                }
            }
        }
        out.sort_by(|a, b| b.bytes.partial_cmp(&a.bytes).unwrap_or(std::cmp::Ordering::Equal));
        out
    }
}

fn owned_by_me(p: &Path) -> bool {
    crate::platform::owned_by_me(p)
}

/// Compare dotted versions numerically: "17.10" > "17.2".
fn version_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    let parts = |s: &str| s.split('.').map(|n| n.parse::<u64>().unwrap_or(0)).collect::<Vec<_>>();
    parts(a).cmp(&parts(b))
}

/// Where the list of cleaned Hugging Face models is kept.
pub fn state_file(home: &Path) -> PathBuf {
    home.join(".config/baa/cleaned-models.json")
}

pub fn load_cleaned(home: &Path) -> HashSet<String> {
    fs::read_to_string(state_file(home)).ok().and_then(|t| serde_json::from_str::<Vec<String>>(&t).ok()).unwrap_or_default().into_iter().collect()
}

fn remember_cleaned(home: &Path, names: &[String]) {
    let mut all = load_cleaned(home);
    all.extend(names.iter().cloned());
    let mut list: Vec<String> = all.into_iter().collect();
    list.sort();
    let file = state_file(home);
    if let Some(dir) = file.parent() {
        let _ = fs::create_dir_all(dir);
    }
    let _ = fs::write(file, serde_json::to_string(&list).unwrap_or_default());
}

/// Carry out one junk item. Trashes what exists, skips what vanished, and remembers cleaned models.
pub fn clean(platform: &dyn Platform, home: &Path, junk: &Junk) -> std::io::Result<()> {
    if let Some(reason) = &junk.blocked_by {
        return Err(std::io::Error::other(format!("{}: {reason}", junk.title)));
    }
    if let Fix::Trash(paths) = &junk.fix {
        let mut failures = Vec::new();
        let mut done = Vec::new();
        for p in paths {
            match crate::trash::trash(home, Path::new(p)) {
                Ok(_) => done.push(Path::new(p).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => failures.push(format!("{p}: {e}")),
            }
        }
        if junk.id == "hf" {
            remember_cleaned(home, &done);
        }
        if !failures.is_empty() {
            return Err(std::io::Error::other(failures.join("; ")));
        }
        return Ok(());
    }
    crate::apply::apply(platform, &junk.fix, std::process::id(), Duration::from_secs(4))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Memory, Process};
    use std::collections::HashMap;
    use std::io;

    struct Quiet(Vec<Process>);
    impl Platform for Quiet {
        fn name(&self) -> &'static str { "test" }
        fn memory(&self) -> io::Result<Memory> { unimplemented!() }
        fn processes(&self) -> io::Result<Vec<Process>> { Ok(self.0.clone()) }
        fn listening_ports(&self) -> HashMap<u32, Vec<u16>> { HashMap::new() }
        fn working_dirs(&self, _: &[u32]) -> HashMap<u32, String> { HashMap::new() }
        fn service_managed(&self, _: &[Process]) -> HashSet<u32> { HashSet::new() }
        fn orphan_adopters(&self, _: &[Process]) -> HashSet<u32> { HashSet::new() }
        fn is_system_process(&self, _: &Process) -> bool { false }
        fn quit_app(&self, _: &str) -> io::Result<()> { Ok(()) }
    }

    fn home(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("baa disk {name} {}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    fn scanner<'a>(p: &'a Quiet, home: &Path) -> Scanner<'a> {
        Scanner { platform: p, home: home.to_path_buf(), now: SystemTime::now(), opts: Opts { min_bytes: 1024, min_space: 1024 }, cleaned_models: HashSet::new() }
    }

    fn fill(dir: &Path, kb: usize) {
        fs::create_dir_all(dir).unwrap();
        fs::write(dir.join("blob"), vec![1u8; kb * 1024]).unwrap();
    }

    fn age(path: &Path, days: u64) {
        let t = SystemTime::now() - Duration::from_secs(days * DAY);
        let f = fs::File::open(path).unwrap();
        f.set_modified(t).unwrap();
    }

    #[test]
    fn parses_docker_sizes() {
        assert_eq!(parse_size("2.5GB (45%)"), 2.5e9);
        assert_eq!(parse_size("300MB"), 3e8);
        assert_eq!(parse_size("0B"), 0.0);
        assert_eq!(parse_size("nonsense"), 0.0);
    }

    #[test]
    fn versions_compare_numerically() {
        assert_eq!(version_cmp("17.10", "17.2"), std::cmp::Ordering::Greater);
    }

    #[test]
    fn caches_over_the_threshold_are_listed_and_small_ones_are_not() {
        let h = home("caches");
        fill(&h.join(".gradle/caches"), 64);
        fill(&h.join(".npm/_cacache"), 1);
        let p = Quiet(vec![]);
        let s = Scanner { opts: Opts { min_bytes: 32 * 1024, min_space: 0 }, ..scanner(&p, &h) }.scan();
        let ids: Vec<&str> = s.junk.iter().map(|j| j.id.as_str()).collect();
        assert!(ids.contains(&"gradle"), "{ids:?}");
        assert!(!ids.contains(&"js"), "{ids:?}");
        let g = s.junk.iter().find(|j| j.id == "gradle").unwrap();
        assert!(g.pingable && !g.review && g.blocked_by.is_none());
        let _ = fs::remove_dir_all(&h);
    }

    #[test]
    fn old_installers_are_listed_and_new_ones_kept() {
        let h = home("installers");
        let dl = h.join("Downloads");
        fs::create_dir_all(&dl).unwrap();
        let ext = if cfg!(target_os = "macos") { "dmg" } else { "deb" };
        for (name, days) in [(format!("old.{ext}"), 10), (format!("new.{ext}"), 1)] {
            fs::write(dl.join(&name), vec![1u8; 64 * 1024]).unwrap();
            age(&dl.join(&name), days);
        }
        let p = Quiet(vec![]);
        let s = scanner(&p, &h).scan();
        let inst = s.junk.iter().find(|j| j.id == "installers").expect("installers listed");
        assert_eq!(inst.fix, Fix::Trash(vec![dl.join(format!("old.{ext}")).to_string_lossy().into_owned()]));
        let _ = fs::remove_dir_all(&h);
    }

    #[test]
    #[cfg(unix)]
    fn node_modules_are_found_even_when_a_folder_cannot_be_read() {
        use std::os::unix::fs::PermissionsExt;
        let h = home("nm-locked");
        let stale = h.join("code/stale");
        fill(&stale.join("node_modules/x"), 64);
        fs::write(stale.join("package.json"), "{}").unwrap();
        for entry in [stale.join("package.json"), stale.join("node_modules"), stale.clone(), stale.join("node_modules/x/blob")] {
            age(&entry, 60);
        }
        // Like ~/Music on a Mac: find cannot enter it and exits 1.
        let locked = h.join("Music");
        fs::create_dir_all(locked.join("inside")).unwrap();
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
        let p = Quiet(vec![]);
        let s = scanner(&p, &h).scan();
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
        let _ = fs::remove_dir_all(&h);
        assert!(s.junk.iter().any(|j| j.id == "node-modules"), "listed despite the unreadable folder");
    }

    #[test]
    fn node_modules_in_a_fresh_project_is_kept_and_in_an_old_one_listed() {
        let h = home("nm");
        for name in ["fresh", "stale"] {
            fill(&h.join(format!("code/{name}/node_modules/x")), 64);
            fs::write(h.join(format!("code/{name}/package.json")), "{}").unwrap();
        }
        let stale = h.join("code/stale");
        for entry in [stale.join("package.json"), stale.join("node_modules"), stale.clone(), h.join("code/stale/node_modules/x/blob")] {
            age(&entry, 60);
        }
        let p = Quiet(vec![]);
        let s = scanner(&p, &h).scan();
        let nm = s.junk.iter().find(|j| j.id == "node-modules").expect("listed");
        match &nm.fix {
            Fix::Trash(paths) => assert_eq!(paths, &vec![stale.join("node_modules").to_string_lossy().into_owned()]),
            other => panic!("{other:?}"),
        }
        let _ = fs::remove_dir_all(&h);
    }

    #[test]
    fn leftover_items_are_review_only_and_not_in_the_reclaimable_total() {
        let h = home("leftovers");
        let snaps = h.join(".claude/shell-snapshots");
        fs::create_dir_all(&snaps).unwrap();
        fs::write(snaps.join("old.sh"), vec![1u8; 64 * 1024]).unwrap();
        age(&snaps.join("old.sh"), 20);
        fs::write(snaps.join("new.sh"), vec![1u8; 64 * 1024]).unwrap();
        let p = Quiet(vec![]);
        let s = scanner(&p, &h).scan();
        let item = s.junk.iter().find(|j| j.id == "leftover-shell-snapshots").expect("listed");
        assert!(item.review && !item.pingable);
        assert_eq!(item.fix, Fix::Trash(vec![snaps.join("old.sh").to_string_lossy().into_owned()]));
        // The total counts only what `clean all` would clear. (Docker, if installed here, adds to it.)
        let expected: f64 = s.junk.iter().filter(|j| !j.review).map(|j| j.bytes).sum();
        assert_eq!(s.reclaimable_bytes, expected);
        assert!(s.junk.iter().filter(|j| j.review).all(|j| j.bytes > 0.0));
        let _ = fs::remove_dir_all(&h);
    }

    fn git(dir: &Path, args: &[&str]) {
        let ok = Command::new("git").arg("-C").arg(dir).args(["-c", "user.name=t", "-c", "user.email=t@t"]).args(args).status().unwrap().success();
        assert!(ok, "git {args:?}");
    }

    /// A repo under ~/Documents with a remote and one worktree in ~/worktrees.
    fn repo_with_worktree(h: &Path, pushed: bool) -> PathBuf {
        let remote = h.join("remote.git");
        fs::create_dir_all(&remote).unwrap();
        git(&remote, &["init", "-q", "--bare"]);
        let repo = h.join("Documents/proj");
        fs::create_dir_all(&repo).unwrap();
        git(&repo, &["init", "-q", "-b", "main"]);
        fs::write(repo.join("f"), "1").unwrap();
        git(&repo, &["add", "."]);
        git(&repo, &["commit", "-q", "-m", "one"]);
        git(&repo, &["remote", "add", "origin", remote.to_str().unwrap()]);
        git(&repo, &["push", "-q", "origin", "main"]);
        let wt = h.join("worktrees/proj/task");
        fs::create_dir_all(wt.parent().unwrap()).unwrap();
        git(&repo, &["worktree", "add", "-q", "-b", "task", wt.to_str().unwrap()]);
        fill(&wt.join("big"), 64);
        git(&wt, &["add", "-A"]);
        git(&wt, &["commit", "-q", "-m", "work"]);
        if pushed {
            git(&wt, &["push", "-q", "origin", "task"]);
        }
        for e in [wt.clone(), wt.join("f"), wt.join("big"), wt.join("big/blob"), wt.join(".git")] {
            age(&e, 10);
        }
        wt
    }

    #[test]
    fn a_pushed_clean_stale_worktree_is_offered_with_a_plain_git_remove() {
        let h = home("wt-ok");
        let wt = repo_with_worktree(&h, true);
        let p = Quiet(vec![]);
        let s = Scanner { opts: Opts { min_bytes: 1024, min_space: 0 }, ..scanner(&p, &h) }.agent_leftovers();
        let item = s.iter().find(|j| j.title.starts_with("Worktree of proj")).expect("offered");
        assert!(item.review);
        match &item.fix {
            Fix::Run(prog, args) => {
                assert_eq!(prog, "git");
                assert!(args.contains(&"remove".to_string()) && !args.iter().any(|a| a.contains("force") || a == "-f"), "{args:?}");
                assert_eq!(Path::new(args.last().unwrap()), wt.canonicalize().unwrap());
            }
            other => panic!("{other:?}"),
        }
        let _ = fs::remove_dir_all(&h);
    }

    #[test]
    fn a_worktree_with_unpushed_commits_is_never_offered() {
        let h = home("wt-unpushed");
        repo_with_worktree(&h, false);
        let p = Quiet(vec![]);
        let s = Scanner { opts: Opts { min_bytes: 1024, min_space: 0 }, ..scanner(&p, &h) }.agent_leftovers();
        assert!(s.iter().all(|j| !j.title.starts_with("Worktree")), "{s:?}");
        let _ = fs::remove_dir_all(&h);
    }

    #[test]
    fn a_worktree_with_uncommitted_changes_is_never_offered() {
        let h = home("wt-dirty");
        let wt = repo_with_worktree(&h, true);
        fs::write(wt.join("scratch"), "x").unwrap();
        age(&wt.join("scratch"), 10);
        age(&wt, 10);
        let p = Quiet(vec![]);
        let s = Scanner { opts: Opts { min_bytes: 1024, min_space: 0 }, ..scanner(&p, &h) }.agent_leftovers();
        assert!(s.iter().all(|j| !j.title.starts_with("Worktree")), "{s:?}");
        let _ = fs::remove_dir_all(&h);
    }

    struct InDir(String);
    impl Platform for InDir {
        fn name(&self) -> &'static str { "test" }
        fn memory(&self) -> io::Result<Memory> { unimplemented!() }
        fn processes(&self) -> io::Result<Vec<Process>> {
            Ok(vec![Process { pid: 77, ppid: 1, uid: 0, rss_bytes: 0, elapsed_secs: 1, name: "zsh".into(), exe: "".into(), command: "".into(), mem_bytes: 0, cpu_secs: 0.0, cpu_percent: 0.0 }])
        }
        fn listening_ports(&self) -> HashMap<u32, Vec<u16>> { HashMap::new() }
        fn working_dirs(&self, _: &[u32]) -> HashMap<u32, String> { HashMap::from([(77, self.0.clone())]) }
        fn service_managed(&self, _: &[Process]) -> HashSet<u32> { HashSet::new() }
        fn orphan_adopters(&self, _: &[Process]) -> HashSet<u32> { HashSet::new() }
        fn is_system_process(&self, _: &Process) -> bool { false }
        fn quit_app(&self, _: &str) -> io::Result<()> { Ok(()) }
    }

    #[test]
    fn a_worktree_a_process_is_working_in_is_never_offered() {
        let h = home("wt-busy");
        let wt = repo_with_worktree(&h, true);
        // Given the unresolved path (/var/… rather than /private/var/… on a Mac) on purpose.
        let p = InDir(wt.to_string_lossy().into_owned());
        let s = Scanner { platform: &p, home: h.clone(), now: SystemTime::now(), opts: Opts { min_bytes: 1024, min_space: 0 }, cleaned_models: HashSet::new() }.agent_leftovers();
        assert!(s.iter().all(|j| !j.title.starts_with("Worktree")), "{s:?}");
        let _ = fs::remove_dir_all(&h);
    }

    #[test]
    fn clean_trashes_the_listed_paths_and_remembers_hugging_face_models() {
        let h = home("clean");
        let model = h.join(".cache/huggingface/hub/models--a--b");
        fill(&model, 8);
        let junk = Junk { id: "hf".into(), icon: "".into(), title: "hf".into(), detail: "".into(), bytes: 0.0,
            fix: Fix::Trash(vec![model.to_string_lossy().into_owned(), h.join("already-gone").to_string_lossy().into_owned()]), blocked_by: None, pingable: false, review: false, idle_days: None };
        clean(&Quiet(vec![]), &h, &junk).unwrap();
        assert!(!model.exists());
        assert!(load_cleaned(&h).contains("models--a--b"));
        // A model that returns is left alone from then on.
        fill(&model, 8);
        let p = Quiet(vec![]);
        let mut sc = scanner(&p, &h);
        sc.cleaned_models = load_cleaned(&h);
        assert!(sc.scan().junk.iter().all(|j| j.id != "hf"));
        let _ = fs::remove_dir_all(&h);
    }

    #[test]
    fn a_blocked_item_is_not_cleaned() {
        let h = home("blocked");
        let dir = h.join("x");
        fill(&dir, 1);
        let junk = Junk { id: "xcode-build".into(), icon: "".into(), title: "Xcode build files".into(), detail: "".into(), bytes: 0.0,
            fix: Fix::Trash(vec![dir.to_string_lossy().into_owned()]), blocked_by: Some("quit Xcode first".into()), pingable: true, review: false, idle_days: None };
        assert!(clean(&Quiet(vec![]), &h, &junk).is_err());
        assert!(dir.exists());
        let _ = fs::remove_dir_all(&h);
    }

    #[test]
    fn space_lists_big_folders_and_splits_the_cache_container() {
        let h = home("space");
        fill(&h.join("Videos"), 64);
        fill(&h.join(".cache/thing"), 64);
        fill(&h.join("tiny"), 0);
        let p = Quiet(vec![]);
        let s = Scanner { opts: Opts { min_bytes: 0, min_space: 32 * 1024 }, ..scanner(&p, &h) }.space();
        let paths: Vec<&str> = s.iter().map(|x| x.path.as_str()).collect();
        assert!(paths.iter().any(|x| x.ends_with("/Videos")), "{paths:?}");
        if cfg!(target_os = "linux") {
            assert!(paths.iter().any(|x| x.ends_with("/.cache/thing")), "{paths:?}");
            assert!(!paths.iter().any(|x| x.ends_with("/.cache")), "{paths:?}");
        }
        assert!(!paths.iter().any(|x| x.ends_with("/tiny")));
        let _ = fs::remove_dir_all(&h);
    }
}
