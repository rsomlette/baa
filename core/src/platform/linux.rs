use super::Platform;
use crate::model::{percent, Memory, Process};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io;
use std::path::Path;

#[derive(Clone, Copy)]
pub struct Linux;

impl Platform for Linux {
    fn name(&self) -> &'static str {
        "linux"
    }

    fn gpus(&self) -> Vec<crate::gpu::Gpu> {
        crate::gpu::nvidia()
    }

    fn memory(&self) -> io::Result<Memory> {
        parse_meminfo(&fs::read_to_string("/proc/meminfo")?)
    }

    fn processes(&self) -> io::Result<Vec<Process>> {
        let uid = unsafe { libc::getuid() };
        let page = unsafe { libc::sysconf(libc::_SC_PAGESIZE) } as u64;
        let ticks = unsafe { libc::sysconf(libc::_SC_CLK_TCK) }.max(1) as u64;
        let uptime = parse_uptime(&fs::read_to_string("/proc/uptime")?);
        let mut found = Vec::new();
        for entry in fs::read_dir("/proc")? {
            let Ok(entry) = entry else { continue };
            let Some(pid) = entry.file_name().to_str().and_then(|n| n.parse::<u32>().ok()) else {
                continue;
            };
            if let Some(p) = read_process(&entry.path(), pid, uid, page, ticks, uptime) {
                found.push(p);
            }
        }
        Ok(found)
    }

    fn listening_ports(&self) -> HashMap<u32, Vec<u16>> {
        let mut listening: HashMap<u64, u16> = HashMap::new(); // socket inode -> port
        for file in ["/proc/net/tcp", "/proc/net/tcp6"] {
            if let Ok(text) = fs::read_to_string(file) {
                listening.extend(parse_net_tcp(&text));
            }
        }
        let uid = unsafe { libc::getuid() };
        let mut out: HashMap<u32, Vec<u16>> = HashMap::new();
        let Ok(entries) = fs::read_dir("/proc") else { return out };
        for entry in entries.flatten() {
            let Some(pid) = entry.file_name().to_str().and_then(|n| n.parse::<u32>().ok()) else { continue };
            if !owned_by(&entry.path(), uid) {
                continue;
            }
            let Ok(fds) = fs::read_dir(entry.path().join("fd")) else { continue };
            for fd in fds.flatten() {
                let Ok(target) = fs::read_link(fd.path()) else { continue };
                let target = target.to_string_lossy();
                if let Some(inode) = target.strip_prefix("socket:[").and_then(|t| t.strip_suffix(']')) {
                    if let Some(port) = inode.parse::<u64>().ok().and_then(|i| listening.get(&i)) {
                        let ports = out.entry(pid).or_default();
                        if !ports.contains(port) {
                            ports.push(*port);
                        }
                    }
                }
            }
        }
        out
    }

    fn working_dirs(&self, pids: &[u32]) -> HashMap<u32, String> {
        pids.iter()
            .filter_map(|pid| {
                let cwd = fs::read_link(format!("/proc/{pid}/cwd")).ok()?;
                Some((*pid, cwd.to_string_lossy().into_owned()))
            })
            .collect()
    }

    fn service_managed(&self, procs: &[Process]) -> HashSet<u32> {
        procs
            .iter()
            .filter(|p| {
                // When unsure, treat it as managed: that only ever hides a finding, never invents one.
                fs::read_to_string(format!("/proc/{}/cgroup", p.pid))
                    .map(|text| !is_terminal_unit(&text))
                    .unwrap_or(true)
            })
            .map(|p| p.pid)
            .collect()
    }

    fn orphan_adopters(&self, procs: &[Process]) -> HashSet<u32> {
        // Init, plus this user's `systemd --user`, which adopts orphans on a desktop session.
        let mut set: HashSet<u32> = procs.iter().filter(|p| p.name == "systemd").map(|p| p.pid).collect();
        set.insert(1);
        set
    }

    fn is_system_process(&self, p: &Process) -> bool {
        const SYSTEM: [&str; 8] = [
            "/usr/libexec/", "/usr/lib/", "/usr/sbin/", "/sbin/", "/lib/", "/usr/share/", "/snap/snapd/", "/snap/core",
        ];
        SYSTEM.iter().any(|prefix| p.exe.starts_with(prefix))
    }

    fn quit_app(&self, _name: &str) -> io::Result<()> {
        Err(io::Error::new(io::ErrorKind::Unsupported, "quitting apps by name is only supported on macOS"))
    }
}

