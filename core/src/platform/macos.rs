//! macOS probes. Written from the existing Swift code (`Mem`, `readProcs`).
use super::{lsof, Platform};
use crate::model::{Memory, Process};
use std::collections::{HashMap, HashSet};
use std::io;
use std::process::Command;

#[derive(Clone, Copy)]
pub struct MacOs;

mod cf {
    use std::ffi::c_void;
    pub type CFTypeRef = *const c_void;
    #[link(name = "CoreFoundation", kind = "framework")]
    extern "C" {
        pub static kCFURLVolumeAvailableCapacityForImportantUsageKey: CFTypeRef;
        pub fn CFURLCreateFromFileSystemRepresentation(alloc: CFTypeRef, buffer: *const u8, len: isize, is_dir: u8) -> CFTypeRef;
        pub fn CFURLCopyResourcePropertyForKey(url: CFTypeRef, key: CFTypeRef, value: *mut CFTypeRef, error: *mut CFTypeRef) -> u8;
        pub fn CFNumberGetValue(number: CFTypeRef, kind: isize, value: *mut c_void) -> u8;
        pub fn CFRelease(cf: CFTypeRef);
    }
    pub const K_CF_NUMBER_SINT64_TYPE: isize = 4;
}

/// Free space as Finder and the Swift app count it: what statvfs reports plus what macOS can
/// reclaim on demand (purgeable files, local snapshots, caches). Without it the core shows tens
/// of gigabytes less than the menu bar app and warns too early.
pub(super) fn available_for_important_use(path: &std::path::Path) -> Option<u64> {
    use std::os::unix::ffi::OsStrExt;
    let bytes = path.as_os_str().as_bytes();
    unsafe {
        let url = cf::CFURLCreateFromFileSystemRepresentation(std::ptr::null(), bytes.as_ptr(), bytes.len() as isize, 1);
        if url.is_null() {
            return None;
        }
        let mut value: cf::CFTypeRef = std::ptr::null();
        let ok = cf::CFURLCopyResourcePropertyForKey(url, cf::kCFURLVolumeAvailableCapacityForImportantUsageKey, &mut value, std::ptr::null_mut());
        cf::CFRelease(url);
        if ok == 0 || value.is_null() {
            return None;
        }
        let mut n: i64 = 0;
        let read = cf::CFNumberGetValue(value, cf::K_CF_NUMBER_SINT64_TYPE, &mut n as *mut i64 as *mut std::ffi::c_void);
        cf::CFRelease(value);
        (read != 0 && n > 0).then_some(n as u64)
    }
}

