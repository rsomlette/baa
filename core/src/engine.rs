//! Leftover detection: the rules from the Swift `Engine`, written once for every platform.
//! All OS differences come in through `Platform`.
use crate::model::{AppUsage, Finding, Fix, Kind, Process, Scan};
use crate::platform::Platform;
use std::collections::{HashMap, HashSet};

const MB: f64 = 1_048_576.0;
const AGENTS: [&str; 2] = ["Claude Code", "Codex"];
const RUNTIMES: [&str; 9] =
    ["Node", "Python", "Bun", "Deno", "Ruby", "Java", "Headless browser", "Gradle", "Kotlin daemon"];
const SERVER_RUNTIMES: [&str; 5] = ["Node", "Python", "Bun", "Deno", "Ruby"];
const SHELLS: [&str; 10] = ["zsh", "-zsh", "bash", "-bash", "sh", "fish", "-fish", "login", "tmux", "screen"];

// ---- naming ------------------------------------------------------------------------------

fn base(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

fn is_headless(exe: &str, cmd: &str) -> bool {
    ["ms-playwright", "puppeteer", "chrome-headless-shell", "Chrome for Testing"].iter().any(|k| exe.contains(k))
        || (cmd.contains("--headless") && (exe.contains("Chrom") || exe.contains("chrom")))
}

/// Outermost `.app` in the path, so every "Google Chrome Helper" rolls up into "Google Chrome".
fn app_name(exe: &str) -> Option<String> {
    let end = exe.find(".app/")?;
    exe[..end].rsplit('/').next().map(str::to_string)
}

pub fn label(exe: &str, cmd: &str) -> String {
    let b = base(exe);
    if cmd.contains("GradleDaemon") {
        return "Gradle".into();
    }
    if cmd.contains("KotlinCompileDaemon") || cmd.contains("kotlin-daemon") {
        return "Kotlin daemon".into();
    }
    if b.starts_with("qemu-system") || b == "emulator" {
        return "Android emulator".into();
    }
    if exe.contains("launchd_sim")
        || exe.contains("/CoreSimulator/Devices/")
        || exe.contains("Simulator.app/Contents/MacOS/Simulator")
    {
        return "iOS Simulator".into();
    }
    if is_headless(exe, cmd) {
        return "Headless browser".into();
    }
    if b.to_lowercase().starts_with("python") {
        return "Python".into();
    }
    if b == "claude" || exe.contains("/claude/versions/") {
        return "Claude Code".into();
    }
    if b == "codex" {
        return "Codex".into();
    }
    if let Some(a) = app_name(exe) {
        return a;
    }
    match b {
        "node" => "Node",
        "bun" => "Bun",
        "deno" => "Deno",
        "ruby" => "Ruby",
        "java" => "Java",
        "ollama" => "Ollama",
        other => return other.to_string(),
    }
    .into()
}

/// Short name for what a node/python process is actually running.
pub fn hint(cmd: &str) -> Option<String> {
    let toks: Vec<&str> = cmd.split(' ').collect();
    for w in ["vite", "next", "webpack", "jupyter", "uvicorn", "streamlit", "gunicorn", "flask", "expo", "metro"] {
        if toks.iter().any(|t| base(t) == w || base(t).starts_with(&format!("{w}-"))) {
            return Some(w.to_string());
        }
    }
    if let Some(i) = toks.iter().position(|t| *t == "-m") {
        if let Some(module) = toks.get(i + 1) {
            return Some(module.to_string());
        }
    }
    toks.iter()
        .skip(1)
        .find(|t| [".py", ".js", ".mjs", ".cjs", ".ts"].iter().any(|ext| t.ends_with(ext)))
        .map(|t| base(t).to_string())
}

pub fn duration(secs: f64) -> String {
    let m = (secs / 60.0) as u64;
    if m < 60 {
        return format!("{m}m");
    }
    let h = m / 60;
    if h >= 48 {
        return format!("{}d", h / 24);
    }
    if m % 60 == 0 || h >= 10 {
        format!("{h}h")
    } else {
        format!("{h}h {}m", m % 60)
    }
}

pub fn size(bytes: f64) -> String {
    if bytes >= 1_073_741_824.0 {
        format!("{:.1} GB", bytes / 1_073_741_824.0)
    } else {
        format!("{} MB", (bytes / MB) as u64)
    }
}

// ---- engine ------------------------------------------------------------------------------

struct Seen {
    cpu: f64,
    at: f64,
    active: f64,
    born: f64,
}

/// One process with the facts the rules need.
struct P {
    p: Process,
    label: String,
    base: String,
}

/// Holds what must be remembered between scans: per-process CPU history, so "idle" means
/// "has not used CPU lately" and not just "low right now".
pub struct Engine {
    seen: HashMap<u32, Seen>,
    hot_since: HashMap<u32, f64>,
    /// `BAA_FAST=1` turns every "N minutes" threshold into N seconds (for testing).
    fast: bool,
}

impl Engine {
    pub fn new() -> Self {
        Engine { seen: HashMap::new(), hot_since: HashMap::new(), fast: std::env::var_os("BAA_FAST").is_some() }
    }

    #[cfg(test)]
    fn with_fast(fast: bool) -> Self {
        Engine { seen: HashMap::new(), hot_since: HashMap::new(), fast }
    }

    fn mins(&self, m: f64) -> f64 {
        if self.fast {
            m
        } else {
            m * 60.0
        }
    }

    fn idle(&mut self, p: &Process, now: f64) -> f64 {
        let born = now - p.elapsed_secs as f64;
        if let Some(s) = self.seen.get_mut(&p.pid) {
            if (s.born - born).abs() < 90.0 {
                let dt = now - s.at;
                if dt > 0.0 && (p.cpu_secs - s.cpu) / dt >= 0.01 {
                    s.active = now;
                }
                s.cpu = p.cpu_secs;
                s.at = now;
                return now - s.active;
            }
        }
        // First sighting: if it has barely touched the CPU in its whole life, call it idle since birth.
        let elapsed = p.elapsed_secs as f64;
        let quiet = elapsed > 0.0 && p.cpu_secs / elapsed < 0.01;
        let active = if quiet { born } else { now };
        self.seen.insert(p.pid, Seen { cpu: p.cpu_secs, at: now, active, born });
        now - active
    }

    /// `own_pid`: the process running this scan; it and its ancestors are never suggested.
    pub fn scan(&mut self, platform: &dyn Platform, now: f64, me: u32, own_pid: u32) -> std::io::Result<Scan> {
        let all = platform.processes()?;
        let listing = all.clone();
        let procs: HashMap<u32, P> = all
            .into_iter()
            .map(|p| {
                let label = label(&p.exe, &p.command);
                let b = if p.exe.is_empty() { p.name.clone() } else { base(&p.exe).to_string() };
                (p.pid, P { p, label, base: b })
            })
            .collect();
        self.seen.retain(|pid, _| procs.contains_key(pid));
        self.hot_since.retain(|pid, _| procs.contains_key(pid));

        let mut kids: HashMap<u32, Vec<u32>> = HashMap::new();
        for p in procs.values().filter(|p| p.p.pid != p.p.ppid) {
            kids.entry(p.p.ppid).or_default().push(p.p.pid);
        }
        let tree = |pid: u32| -> Vec<u32> {
            let mut out = vec![pid];
            let mut i = 0;
            while i < out.len() {
                if let Some(k) = kids.get(&out[i]) {
                    out.extend(k.iter().copied());
                }
                i += 1;
            }
            out
        };
        let mut mine: Vec<&P> = procs.values().filter(|p| p.p.uid == me).collect();
        mine.sort_by_key(|p| p.p.pid);

        let mut idle_of: HashMap<u32, f64> = HashMap::new();
        let mut hot_for: HashMap<u32, f64> = HashMap::new();
        let mut pcpu_of: HashMap<u32, f64> = HashMap::new();
        for p in &mine {
            let prev = self.seen.get(&p.p.pid).map(|s| (s.cpu, s.at));
            let first = prev.is_none();
            idle_of.insert(p.p.pid, self.idle(&p.p, now));
            // Measure CPU between our own scans when we can; otherwise trust the OS's number.
            let pcpu = match prev {
                Some((cpu, at)) if now - at > 0.0 => ((p.p.cpu_secs - cpu) / (now - at) * 100.0).max(0.0),
                _ => p.p.cpu_percent,
            };
            pcpu_of.insert(p.p.pid, pcpu);
            if pcpu >= 50.0 {
                let elapsed = p.p.elapsed_secs as f64;
                let since = match self.hot_since.get(&p.p.pid) {
                    Some(s) => *s,
                    // First sighting (a one-off CLI run): trust its lifetime average instead of waiting.
                    None if first && p.p.cpu_secs / elapsed.max(1.0) >= 0.5 => now - elapsed,
                    None => now,
                };
                self.hot_since.insert(p.p.pid, since);
                hot_for.insert(p.p.pid, now - since);
            } else {
                self.hot_since.remove(&p.p.pid);
            }
        }
        let tree_idle = |pids: &[u32]| pids.iter().filter_map(|p| idle_of.get(p)).cloned().fold(f64::INFINITY, f64::min);
        let tree_idle = |pids: &[u32]| {
            let v = tree_idle(pids);
            if v.is_finite() {
                v
            } else {
                0.0
            }
        };
        let tree_bytes = |pids: &[u32]| pids.iter().filter_map(|p| procs.get(p)).map(|p| p.p.mem_bytes as f64).sum::<f64>();

        // Never suggest killing whatever launched us (e.g. the terminal running the CLI).
        let mut claimed: HashSet<u32> = HashSet::from([own_pid]);
        if let Some(me_proc) = procs.get(&own_pid) {
            let mut a = me_proc.p.ppid;
            while let Some(p) = procs.get(&a) {
                if a <= 1 {
                    break;
                }
                claimed.insert(a);
                a = p.p.ppid;
            }
        }
        let mut found: Vec<Finding> = Vec::new();
        let mut add = |claimed: &mut HashSet<u32>, id: String, kind: Kind, title: String, detail: String, pids: Vec<u32>, fix: Option<Fix>| {
            let pids: Vec<u32> =
                pids.into_iter().filter(|p| !claimed.contains(p) && procs.get(p).map(|x| x.p.uid) == Some(me)).collect();
            if pids.is_empty() || (kind != Kind::Hot && tree_bytes(&pids) < 50.0 * MB) {
                return;
            }
            claimed.extend(pids.iter().copied());
            let bytes = tree_bytes(&pids);
            found.push(Finding { id, kind, title, detail, bytes, fix: fix.unwrap_or(Fix::Kill(pids)) });
        };

        let ide_open = mine.iter().any(|p| {
            p.label != "Gradle"
                && p.label != "Kotlin daemon"
                && (p.p.exe.contains("Android Studio.app/Contents/MacOS/")
                    || (p.p.exe.contains("IntelliJ IDEA") && p.p.exe.contains("/Contents/MacOS/"))
                    || p.p.exe.contains("/android-studio/"))
        });
        let sim_app_open = mine.iter().any(|p| p.p.exe.contains("Simulator.app/Contents/MacOS/Simulator"));

        // Gradle / Kotlin daemons outlive Android Studio by design.
        let daemons: Vec<&&P> = mine.iter().filter(|p| p.label == "Gradle" || p.label == "Kotlin daemon").collect();
        if !daemons.is_empty() {
            let pids: Vec<u32> = daemons.iter().flat_map(|d| tree(d.p.pid)).collect();
            let i = tree_idle(&pids);
            if !ide_open && i >= self.mins(2.0) {
                add(&mut claimed, "gradle".into(), Kind::Ghost, "Gradle + Kotlin daemons".into(),
                    "Android Studio is closed but these are still holding memory".into(), pids, None);
            } else if i >= self.mins(20.0) {
                add(&mut claimed, "gradle".into(), Kind::Idle, "Gradle + Kotlin daemons".into(),
                    format!("idle {} · they restart on your next build", duration(i)), pids, None);
            }
        }

        // Simulators keep running after you close the Simulator window.
        let sims: Vec<&&P> = mine.iter().filter(|p| p.p.exe.contains("launchd_sim")).collect();
        if !sims.is_empty() && !sim_app_open {
            let pids: Vec<u32> = sims.iter().flat_map(|s| tree(s.p.pid)).collect();
            add(&mut claimed, "simulator".into(), Kind::Ghost, "iOS Simulator (background)".into(),
                "still booted, but the Simulator app is closed".into(), pids,
                Some(Fix::Run("/usr/bin/xcrun".into(), vec!["simctl".into(), "shutdown".into(), "all".into()])));
        }

        // Android emulator.
        for e in mine.iter().filter(|p| p.label == "Android emulator" && procs.get(&p.p.ppid).map(|x| x.label.as_str()) != Some("Android emulator")) {
            let pids = tree(e.p.pid);
            let i = tree_idle(&pids);
            if !ide_open && i >= self.mins(10.0) {
                add(&mut claimed, "emulator".into(), Kind::Ghost, "Android emulator".into(),
                    format!("Android Studio is closed · idle {}", duration(i)), pids, None);
            } else if i >= self.mins(20.0) {
                add(&mut claimed, "emulator".into(), Kind::Idle, "Android emulator".into(),
                    format!("no activity for {}", duration(i)), pids, None);
            }
        }

        // Docker VM with nothing in it.
        if let Some(vm) = mine.iter().find(|p| {
            ["com.docker.virtualization", "com.docker.hyperkit", "com.docker.krun"].iter().any(|k| p.p.command.contains(k))
        }) {
            if docker_is_empty() {
                add(&mut claimed, "docker".into(), Kind::Idle, "Docker".into(),
                    "VM is running with no containers".into(), tree(vm.p.pid), Some(Fix::Quit("Docker".into())));
            }
        }

        // Ollama keeps the last model in RAM.
        for p in mine.iter().filter(|p| p.label == "Ollama" && p.p.command.contains(" runner")) {
            let pids = tree(p.p.pid);
            let i = tree_idle(&pids);
            if i >= self.mins(10.0) {
                add(&mut claimed, format!("ollama-{}", p.p.pid), Kind::Idle, "Ollama model".into(),
                    format!("still loaded, idle {} · reloads next time you use it", duration(i)), pids, None);
            }
        }

        // AI agents: what they leave running, then the sessions themselves.
        let sessions: Vec<&&P> = mine
            .iter()
            .filter(|p| {
                AGENTS.contains(&p.label.as_str())
                    && procs.get(&p.p.ppid).map(|x| x.label.as_str()) != Some(p.label.as_str())
                    && !p.p.command.contains("--chrome-native-host")
                    && !p.p.command.contains(" mcp")
            })
            .collect();
        let cwd: HashMap<u32, String> = platform
            .working_dirs(&sessions.iter().map(|s| s.p.pid).collect::<Vec<_>>())
            .into_iter()
            .map(|(pid, path)| (pid, base(&path).to_string()))
            .collect();
        let agent_root = |p: &P| -> Option<&P> {
            let mut a = p.p.ppid;
            while let Some(q) = procs.get(&a) {
                if a <= 1 {
                    break;
                }
                if AGENTS.contains(&q.label.as_str()) || q.label == "Cursor" {
                    return Some(q);
                }
                a = q.p.ppid;
            }
            None
        };
        let who = |r: &P| format!("{}{}", r.label, cwd.get(&r.p.pid).map(|c| format!(" ({c})")).unwrap_or_default());
        let ports = platform.listening_ports();
        for p in &mine {
            if claimed.contains(&p.p.pid) {
                continue;
            }
            let headless = p.label == "Headless browser";
            if !(headless || (SERVER_RUNTIMES.contains(&p.label.as_str()) && ports.contains_key(&p.p.pid))) {
                continue;
            }
            if procs.get(&p.p.ppid).map(|x| &x.label) == Some(&p.label) {
                continue; // only the top of a browser/server tree
            }
            let root = agent_root(p);
            if root.is_none() && p.p.ppid != 1 {
                continue;
            }
            let pids = tree(p.p.pid);
            let i = tree_idle(&pids);
            if i < self.mins(15.0) || (p.p.elapsed_secs as f64) < self.mins(15.0) {
                continue;
            }
            let title = if headless {
                format!(
                    "Headless browser{}",
                    if p.p.exe.contains("playwright") { " (Playwright)" } else if p.p.exe.contains("puppeteer") { " (Puppeteer)" } else { "" }
                )
            } else {
                let port = ports.get(&p.p.pid).and_then(|v| v.iter().min()).map(|x| format!(" :{x}")).unwrap_or_default();
                format!("Dev server{port} · {}", hint(&p.p.command).unwrap_or_else(|| p.label.to_lowercase()))
            };
            let by = root.map(|r| format!("started by {}", who(r))).unwrap_or_else(|| "whatever started it is gone".into());
            add(&mut claimed, format!("agent-{}", p.p.pid), Kind::Agent, title, format!("{by} · idle {}", duration(i)), pids, None);
        }
        for s in &sessions {
            let pids = tree(s.p.pid);
            let i = tree_idle(&pids);
            if i < self.mins(60.0) {
                continue;
            }
            let resume = if s.label == "Codex" { "codex resume" } else { "claude --resume" };
            let place = cwd.get(&s.p.pid).map(|c| format!(" · {c}")).unwrap_or_default();
            add(&mut claimed, format!("session-{}", s.p.pid), Kind::Idle, format!("{} session{place}", s.label),
                format!("idle {} · pick it back up later with {resume}", duration(i)), pids, None);
        }

        // Runaways: leftovers stuck burning CPU, which never look idle so the checks below miss them.
        let managed = platform.service_managed(&listing);
        let adopters = platform.orphan_adopters(&listing);
        let systemish = |p: &P| -> bool {
            if RUNTIMES.contains(&p.label.as_str()) || AGENTS.contains(&p.label.as_str()) {
                return false;
            }
            platform.is_system_process(&p.p)
        };
        let stop_at = |q: &P| SHELLS.contains(&q.base.as_str()) || AGENTS.contains(&q.label.as_str()) || systemish(q);
        for p in &mine {
            let hot = hot_for.get(&p.p.pid).copied().unwrap_or(0.0);
            if hot < self.mins(5.0) || claimed.contains(&p.p.pid) || SHELLS.contains(&p.base.as_str())
                || AGENTS.contains(&p.label.as_str()) || systemish(p)
            {
                continue;
            }
            // Climb to the top of the job (e.g. npm -> node -> esbuild), stopping at a shell, agent, app or init.
            let mut top: &P = p;
            while let Some(q) = procs.get(&top.p.ppid) {
                if q.p.pid <= 1 || q.p.uid != me || stop_at(q) {
                    break;
                }
                top = q;
            }
            let orphan = adopters.contains(&top.p.ppid) && !managed.contains(&top.p.pid);
            let root = agent_root(top);
            let quiet = root.and_then(|r| idle_of.get(&r.p.pid)).copied().unwrap_or(0.0);
            let root_ok = root.map(|r| !claimed.contains(&r.p.pid) && quiet >= self.mins(15.0)).unwrap_or(false);
            // A terminal you still have open is your call, and so is the agent you ran this from.
            if !(orphan || root_ok) {
                continue;
            }
            let pids = tree(top.p.pid);
            let load: f64 = pids.iter().filter_map(|x| pcpu_of.get(x)).sum();
            let by = if orphan {
                "its terminal or agent closed".to_string()
            } else {
                format!("started by {}, idle {}", who(root.unwrap()), duration(quiet))
            };
            add(&mut claimed, format!("hot-{}", top.p.pid), Kind::Hot,
                format!("{}{}", top.label, hint(&top.p.command).map(|h| format!(" · {h}")).unwrap_or_default()),
                format!("{}% CPU for {} · {by}", load.round() as i64, duration(hot)), pids, None);
        }

        // Orphans: adopted by init because the terminal / agent that started them closed.
        for p in &mine {
            if !adopters.contains(&p.p.ppid) || claimed.contains(&p.p.pid) || managed.contains(&p.p.pid) || systemish(p) {
                continue;
            }
            if p.base.starts_with("tmux") || p.base.starts_with("screen") {
                continue;
            }
            let pids: Vec<u32> = tree(p.p.pid).into_iter().filter(|x| !claimed.contains(x)).collect();
            let b = tree_bytes(&pids);
            let i = tree_idle(&pids);
            if b < 150.0 * MB || i < self.mins(10.0) || (p.p.elapsed_secs as f64) < self.mins(10.0) {
                continue;
            }
            let Some(big) = pids.iter().filter_map(|x| procs.get(x)).max_by(|a, b| a.p.mem_bytes.cmp(&b.p.mem_bytes)) else { continue };
            add(&mut claimed, format!("orphan-{}", p.p.pid), Kind::Ghost,
                format!("{}{}", big.label, hint(&big.p.command).map(|h| format!(" · {h}")).unwrap_or_default()),
                format!("its terminal or agent closed · idle {}, running {}", duration(i), duration(p.p.elapsed_secs as f64)),
                pids, None);
        }

        // Anything else big that has been sitting idle.
        for p in &mine {
            if claimed.contains(&p.p.pid) || SHELLS.contains(&p.base.as_str()) || AGENTS.contains(&p.label.as_str()) || systemish(p) {
                continue;
            }
            if procs.get(&p.p.ppid).map(|x| &x.label) == Some(&p.label) {
                continue;
            }
            let pids: Vec<u32> = tree(p.p.pid).into_iter().filter(|x| !claimed.contains(x)).collect();
            let b = tree_bytes(&pids);
            let i = tree_idle(&pids);
            if b < 500.0 * MB || i < self.mins(30.0) {
                continue;
            }
            add(&mut claimed, format!("idle-{}", p.p.pid), Kind::Idle,
                format!("{}{}", p.label, hint(&p.p.command).map(|h| format!(" · {h}")).unwrap_or_default()),
                format!("using {}, no activity for {}", size(b), duration(i)), pids, None);
        }

        let mut groups: HashMap<&str, f64> = HashMap::new();
        for p in procs.values() {
            *groups.entry(p.label.as_str()).or_default() += p.p.mem_bytes as f64;
        }
        let mut apps: Vec<AppUsage> = groups
            .into_iter()
            .filter(|(_, b)| *b >= 0.2 * 1_073_741_824.0)
            .map(|(name, bytes)| AppUsage { name: name.to_string(), bytes })
            .collect();
        apps.sort_by(|a, b| b.bytes.partial_cmp(&a.bytes).unwrap().then(a.name.cmp(&b.name)));
        apps.truncate(6);
        found.sort_by(|a, b| b.bytes.partial_cmp(&a.bytes).unwrap().then(a.id.cmp(&b.id)));
        let freeable_bytes = found.iter().map(|f| f.bytes).sum();
        Ok(Scan { apps, findings: found, freeable_bytes })
    }
}

/// True only when the docker CLI answers and lists no running containers.
fn docker_is_empty() -> bool {
    let cli = ["/usr/local/bin/docker", "/opt/homebrew/bin/docker", "/Applications/Docker.app/Contents/Resources/bin/docker"]
        .iter()
        .find(|p| std::path::Path::new(p).is_file());
    let Some(cli) = cli else { return false };
    std::process::Command::new(cli)
        .args(["ps", "-q"])
        .output()
        .map(|o| o.status.success() && String::from_utf8_lossy(&o.stdout).trim().is_empty())
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Memory;
    use std::io;

    const ME: u32 = 1000;
    const OWN: u32 = 900;

    #[derive(Default)]
    struct Fake {
        procs: Vec<Process>,
        ports: HashMap<u32, Vec<u16>>,
        cwds: HashMap<u32, String>,
        managed: HashSet<u32>,
    }

    impl Platform for Fake {
        fn name(&self) -> &'static str { "fake" }
        fn memory(&self) -> io::Result<Memory> { unimplemented!() }
        fn processes(&self) -> io::Result<Vec<Process>> { Ok(self.procs.clone()) }
        fn listening_ports(&self) -> HashMap<u32, Vec<u16>> { self.ports.clone() }
        fn working_dirs(&self, pids: &[u32]) -> HashMap<u32, String> {
            self.cwds.iter().filter(|(p, _)| pids.contains(p)).map(|(p, c)| (*p, c.clone())).collect()
        }
        fn service_managed(&self, _: &[Process]) -> HashSet<u32> { self.managed.clone() }
        fn orphan_adopters(&self, _: &[Process]) -> HashSet<u32> { HashSet::from([1]) }
        fn is_system_process(&self, p: &Process) -> bool { p.exe.starts_with("/usr/lib/") }
        fn quit_app(&self, _: &str) -> io::Result<()> { Ok(()) }
    }

    /// A process of ours: `mb` of memory, running `minutes`, having used `cpu` seconds of CPU.
    fn proc(pid: u32, ppid: u32, exe: &str, cmd: &str, mb: u64, minutes: u64, cpu: f64) -> Process {
        Process {
            pid, ppid, uid: ME, rss_bytes: mb << 20, elapsed_secs: minutes * 60,
            name: base(exe).to_string(), exe: exe.to_string(), command: cmd.to_string(),
            mem_bytes: mb << 20, cpu_secs: cpu, cpu_percent: if minutes > 0 { cpu / (minutes as f64 * 60.0) * 100.0 } else { 0.0 },
        }
    }

    fn scan(fake: &Fake) -> Scan {
        Engine::with_fast(false).scan(fake, 1_000_000.0, ME, OWN).unwrap()
    }

    fn base_world() -> Fake {
        // init, then a login shell (900 is the tool itself) so ancestors are not suggested.
        let mut f = Fake::default();
        f.procs.push(proc(800, 1, "/usr/bin/zsh", "-zsh", 20, 600, 1.0));
        f.procs.push(proc(OWN, 800, "/usr/bin/baa-core", "baa-core scan", 10, 1, 0.1));
        f
    }

    #[test]
    fn labels() {
        assert_eq!(label("/home/u/.local/share/claude/versions/2.1.3", "claude"), "Claude Code");
        assert_eq!(label("/opt/x/codex", "codex"), "Codex");
        assert_eq!(label("/usr/bin/python3.12", "python3 app.py"), "Python");
        assert_eq!(label("/usr/bin/node", "node x.js"), "Node");
        assert_eq!(label("/Applications/Google Chrome.app/Contents/Frameworks/Helper.app/Contents/MacOS/Helper", ""), "Google Chrome");
        assert_eq!(label("/x/chrome", "chrome --headless=new"), "Headless browser");
        assert_eq!(label("/x/ms-playwright/chromium/chrome", ""), "Headless browser");
        assert_eq!(label("/x/java", "java -jar GradleDaemon"), "Gradle");
        assert_eq!(label("/usr/bin/qemu-system-x86_64", ""), "Android emulator");
        assert_eq!(label("/usr/bin/foo", ""), "foo");
    }

    #[test]
    fn hints() {
        assert_eq!(hint("node /x/node_modules/.bin/vite --port 3000").as_deref(), Some("vite"));
        assert_eq!(hint("python3 -m http.server 8000").as_deref(), Some("http.server"));
        assert_eq!(hint("node server.js").as_deref(), Some("server.js"));
        assert_eq!(hint("node"), None);
    }

    #[test]
    fn formatting() {
        assert_eq!(duration(5.0 * 60.0), "5m");
        assert_eq!(duration(90.0 * 60.0), "1h 30m");
        assert_eq!(duration(12.0 * 3600.0), "12h");
        assert_eq!(duration(72.0 * 3600.0), "3d");
        assert_eq!(size(300.0 * MB), "300 MB");
        assert_eq!(size(2.0 * 1_073_741_824.0), "2.0 GB");
    }

    #[test]
    fn idle_agent_session_is_reported_with_its_folder() {
        let mut f = base_world();
        f.procs.push(proc(10, 800, "/h/.local/share/claude/versions/2.1.3", "claude", 300, 180, 0.5));
        f.cwds.insert(10, "/home/u/projects/shop".into());
        let s = scan(&f);
        assert_eq!(s.findings.len(), 1, "{:?}", s.findings);
        let found = &s.findings[0];
        assert_eq!((found.id.as_str(), found.kind), ("session-10", Kind::Idle));
        assert_eq!(found.title, "Claude Code session · shop");
        assert_eq!(found.fix, Fix::Kill(vec![10]));
    }

    #[test]
    fn recently_started_session_is_left_alone() {
        let mut f = base_world();
        f.procs.push(proc(10, 800, "/h/claude/versions/1", "claude", 300, 20, 0.5));
        assert!(scan(&f).findings.is_empty());
    }

    #[test]
    fn dev_server_left_by_an_agent_is_found_with_its_port() {
        let mut f = base_world();
        f.procs.push(proc(10, 800, "/h/claude/versions/1", "claude", 100, 5, 200.0)); // busy: not idle
        f.procs.push(proc(11, 10, "/usr/bin/node", "node /app/node_modules/.bin/vite", 200, 30, 0.2));
        f.ports.insert(11, vec![5173, 3000]);
        let s = scan(&f);
        let found = s.findings.iter().find(|x| x.id == "agent-11").expect("dev server found");
        assert_eq!(found.kind, Kind::Agent);
        assert_eq!(found.title, "Dev server :3000 · vite");
        assert!(found.detail.starts_with("started by Claude Code"), "{}", found.detail);
    }

    #[test]
    fn a_server_without_a_listening_port_is_not_a_dev_server() {
        let mut f = base_world();
        f.procs.push(proc(10, 800, "/h/claude/versions/1", "claude", 100, 5, 200.0));
        f.procs.push(proc(11, 10, "/usr/bin/node", "node worker.js", 200, 30, 0.2));
        assert!(scan(&f).findings.iter().all(|x| x.id != "agent-11"));
    }

    #[test]
    fn small_processes_are_ignored() {
        let mut f = base_world();
        f.procs.push(proc(10, 800, "/h/claude/versions/1", "claude", 20, 600, 0.1));
        assert!(scan(&f).findings.is_empty());
    }

    #[test]
    fn the_tool_and_its_ancestors_are_never_suggested() {
        let mut f = base_world();
        // The shell that launched us is a big idle agent session in this world.
        f.procs[0] = proc(800, 1, "/h/claude/versions/1", "claude", 400, 600, 0.1);
        assert!(scan(&f).findings.is_empty());
    }

    #[test]
    fn a_runaway_orphan_is_flagged_hot() {
        let mut f = base_world();
        // Reparented to init, 10 minutes old, using 9 minutes of CPU (about 90%).
        f.procs.push(proc(20, 1, "/usr/bin/node", "node build.js", 100, 10, 540.0));
        let s = scan(&f);
        let found = s.findings.iter().find(|x| x.id == "hot-20").expect("runaway found");
        assert_eq!(found.kind, Kind::Hot);
        assert!(found.detail.contains("its terminal or agent closed"), "{}", found.detail);
        assert!(found.detail.starts_with("90% CPU for 10m"), "{}", found.detail);
    }

    #[test]
    fn a_service_started_on_purpose_is_not_an_orphan() {
        let mut f = base_world();
        f.procs.push(proc(20, 1, "/opt/app/bigthing", "bigthing", 600, 300, 0.1));
        assert!(scan(&f).findings.iter().any(|x| x.id == "orphan-20"));
        f.managed.insert(20);
        // Still big and idle, so it is reported, but as plain idle and not as an orphaned ghost.
        let ids: Vec<_> = scan(&f).findings.iter().map(|x| x.id.clone()).collect();
        assert_eq!(ids, ["idle-20"]);
    }

    #[test]
    fn system_processes_are_never_suggested() {
        let mut f = base_world();
        f.procs.push(proc(20, 1, "/usr/lib/systemd/foo", "foo", 900, 900, 0.1));
        assert!(scan(&f).findings.is_empty());
    }

    #[test]
    fn other_users_processes_are_never_suggested() {
        let mut f = base_world();
        let mut p = proc(20, 1, "/opt/app/bigthing", "bigthing", 600, 300, 0.1);
        p.uid = 0;
        f.procs.push(p);
        assert!(scan(&f).findings.is_empty());
    }

    #[test]
    fn a_big_idle_app_is_reported_but_a_shell_is_not() {
        let mut f = base_world();
        f.procs.push(proc(20, 800, "/opt/app/editor", "editor", 700, 200, 0.1));
        f.procs.push(proc(21, 800, "/usr/bin/zsh", "zsh", 900, 200, 0.1));
        let ids: Vec<_> = scan(&f).findings.iter().map(|x| x.id.clone()).collect();
        assert_eq!(ids, ["idle-20"]);
    }

    #[test]
    fn cpu_use_between_scans_resets_idleness() {
        let mut f = base_world();
        f.procs.push(proc(20, 800, "/opt/app/editor", "editor", 700, 200, 0.1));
        let mut engine = Engine::with_fast(false);
        let first = engine.scan(&f, 1_000_000.0, ME, OWN).unwrap();
        assert_eq!(first.findings.len(), 1);
        // 60 seconds later it has used 30 more seconds of CPU: it is busy now.
        f.procs[2].cpu_secs += 30.0;
        f.procs[2].elapsed_secs += 60;
        let second = engine.scan(&f, 1_000_060.0, ME, OWN).unwrap();
        assert!(second.findings.is_empty(), "{:?}", second.findings);
    }

    #[test]
    fn largest_findings_come_first_and_total_adds_up() {
        let mut f = base_world();
        f.procs.push(proc(20, 800, "/opt/app/small", "small", 600, 200, 0.1));
        f.procs.push(proc(21, 800, "/opt/app/large", "large", 900, 200, 0.1));
        let s = scan(&f);
        assert_eq!(s.findings.iter().map(|x| x.id.as_str()).collect::<Vec<_>>(), ["idle-21", "idle-20"]);
        assert_eq!(s.freeable_bytes, (600.0 + 900.0) * MB);
    }

    #[test]
    fn json_shape_is_stable() {
        let mut f = base_world();
        f.procs.push(proc(20, 800, "/opt/app/large", "large", 900, 200, 0.1));
        let json = serde_json::to_value(scan(&f)).unwrap();
        assert_eq!(json["findings"][0]["kind"], "idle");
        assert_eq!(json["findings"][0]["fix"]["kill"][0], 20);
        assert!(json["freeable_bytes"].as_f64().unwrap() > 0.0);
    }
}
