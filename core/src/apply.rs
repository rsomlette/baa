//! Carrying out a fix. Only ever called for a finding the user asked to free.
use crate::model::Fix;
use crate::platform::Platform;
use std::io;
use std::process::Command;
use std::time::Duration;

pub fn apply(platform: &dyn Platform, fix: &Fix, own_pid: u32, grace: Duration) -> io::Result<()> {
    match fix {
        Fix::Kill(pids) => {
            let targets = terminate(platform, &killable(pids, own_pid));
            std::thread::sleep(grace);
            escalate(platform, &targets);
            Ok(())
        }
        Fix::Quit(app) => platform.quit_app(app),
        Fix::Trash(paths) => {
            let home = std::env::var_os("HOME").map(std::path::PathBuf::from).ok_or_else(|| io::Error::other("HOME is not set"))?;
            for p in paths {
                match crate::trash::trash(&home, std::path::Path::new(p)) {
                    Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
                    _ => {}
                }
            }
            Ok(())
        }
        Fix::Run(path, args) => {
            let status = Command::new(path).args(args).status()?;
            if status.success() {
                Ok(())
            } else {
                Err(io::Error::other(format!("{path} exited with {status}")))
            }
        }
    }
}

fn killable(pids: &[u32], own_pid: u32) -> Vec<u32> {
    pids.iter().copied().filter(|p| *p > 1 && *p != own_pid).collect()
}

/// A process asked to stop, and when it started, so the follow-up can tell it is still the same one.
type Asked = (u32, u64);

/// Ask nicely. Children first, so a parent cannot respawn them. Processes already gone (or
/// zombies) are left out.
fn terminate(platform: &dyn Platform, targets: &[u32]) -> Vec<Asked> {
    let asked: Vec<Asked> = targets.iter().filter_map(|&pid| Some((pid, platform.start_time(pid)?))).collect();
    for (pid, _) in asked.iter().rev() {
        unsafe { libc::kill(*pid as libc::pid_t, libc::SIGTERM) };
    }
    asked
}

/// Whatever ignored the request gets killed. A process that exited but was not yet collected by
/// its parent (a zombie) still answers kill(0), and a pid can be reused by a new process during
/// the grace period: both have no start time or a different one, so neither is touched.
fn escalate(platform: &dyn Platform, asked: &[Asked]) {
    for &(pid, started) in asked {
        if platform.start_time(pid) == Some(started) {
            unsafe { libc::kill(pid as libc::pid_t, libc::SIGKILL) };
        }
    }
}

