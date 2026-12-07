use super::Platform;
use crate::model::{percent, Memory, Process};
use std::fs;
use std::io;
use std::path::Path;

pub struct Linux;

impl Platform for Linux {
    fn name(&self) -> &'static str {
        "linux"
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
}

fn read_process(dir: &Path, pid: u32, uid: u32, page: u64, ticks: u64, uptime: f64) -> Option<Process> {
    use std::os::unix::fs::MetadataExt;
    if fs::metadata(dir).ok()?.uid() != uid {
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
    let started = stat.start_ticks as f64 / ticks as f64;
    Some(Process {
        pid,
        ppid: stat.ppid,
        uid,
        rss_bytes: stat.rss_pages * page,
        elapsed_secs: (uptime - started).max(0.0) as u64,
        name: stat.name,
        command,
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
    Ok(Memory { total_bytes: total, available_bytes: available, free_percent: percent(available, total) })
}

pub(crate) fn parse_uptime(text: &str) -> f64 {
    text.split_whitespace().next().and_then(|s| s.parse().ok()).unwrap_or(0.0)
}

pub(crate) struct Stat {
    pub name: String,
    pub ppid: u32,
    pub start_ticks: u64,
    pub rss_pages: u64,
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
    })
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
}