fn owned_by(dir: &Path, uid: u32) -> bool {
    use std::os::unix::fs::MetadataExt;
    fs::metadata(dir).map(|m| m.uid() == uid).unwrap_or(false)
}

fn read_process(dir: &Path, pid: u32, uid: u32, page: u64, ticks: u64, uptime: f64) -> Option<Process> {
    if !owned_by(dir, uid) {
        return None;
    }
    let stat = parse_stat(&fs::read_to_string(dir.join("stat")).ok()?)?;
    if stat.rss_pages == 0 {
        return None;
    }
    let command = fs::read(dir.join("cmdline"))
        .map(|raw| {
            raw.split(|b| *b == 0)
                .filter(|part| !part.is_empty())
                .map(|part| String::from_utf8_lossy(part).into_owned())
                .collect::<Vec<_>>()
                .join(" ")
        })
        .unwrap_or_default();
    let exe = fs::read_link(dir.join("exe"))
        .map(|p| p.to_string_lossy().trim_end_matches(" (deleted)").to_string())
        .unwrap_or_default();
    // /proc's own name is cut at 15 characters, so prefer the executable's file name.
    let name = exe.rsplit('/').next().filter(|n| !n.is_empty()).map(str::to_string).unwrap_or(stat.name);
    let started = stat.start_ticks as f64 / ticks as f64;
    let elapsed = (uptime - started).max(0.0);
    let cpu_secs = stat.cpu_ticks as f64 / ticks as f64;
    Some(Process {
        pid,
        ppid: stat.ppid,
        uid,
        rss_bytes: stat.rss_pages * page,
        elapsed_secs: elapsed as u64,
        name,
        exe,
        command,
        mem_bytes: stat.rss_pages * page,
        cpu_secs,
        cpu_percent: if elapsed > 0.0 { cpu_secs * 100.0 / elapsed } else { 0.0 },
    })
}

pub(crate) fn parse_meminfo(text: &str) -> io::Result<Memory> {
    let value = |key: &str| -> Option<u64> {
        text.lines()
            .find_map(|l| l.strip_prefix(key)?.strip_prefix(':'))
            .and_then(|rest| rest.split_whitespace().next()?.parse::<u64>().ok())
            .map(|kb| kb * 1024)
    };
    let (Some(total), Some(available)) = (value("MemTotal"), value("MemAvailable")) else {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "meminfo lacks MemTotal/MemAvailable"));
    };
    let swap = value("SwapTotal").unwrap_or(0).saturating_sub(value("SwapFree").unwrap_or(0));
    Ok(Memory { total_bytes: total, available_bytes: available, free_percent: percent(available, total), swap_used_bytes: swap })
}

pub(crate) fn parse_uptime(text: &str) -> f64 {
    text.split_whitespace().next().and_then(|s| s.parse().ok()).unwrap_or(0.0)
}

pub(crate) struct Stat {
    pub name: String,
    pub ppid: u32,
    pub start_ticks: u64,
    pub rss_pages: u64,
    /// utime + stime, in clock ticks.
    pub cpu_ticks: u64,
}

/// /proc/<pid>/stat: the name sits in parentheses and may itself contain spaces or ')'.
pub(crate) fn parse_stat(text: &str) -> Option<Stat> {
    let open = text.find('(')?;
    let close = text.rfind(')')?;
    let fields: Vec<&str> = text.get(close + 2..)?.split_whitespace().collect();
    Some(Stat {
        name: text[open + 1..close].to_string(),
        ppid: fields.get(1)?.parse().ok()?,
        start_ticks: fields.get(19)?.parse().ok()?,
        rss_pages: fields.get(21)?.parse().ok()?,
        cpu_ticks: fields.get(11)?.parse::<u64>().ok()? + fields.get(12)?.parse::<u64>().ok()?,
    })
}

/// `/proc/net/tcp[6]`: LISTEN sockets as (inode -> port). Columns: sl local rem st ... inode.
pub(crate) fn parse_net_tcp(text: &str) -> HashMap<u64, u16> {
    text.lines()
        .skip(1)
        .filter_map(|line| {
            let f: Vec<&str> = line.split_whitespace().collect();
            if f.get(3)? != &"0A" {
                return None;
            }
            let port = u16::from_str_radix(f.get(1)?.rsplit(':').next()?, 16).ok()?;
            Some((f.get(9)?.parse().ok()?, port))
        })
        .collect()
}

