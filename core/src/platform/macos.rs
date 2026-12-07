//! macOS probes. Written from the existing Swift code (`Mem`, `readProcs`) and NOT yet run on a Mac.
use super::Platform;
use crate::model::{Memory, Process};
use std::io;
use std::process::Command;

pub struct MacOs;

impl Platform for MacOs {
    fn name(&self) -> &'static str {
        "macos"
    }

    fn memory(&self) -> io::Result<Memory> {
        let total: u64 = sysctl("hw.memsize")?;
        // Same number `memory_pressure` calls "free percentage" and the Swift app uses.
        let free_percent: f64 = sysctl("kern.memorystatus_level")?;
        Ok(Memory {
            total_bytes: total,
            available_bytes: (total as f64 * free_percent / 100.0) as u64,
            free_percent,
        })
    }

    fn processes(&self) -> io::Result<Vec<Process>> {
        let uid = unsafe { libc::getuid() };
        let out = Command::new("/bin/ps")
            .args(["-axo", "pid=,ppid=,uid=,rss=,etime=,comm=,command="])
            .output()?;
        Ok(parse_ps(&String::from_utf8_lossy(&out.stdout)).into_iter().filter(|p| p.uid == uid).collect())
    }
}

fn sysctl<T: std::str::FromStr>(name: &str) -> io::Result<T> {
    let out = Command::new("/usr/sbin/sysctl").args(["-n", name]).output()?;
    String::from_utf8_lossy(&out.stdout)
        .trim()
        .parse()
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, format!("sysctl {name} unreadable")))
}

/// `etime` looks like `[[dd-]hh:]mm:ss`.
pub(crate) fn parse_etime(text: &str) -> u64 {
    let (days, rest) = match text.split_once('-') {
        Some((d, r)) => (d.parse().unwrap_or(0), r),
        None => (0u64, text),
    };
    let secs = rest.split(':').fold(0u64, |acc, part| acc * 60 + part.parse().unwrap_or(0));
    days * 86_400 + secs
}

pub(crate) fn parse_ps(text: &str) -> Vec<Process> {
    text.lines()
        .filter_map(|line| {
            let mut it = line.split_whitespace();
            let (pid, ppid, uid, rss_kb, etime, comm) =
                (it.next()?, it.next()?, it.next()?, it.next()?, it.next()?, it.next()?);
            let command = it.collect::<Vec<_>>().join(" ");
            Some(Process {
                pid: pid.parse().ok()?,
                ppid: ppid.parse().ok()?,
                uid: uid.parse().ok()?,
                rss_bytes: rss_kb.parse::<u64>().ok()? * 1024,
                elapsed_secs: parse_etime(etime),
                name: comm.rsplit('/').next().unwrap_or(comm).to_string(),
                command,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn etime_formats() {
        assert_eq!(parse_etime("05:09"), 309);
        assert_eq!(parse_etime("01:02:03"), 3723);
        assert_eq!(parse_etime("2-00:00:10"), 172_810);
    }

    #[test]
    fn ps_line_parses() {
        let p = parse_ps("  412     1   501  20480  01:00:00 /usr/bin/node /usr/bin/node server.js\n");
        assert_eq!(p.len(), 1);
        assert_eq!((p[0].pid, p[0].uid, p[0].rss_bytes, p[0].elapsed_secs), (412, 501, 20480 * 1024, 3600));
        assert_eq!(p[0].name, "node");
        assert_eq!(p[0].command, "/usr/bin/node server.js");
    }
}