/// The kernel's record of `pid`: start time in microseconds since 1970. It cannot be read for a
/// zombie (the call fails), and `pbi_status` says so if the process exits in between.
pub(super) fn start_time(pid: u32) -> Option<u64> {
    let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
    let size = std::mem::size_of::<libc::proc_bsdinfo>() as libc::c_int;
    let buffer = &mut info as *mut libc::proc_bsdinfo as *mut libc::c_void;
    let n = unsafe { libc::proc_pidinfo(pid as libc::c_int, libc::PROC_PIDTBSDINFO, 0, buffer, size) };
    (n == size && info.pbi_status != libc::SZOMB).then(|| info.pbi_start_tvsec * 1_000_000 + info.pbi_start_tvusec)
}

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
            swap_used_bytes: Command::new("/usr/sbin/sysctl")
                .args(["-n", "vm.swapusage"])
                .output()
                .ok()
                .map(|o| super::parse_swap_used(&String::from_utf8_lossy(&o.stdout)))
                .unwrap_or(0),
        })
    }

    fn processes(&self) -> io::Result<Vec<Process>> {
        let uid = unsafe { libc::getuid() };
        // `command` must be the last column: macOS `ps` cuts every column but the last to a fixed
        // width (e.g. `comm` becomes `/Applications/Cl`). So there is no `comm` here; the name
        // comes from the kernel instead.
        let out = Command::new("/bin/ps")
            .args(["-axww", "-o", "pid=,ppid=,uid=,rss=,etime=,time=,%cpu=,command="])
            .output()?;
        let mut procs: Vec<Process> =
            parse_ps(&String::from_utf8_lossy(&out.stdout)).into_iter().filter(|p| p.uid == uid).collect();
        for p in &mut procs {
            if let Some(path) = executable_path(p.pid) {
                p.exe = path;
            }
            // Physical footprint is what Activity Monitor shows and includes compressed memory.
            if let Some(bytes) = footprint(p.pid) {
                p.mem_bytes = bytes;
            }
            // A program started by bare name (`claude --continue`) keeps that name: its file may be
            // called something unhelpful, like Claude Code's `versions/2.1.327`. Otherwise argv[0] is
            // a path that may contain spaces, so the kernel's path is the reliable source.
            let started_by_bare_name = !p.name.is_empty() && !p.command.starts_with('/') && p.command.starts_with(p.name.as_str());
            if started_by_bare_name {
                continue;
            }
            if let Some(name) = p.exe.rsplit('/').next().filter(|n| !n.is_empty()) {
                p.name = name.to_string();
            }
        }
        Ok(procs)
    }

    fn listening_ports(&self) -> HashMap<u32, Vec<u16>> {
        let uid = unsafe { libc::getuid() }.to_string();
        let out = Command::new("/usr/sbin/lsof")
            .args(["-nP", "-iTCP", "-sTCP:LISTEN", "-a", "-u", &uid, "-Fpn"])
            .output();
        out.map(|o| lsof::parse_ports(&String::from_utf8_lossy(&o.stdout))).unwrap_or_default()
    }

    fn working_dirs(&self, pids: &[u32]) -> HashMap<u32, String> {
        if pids.is_empty() {
            return HashMap::new();
        }
        let list = pids.iter().map(u32::to_string).collect::<Vec<_>>().join(",");
        let out = Command::new("/usr/sbin/lsof").args(["-a", "-d", "cwd", "-p", &list, "-Fpn"]).output();
        out.map(|o| lsof::parse_cwds(&String::from_utf8_lossy(&o.stdout))).unwrap_or_default()
    }

    fn service_managed(&self, _procs: &[Process]) -> HashSet<u32> {
        let out = Command::new("/bin/launchctl").arg("list").output();
        out.map(|o| parse_launchctl(&String::from_utf8_lossy(&o.stdout))).unwrap_or_default()
    }

    fn orphan_adopters(&self, _procs: &[Process]) -> HashSet<u32> {
        HashSet::from([1])
    }

    fn is_system_process(&self, p: &Process) -> bool {
        // Programs started by bare name are almost always macOS agents.
        if !p.exe.starts_with('/') {
            return true;
        }
        const SYSTEM: [&str; 9] = [
            "/System/", "/usr/libexec/", "/usr/sbin/", "/sbin/", "/Library/Apple/", "/Library/Developer/",
            "/Library/PrivilegedHelperTools/", "/Library/Application Support/", "/private/",
        ];
        SYSTEM.iter().any(|prefix| p.exe.starts_with(prefix))
            || [".app/", ".xpc/", ".framework/"].iter().any(|part| p.exe.contains(part))
    }

    fn quit_app(&self, name: &str) -> io::Result<()> {
        let status = Command::new("/usr/bin/osascript").args(["-e", &format!("quit app \"{name}\"")]).status()?;
        if status.success() {
            Ok(())
        } else {
            Err(io::Error::other(format!("could not quit {name}")))
        }
    }
}

/// `launchctl list` prints `PID\tStatus\tLabel`; the PID column is `-` for jobs not running.
pub(crate) fn parse_launchctl(text: &str) -> HashSet<u32> {
    text.lines().filter_map(|l| l.split('\t').next()?.trim().parse().ok()).collect()
}

/// Physical footprint, as Activity Monitor shows it. `None` for processes we cannot inspect.
fn footprint(pid: u32) -> Option<u64> {
    let mut info: libc::rusage_info_v4 = unsafe { std::mem::zeroed() };
    // The kernel writes the struct itself through this pointer (C: `(rusage_info_t *)&info`).
    let buffer = &mut info as *mut libc::rusage_info_v4 as *mut libc::rusage_info_t;
    let ok = unsafe { libc::proc_pid_rusage(pid as libc::c_int, libc::RUSAGE_INFO_V4, buffer) };
    (ok == 0).then_some(info.ri_phys_footprint)
}