/// True when the process sits in a cgroup that a terminal, tmux or a login session created
/// (`vte-spawn-*.scope`, `tmux-spawn-*.scope`, `session-*.scope`). Only those can leave real
/// orphans behind. Anything else (desktop apps, snaps, flatpaks, services) was started on purpose.
pub(crate) fn is_terminal_unit(cgroup: &str) -> bool {
    let path = cgroup.lines().find_map(|l| l.strip_prefix("0::")).unwrap_or("");
    let unit = path.trim_end_matches('/').rsplit('/').next().unwrap_or("");
    ["vte-spawn-", "tmux-spawn-", "session-"].iter().any(|prefix| unit.starts_with(prefix))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn meminfo_gives_percent_available() {
        let m = parse_meminfo("MemTotal:       1000 kB\nMemFree: 1 kB\nMemAvailable:    250 kB\n").unwrap();
        assert_eq!(m.total_bytes, 1000 * 1024);
        assert_eq!(m.available_bytes, 250 * 1024);
        assert_eq!(m.free_percent, 25.0);
    }

    #[test]
    fn meminfo_without_available_is_an_error() {
        assert!(parse_meminfo("MemTotal: 1 kB\n").is_err());
    }

    #[test]
    fn stat_handles_awkward_names() {
        let line = "42 (tmux: server) S 1 42 42 0 -1 4194560 100 0 0 0 1 2 0 0 20 0 1 0 5000 12345 777 18446744073709551615";
        let s = parse_stat(line).unwrap();
        assert_eq!((s.name.as_str(), s.ppid, s.start_ticks, s.rss_pages), ("tmux: server", 1, 5000, 777));
    }

    #[test]
    fn stat_with_close_paren_in_name() {
        let line = "7 (a) b) S 3 7 7 0 -1 0 0 0 0 0 0 0 0 0 20 0 1 0 90 1 5 0";
        let s = parse_stat(line).unwrap();
        assert_eq!((s.name.as_str(), s.ppid), ("a) b", 3));
    }

    #[test]
    fn short_stat_is_rejected() {
        assert!(parse_stat("1 (x) S 0").is_none());
    }

    #[test]
    fn uptime_parses_first_field() {
        assert_eq!(parse_uptime("123.45 678.9\n"), 123.45);
        assert_eq!(parse_uptime(""), 0.0);
    }

    #[test]
    fn stat_reads_cpu_ticks() {
        let line = "9 (x) S 1 9 9 0 -1 0 0 0 0 0 100 50 0 0 20 0 1 0 5000 1 7 0";
        assert_eq!(parse_stat(line).unwrap().cpu_ticks, 150);
    }

    #[test]
    fn net_tcp_keeps_only_listeners() {
        let text = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n\
   0: 0100007F:1F90 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 12345 1 0 100 0 0\n\
   1: 0100007F:D2F0 0100007F:1F90 01 00000000:00000000 00:00000000 00000000  1000        0 999 1 0 100 0 0\n";
        let m = parse_net_tcp(text);
        assert_eq!(m.len(), 1);
        assert_eq!(m[&12345], 8080);
    }

    #[test]
    fn terminal_units_are_recognised() {
        let slice = "0::/user.slice/user-1000.slice/user@1000.service/app.slice/";
        assert!(is_terminal_unit(&format!("{slice}vte-spawn-abc.scope\n")));
        assert!(is_terminal_unit(&format!("{slice}tmux-spawn-1f.scope\n")));
        assert!(is_terminal_unit("0::/user.slice/user-1000.slice/session-3.scope\n"));
        assert!(!is_terminal_unit(&format!("{slice}app-gnome-brave-5.scope\n")));
        assert!(!is_terminal_unit(&format!("{slice}snap.snap-store.snap-store-9.scope\n")));
        assert!(!is_terminal_unit(&format!("{slice}dispatch.service\n")));
        assert!(!is_terminal_unit(""));
    }

    #[test]
    fn live_probes_see_this_process() {
        let me = Linux.processes().unwrap().into_iter().find(|p| p.pid == std::process::id()).expect("we are listed");
        assert!(me.exe.contains("baa_core"), "exe was {:?}", me.exe);
        assert!(me.cpu_secs >= 0.0 && me.mem_bytes > 0);
        assert_eq!(Linux.working_dirs(&[me.pid])[&me.pid], std::env::current_dir().unwrap().to_string_lossy());
    }

    #[test]
    fn live_probe_finds_a_listening_port() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let ports = Linux.listening_ports();
        assert!(ports[&std::process::id()].contains(&port));
    }
}