/// Carry out several fixes with one grace period: everything is asked to stop first, then the
/// stragglers are killed, so freeing 20 leftovers takes 4 seconds, not 80.
pub fn apply_many(platform: &dyn Platform, fixes: &[&Fix], own_pid: u32, grace: Duration) -> io::Result<()> {
    let mut asked: Vec<Vec<Asked>> = Vec::new();
    for f in fixes {
        if let Fix::Kill(pids) = f {
            asked.push(terminate(platform, &killable(pids, own_pid)));
        }
    }
    let mut first_error = None;
    for f in fixes {
        if !matches!(f, Fix::Kill(_)) {
            if let Err(e) = apply(platform, f, own_pid, Duration::ZERO) {
                first_error.get_or_insert(e);
            }
        }
    }
    if !asked.is_empty() {
        std::thread::sleep(grace);
        for t in &asked {
            escalate(platform, t);
        }
    }
    first_error.map_or(Ok(()), Err)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Memory;
    use crate::model::Process;
    use std::collections::{HashMap, HashSet};
    use std::os::unix::process::ExitStatusExt;

    struct Nothing;
    impl Platform for Nothing {
        fn name(&self) -> &'static str { "nothing" }
        fn memory(&self) -> io::Result<Memory> { unimplemented!() }
        fn processes(&self) -> io::Result<Vec<Process>> { Ok(vec![]) }
        fn listening_ports(&self) -> HashMap<u32, Vec<u16>> { HashMap::new() }
        fn working_dirs(&self, _: &[u32]) -> HashMap<u32, String> { HashMap::new() }
        fn service_managed(&self, _: &[Process]) -> HashSet<u32> { HashSet::new() }
        fn orphan_adopters(&self, _: &[Process]) -> HashSet<u32> { HashSet::new() }
        fn is_system_process(&self, _: &Process) -> bool { false }
        fn quit_app(&self, _: &str) -> io::Result<()> { Ok(()) }
    }

    #[test]
    fn apply_many_stops_everything_with_one_wait() {
        let mut a = Command::new("sleep").arg("60").spawn().unwrap();
        let mut b = Command::new("sh").args(["-c", "trap '' TERM; while :; do sleep 1; done"]).spawn().unwrap();
        std::thread::sleep(Duration::from_millis(300));
        let (fa, fb) = (Fix::Kill(vec![a.id()]), Fix::Kill(vec![b.id()]));
        let started = std::time::Instant::now();
        apply_many(&Nothing, &[&fa, &fb], std::process::id(), Duration::from_millis(400)).unwrap();
        assert!(started.elapsed() < Duration::from_millis(1500));
        assert_eq!(a.wait().unwrap().signal(), Some(libc::SIGTERM));
        assert_eq!(b.wait().unwrap().signal(), Some(libc::SIGKILL));
    }

    #[test]
    fn kill_stops_a_process() {
        let mut child = Command::new("sleep").arg("60").spawn().unwrap();
        apply(&Nothing, &Fix::Kill(vec![child.id()]), std::process::id(), Duration::from_millis(100)).unwrap();
        let status = child.wait().unwrap();
        assert_eq!(status.signal(), Some(libc::SIGTERM));
    }

    #[test]
    fn kill_escalates_when_a_process_ignores_sigterm() {
        let mut child = Command::new("sh").args(["-c", "trap '' TERM; while :; do sleep 1; done"]).spawn().unwrap();
        std::thread::sleep(Duration::from_millis(300)); // let the trap be installed
        apply(&Nothing, &Fix::Kill(vec![child.id()]), std::process::id(), Duration::from_millis(300)).unwrap();
        assert_eq!(child.wait().unwrap().signal(), Some(libc::SIGKILL));
    }

    #[test]
    fn kill_never_touches_init_or_the_caller() {
        let mut child = Command::new("sleep").arg("60").spawn().unwrap();
        // Pretend the child is the calling tool: it must survive. Pid 1 must be skipped too.
        apply(&Nothing, &Fix::Kill(vec![1, child.id()]), child.id(), Duration::from_millis(50)).unwrap();
        assert!(child.try_wait().unwrap().is_none(), "child must still be running");
        child.kill().unwrap();
        child.wait().unwrap();
    }

    /// Reports a fixed start time for the first reading of each pid and a different one after.
    struct Reused(std::sync::Mutex<HashSet<u32>>);
    impl Platform for Reused {
        fn name(&self) -> &'static str { "reused" }
        fn memory(&self) -> io::Result<Memory> { unimplemented!() }
        fn processes(&self) -> io::Result<Vec<Process>> { Ok(vec![]) }
        fn listening_ports(&self) -> HashMap<u32, Vec<u16>> { HashMap::new() }
        fn working_dirs(&self, _: &[u32]) -> HashMap<u32, String> { HashMap::new() }
        fn service_managed(&self, _: &[Process]) -> HashSet<u32> { HashSet::new() }
        fn orphan_adopters(&self, _: &[Process]) -> HashSet<u32> { HashSet::new() }
        fn is_system_process(&self, _: &Process) -> bool { false }
        fn quit_app(&self, _: &str) -> io::Result<()> { Ok(()) }
        fn start_time(&self, pid: u32) -> Option<u64> {
            Some(if self.0.lock().unwrap().insert(pid) { 1 } else { 2 })
        }
    }

    #[test]
    fn a_running_process_has_a_start_time_and_a_zombie_has_none() {
        let mut child = Command::new("sh").args(["-c", "exit 0"]).spawn().unwrap();
        let pid = child.id();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        // Not waited for yet, so once it exits it stays a zombie.
        while crate::platform::start_time(pid).is_some() && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(unsafe { libc::kill(pid as libc::pid_t, 0) }, 0, "a zombie still answers kill(0)");
        assert_eq!(crate::platform::start_time(pid), None);
        child.wait().unwrap();
        assert!(crate::platform::start_time(std::process::id()).is_some());
    }

    #[test]
    fn a_reused_pid_is_not_sent_sigkill() {
        let mut child = Command::new("sh").args(["-c", "trap '' TERM; while :; do sleep 1; done"]).spawn().unwrap();
        std::thread::sleep(Duration::from_millis(300));
        let p = Reused(Default::default());
        apply(&p, &Fix::Kill(vec![child.id()]), std::process::id(), Duration::from_millis(100)).unwrap();
        assert!(child.try_wait().unwrap().is_none(), "a different process now: must be left running");
        child.kill().unwrap();
        child.wait().unwrap();
    }

    #[test]
    fn run_reports_a_failing_command() {
        let sh = |code: &str| Fix::Run("/bin/sh".into(), vec!["-c".into(), code.into()]);
        assert!(apply(&Nothing, &sh("exit 1"), 0, Duration::ZERO).is_err());
        assert!(apply(&Nothing, &sh("exit 0"), 0, Duration::ZERO).is_ok());
        assert!(apply(&Nothing, &Fix::Run("/no/such/program".into(), vec![]), 0, Duration::ZERO).is_err());
    }
}