fn sysctl<T: std::str::FromStr>(name: &str) -> io::Result<T> {
    let out = Command::new("/usr/sbin/sysctl").args(["-n", name]).output()?;
    String::from_utf8_lossy(&out.stdout)
        .trim()
        .parse()
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, format!("sysctl {name} unreadable")))
}

/// Full path of the process's executable, from the kernel. Spaces kept, never cut.
/// `None` when the process is gone or not readable by us.
pub(crate) fn executable_path(pid: u32) -> Option<String> {
    let mut buf = vec![0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    let len = unsafe { libc::proc_pidpath(pid as libc::c_int, buf.as_mut_ptr().cast(), buf.len() as u32) };
    if len <= 0 {
        return None;
    }
    buf.truncate(len as usize);
    Some(String::from_utf8_lossy(&buf).into_owned())
}


/// `time` looks like `[h:]mm:ss.cc` (CPU time).
pub(crate) fn parse_clock(text: &str) -> f64 {
    text.split(':').fold(0.0, |acc, part| acc * 60.0 + part.parse::<f64>().unwrap_or(0.0))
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

/// Splits off `n` whitespace-separated fields and returns them with the rest of the line untouched.
fn split_fields<const N: usize>(line: &str) -> Option<([&str; N], &str)> {
    let mut fields = [""; N];
    let mut rest = line;
    for field in &mut fields {
        rest = rest.trim_start();
        let end = rest.find(char::is_whitespace)?;
        *field = &rest[..end];
        rest = &rest[end..];
    }
    Some((fields, rest.trim()))
}

/// Parses `ps -o pid=,ppid=,uid=,rss=,etime=,time=,%cpu=,command=`. `name` is a best guess from the command
/// line (wrong when the executable path has spaces); `processes` replaces it with the real one.
pub(crate) fn parse_ps(text: &str) -> Vec<Process> {
    text.lines()
        .filter_map(|line| {
            let ([pid, ppid, uid, rss_kb, etime, cpu_time, pcpu], command) = split_fields::<7>(line)?;
            // `ps` prints `(name)` when it cannot read the arguments: a process still starting up,
            // exiting, or a zombie. That is not a command line, and `name` there may be cut short.
            let hidden = command.len() >= 2 && command.starts_with('(') && command.ends_with(')');
            let (argv0, command) = if hidden {
                (&command[1..command.len() - 1], "")
            } else {
                (command.split_whitespace().next().unwrap_or(""), command)
            };
            Some(Process {
                pid: pid.parse().ok()?,
                ppid: ppid.parse().ok()?,
                uid: uid.parse().ok()?,
                rss_bytes: rss_kb.parse::<u64>().ok()? * 1024,
                elapsed_secs: parse_etime(etime),
                name: argv0.rsplit('/').next().unwrap_or(argv0).to_string(),
                exe: String::new(),
                command: command.to_string(),
                mem_bytes: rss_kb.parse::<u64>().ok()? * 1024,
                cpu_secs: parse_clock(cpu_time),
                cpu_percent: pcpu.parse().ok()?,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn etime_formats() {
        assert_eq!(parse_etime("05:09"), 309);
        assert_eq!(parse_etime("01:02:03"), 3723);
        assert_eq!(parse_etime("2-00:00:10"), 172_810);
    }

    /// Lines as macOS `ps -axo pid=,ppid=,uid=,rss=,etime=,command=` prints them.
    const PS_OUTPUT: &str = "\
42961     1   501 534224 13-15:48:39  4:05.12  0.3 /System/Library/Frameworks/Virtualization.framework/Versions/A/XPCServices/com.apple.Virtualization.VirtualMachine.xpc/Contents/MacOS/com.apple.Virtualization.VirtualMachine
77767 77696   501 503792    01:33:53 12:00.50 25.5 /Applications/Claude.app/Contents/Frameworks/Claude Helper (Renderer).app/Contents/MacOS/Claude Helper (Renderer) --type=renderer --lang=en-US
85800 83436   501 226272 18-17:57:02 1:02:03.00  0.0 claude --continue
  412     1     0  20480    01:00:00  0:00.10  0.0 /usr/bin/node  server.js   --port  8080
    1     0     0  12000 30-00:00:00  9:59.99  0.1 /sbin/launchd
";

    #[test]
    fn ps_output_parses_every_line() {
        let p = parse_ps(PS_OUTPUT);
        assert_eq!(p.iter().map(|p| p.pid).collect::<Vec<_>>(), [42961, 77767, 85800, 412, 1]);
        assert_eq!((p[0].ppid, p[0].uid, p[0].rss_bytes), (1, 501, 534_224 * 1024));
        assert_eq!(p[0].elapsed_secs, 13 * 86_400 + 15 * 3600 + 48 * 60 + 39);
        assert_eq!(p[2].elapsed_secs, 18 * 86_400 + 17 * 3600 + 57 * 60 + 2);
    }

    #[test]
    fn command_is_kept_whole() {
        let p = parse_ps(PS_OUTPUT);
        // Long paths are not cut, spaces inside the path survive, spacing between arguments is kept.
        assert_eq!(
            p[0].command,
            "/System/Library/Frameworks/Virtualization.framework/Versions/A/XPCServices/com.apple.Virtualization.VirtualMachine.xpc/Contents/MacOS/com.apple.Virtualization.VirtualMachine"
        );
        assert_eq!(
            p[1].command,
            "/Applications/Claude.app/Contents/Frameworks/Claude Helper (Renderer).app/Contents/MacOS/Claude Helper (Renderer) --type=renderer --lang=en-US"
        );
        assert_eq!(p[3].command, "/usr/bin/node  server.js   --port  8080");
        assert_eq!(p[4].command, "/sbin/launchd");
    }

    #[test]
    fn fallback_name_is_never_truncated() {
        let p = parse_ps(PS_OUTPUT);
        assert_eq!(p[0].name, "com.apple.Virtualization.VirtualMachine");
        assert_eq!(p[2].name, "claude");
        assert_eq!(p[3].name, "node");
        assert_eq!(p[4].name, "launchd");
    }

    #[test]
    fn short_or_garbage_lines_are_skipped() {
        assert!(parse_ps("").is_empty());
        assert!(parse_ps("  412     1   501").is_empty());
        assert!(parse_ps("abc 1 501 100 00:01 0:00.01 0.0 /bin/sh").is_empty());
    }

    #[test]
    fn hidden_arguments_are_not_a_command_line() {
        let p = parse_ps("  901   900   501   1024    00:01  0:00.00  0.0 (Baa Test Helper)\n  902     1   501      0    00:02  0:00.00  0.0 (sleep)\n");
        assert_eq!((p[0].name.as_str(), p[0].command.as_str()), ("Baa Test Helper", ""));
        assert_eq!((p[1].name.as_str(), p[1].command.as_str()), ("sleep", ""));
        // A real command that merely contains parentheses is kept.
        let q = parse_ps("  903     1   501   1024    00:01  0:00.00  0.0 /bin/sh -c (true)\n");
        assert_eq!(q[0].command, "/bin/sh -c (true)");
    }

    /// A freshly spawned child is briefly still the test binary (before exec), and `ps` shows it
    /// as `(name)`. Wait until the kernel reports the new executable.
    fn wait_until_running(pid: u32, exe: &std::path::Path) {
        let want = exe.canonicalize().unwrap();
        for _ in 0..200 {
            let path = executable_path(pid).map(|p| std::path::Path::new(&p).canonicalize().ok());
            if path == Some(Some(want.clone())) {
                // exec has happened; give `ps` a moment to see the new arguments too.
                std::thread::sleep(std::time::Duration::from_millis(20));
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!("child {pid} never started {}", exe.display());
    }

    #[test]
    fn executable_path_of_this_process_is_full_length() {
        let exe = std::env::current_exe().unwrap().canonicalize().unwrap();
        let name = exe.file_name().unwrap().to_str().unwrap();
        assert!(name.len() > 16, "test binary name should be longer than ps's comm column");
        let path = executable_path(std::process::id()).unwrap();
        assert_eq!(std::path::Path::new(&path).canonicalize().unwrap(), exe);
    }

    #[test]
    fn executable_path_of_missing_process_is_none() {
        assert_eq!(executable_path(u32::MAX >> 1), None);
    }

    /// Arguments that make a copy of this test binary run only `helper_sleeps`.
    const HELPER_ARGS: [&str; 4] = ["--exact", "platform::macos::tests::helper_sleeps", "--ignored", "--quiet"];

    /// Not a real test: the body of the helper process the live tests start.
    #[test]
    #[ignore]
    fn helper_sleeps() {
        if std::env::var_os("BAA_TEST_HELPER").is_some() {
            std::thread::sleep(std::time::Duration::from_secs(30));
        }
    }

    /// Starts a copy of this test binary, named `file_name`, as the helper. A copy of a system
    /// binary such as /bin/sleep will not do: macOS may kill Apple binaries run from elsewhere.
    fn spawn_helper(dir_name: &str, file_name: &str, arg0: Option<&str>) -> (std::process::Child, PathBuf, PathBuf) {
        use std::os::unix::process::CommandExt;
        let dir: PathBuf = std::env::temp_dir().join(format!("{dir_name} {}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let exe = dir.join(file_name);
        std::fs::copy(std::env::current_exe().unwrap(), &exe).unwrap();
        let mut cmd = Command::new(&exe);
        if let Some(name) = arg0 {
            cmd.arg0(name);
        }
        let child = cmd.args(HELPER_ARGS).env("BAA_TEST_HELPER", "1").spawn().unwrap();
        wait_until_running(child.id(), &exe);
        (child, exe, dir)
    }

    fn list_then_stop(mut child: std::process::Child, dir: &std::path::Path) -> (u32, Vec<Process>) {
        let procs = MacOs.processes();
        let _ = child.kill();
        let _ = child.wait();
        let _ = std::fs::remove_dir_all(dir);
        (child.id(), procs.unwrap())
    }

    /// The helper's path has spaces and is longer than 16 characters.
    #[test]
    fn live_processes_report_names_with_spaces() {
        let (child, exe, dir) = spawn_helper("baa core test", "Baa Test Helper (Spaces)", None);
        let (pid, procs) = list_then_stop(child, &dir);

        let me = procs.iter().find(|p| p.pid == pid).expect("helper is listed");
        assert_eq!(me.name, "Baa Test Helper (Spaces)");
        assert_eq!(me.command, format!("{} {}", exe.display(), HELPER_ARGS.join(" ")));
        assert_eq!(me.ppid, std::process::id());
        assert!(me.rss_bytes > 0);
        assert!(procs.iter().all(|p| !p.name.is_empty()), "every process has a name");
    }

    /// Like Claude Code: the file is named after a version, but it was started as `baa-alias`.
    #[test]
    fn live_processes_prefer_the_name_a_program_was_started_as() {
        let (child, _exe, dir) = spawn_helper("baa-core-alias", "2.1.327", Some("baa-alias"));
        let (pid, procs) = list_then_stop(child, &dir);

        let me = procs.iter().find(|p| p.pid == pid).expect("helper is listed");
        assert_eq!(me.name, "baa-alias");
        assert_eq!(me.command, format!("baa-alias {}", HELPER_ARGS.join(" ")));
    }

    #[test]
    fn cpu_columns_parse() {
        let p = parse_ps(PS_OUTPUT);
        assert_eq!((p[1].cpu_secs, p[1].cpu_percent), (720.5, 25.5));
        assert_eq!(p[2].cpu_secs, 3723.0);
        assert_eq!(p[0].mem_bytes, 534_224 * 1024);
    }

    #[test]
    fn clock_formats() {
        assert_eq!(parse_clock("0:05.50"), 5.5);
        assert_eq!(parse_clock("1:02:03.00"), 3723.0);
    }

    #[test]
    fn launchctl_pids_skip_dashes() {
        let pids = parse_launchctl("PID\tStatus\tLabel\n501\t0\tcom.apple.Dock\n-\t0\tcom.example.idle\n88\t0\tcom.example.agent\n");
        assert_eq!(pids, HashSet::from([501, 88]));
    }

    #[test]
    fn footprint_of_this_process_is_positive() {
        assert!(footprint(std::process::id()).unwrap() > 0);
    }

    #[test]
    fn executable_path_of_this_process_is_absolute() {
        assert!(executable_path(std::process::id()).unwrap().starts_with('/'));
    }
}
