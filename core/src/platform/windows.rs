//! Windows: memory and processes from the Win32 API, listening ports from `netstat`.
//! What Windows does not offer cheaply (working directories, command lines of other processes,
//! a service manager that adopts orphans) is reported as empty, which only ever hides a finding.
use super::winparse::{is_system, parse_netstat};
use super::Platform;
use crate::model::{percent, Memory, Process};
use std::collections::{HashMap, HashSet};
use std::io;
use std::os::windows::process::CommandExt;
use std::process::{Command, Stdio};
use windows_sys::Win32::Foundation::{CloseHandle, FILETIME, HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX};
use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows_sys::Win32::System::Threading::{
    GetExitCodeProcess, GetProcessTimes, OpenProcess, QueryFullProcessImageNameW, TerminateProcess,
    PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE,
};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const STILL_ACTIVE: u32 = 259;

#[derive(Clone, Copy)]
pub struct Windows;

impl Platform for Windows {
    fn name(&self) -> &'static str {
        "windows"
    }

    fn gpus(&self) -> Vec<crate::gpu::Gpu> {
        crate::gpu::nvidia()
    }

    fn memory(&self) -> io::Result<Memory> {
        let mut m: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
        m.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
        if unsafe { GlobalMemoryStatusEx(&mut m) } == 0 {
            return Err(io::Error::last_os_error());
        }
        // Commit charge beyond what physical memory holds is what Windows has put in the page file.
        let commit_used = m.ullTotalPageFile.saturating_sub(m.ullAvailPageFile);
        let physical_used = m.ullTotalPhys.saturating_sub(m.ullAvailPhys);
        Ok(Memory {
            total_bytes: m.ullTotalPhys,
            available_bytes: m.ullAvailPhys,
            free_percent: percent(m.ullAvailPhys, m.ullTotalPhys),
            swap_used_bytes: commit_used.saturating_sub(physical_used),
        })
    }

    fn processes(&self) -> io::Result<Vec<Process>> {
        let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
        if snapshot == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        let now = now_filetime();
        let mut found = Vec::new();
        let mut entry: PROCESSENTRY32W = unsafe { std::mem::zeroed() };
        entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        let mut ok = unsafe { Process32FirstW(snapshot, &mut entry) } != 0;
        while ok {
            if let Some(p) = read_process(&entry, now) {
                found.push(p);
            }
            ok = unsafe { Process32NextW(snapshot, &mut entry) } != 0;
        }
        unsafe { CloseHandle(snapshot) };
        Ok(found)
    }

    fn listening_ports(&self) -> HashMap<u32, Vec<u16>> {
        let mut out: HashMap<u32, Vec<u16>> = HashMap::new();
        for proto in ["tcp", "tcpv6"] {
            let Ok(o) = Command::new("netstat").args(["-ano", "-p", proto]).creation_flags(CREATE_NO_WINDOW).stdin(Stdio::null()).output() else { continue };
            for (pid, port) in parse_netstat(&String::from_utf8_lossy(&o.stdout)) {
                let ports = out.entry(pid).or_default();
                if !ports.contains(&port) {
                    ports.push(port);
                }
            }
        }
        out
    }

    fn working_dirs(&self, _pids: &[u32]) -> HashMap<u32, String> {
        HashMap::new()
    }

    fn service_managed(&self, _procs: &[Process]) -> HashSet<u32> {
        HashSet::new()
    }

    fn orphan_adopters(&self, _procs: &[Process]) -> HashSet<u32> {
        // Windows never re-parents: a child keeps pointing at a dead parent's pid, so there is no
        // "adopted by init" signal to detect orphans with.
        HashSet::new()
    }

    fn is_system_process(&self, p: &Process) -> bool {
        is_system(&p.exe, &p.name)
    }

    fn quit_app(&self, name: &str) -> io::Result<()> {
        // Without /F this asks the app's windows to close, like the macOS "quit" does.
        let image = if name.to_ascii_lowercase().ends_with(".exe") { name.to_string() } else { format!("{name}.exe") };
        Command::new("taskkill").args(["/IM", &image]).creation_flags(CREATE_NO_WINDOW).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status().map(|_| ())
    }
}

fn open(pid: u32, access: u32) -> Option<HANDLE> {
    let h = unsafe { OpenProcess(access, 0, pid) };
    if h.is_null() { None } else { Some(h) }
}

fn ticks(f: FILETIME) -> u64 {
    ((f.dwHighDateTime as u64) << 32) | f.dwLowDateTime as u64
}

/// 100 ns ticks since 1601, which is what FILETIME counts.
fn now_filetime() -> u64 {
    let since_unix = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos() / 100).unwrap_or(0) as u64;
    since_unix + 116_444_736_000_000_000
}

struct Times {
    created: u64,
    cpu_secs: f64,
}

fn times(h: HANDLE) -> Option<Times> {
    let zero = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
    let (mut created, mut exited, mut kernel, mut user) = (zero, zero, zero, zero);
    if unsafe { GetProcessTimes(h, &mut created, &mut exited, &mut kernel, &mut user) } == 0 {
        return None;
    }
    Some(Times { created: ticks(created), cpu_secs: (ticks(kernel) + ticks(user)) as f64 / 1e7 })
}

fn read_process(entry: &PROCESSENTRY32W, now: u64) -> Option<Process> {
    let pid = entry.th32ProcessID;
    if pid == 0 {
        return None;
    }
    // Processes this user may not inspect (other users, protected system ones) cannot be opened.
    let h = open(pid, PROCESS_QUERY_LIMITED_INFORMATION)?;
    let result = (|| {
        let t = times(h)?;
        let mut mem: PROCESS_MEMORY_COUNTERS_EX = unsafe { std::mem::zeroed() };
        mem.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32;
        if unsafe { K32GetProcessMemoryInfo(h, &mut mem as *mut _ as *mut _, mem.cb) } == 0 {
            return None;
        }
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let exe = if unsafe { QueryFullProcessImageNameW(h, 0, buf.as_mut_ptr(), &mut len) } != 0 {
            String::from_utf16_lossy(&buf[..len as usize])
        } else {
            String::new()
        };
        let name_len = entry.szExeFile.iter().position(|c| *c == 0).unwrap_or(entry.szExeFile.len());
        let name = String::from_utf16_lossy(&entry.szExeFile[..name_len]);
        let elapsed = now.saturating_sub(t.created) as f64 / 1e7;
        Some(Process {
            pid,
            ppid: entry.th32ParentProcessID,
            uid: 0,
            rss_bytes: mem.WorkingSetSize as u64,
            elapsed_secs: elapsed as u64,
            name,
            exe,
            command: String::new(),
            mem_bytes: mem.PrivateUsage as u64,
            cpu_secs: t.cpu_secs,
            cpu_percent: if elapsed > 0.0 { t.cpu_secs * 100.0 / elapsed } else { 0.0 },
        })
    })();
    unsafe { CloseHandle(h) };
    result
}

/// Creation time, or None once the process has exited.
pub fn start_time(pid: u32) -> Option<u64> {
    let h = open(pid, PROCESS_QUERY_LIMITED_INFORMATION)?;
    let mut code = 0u32;
    let alive = unsafe { GetExitCodeProcess(h, &mut code) } != 0 && code == STILL_ACTIVE;
    let created = if alive { times(h).map(|t| t.created) } else { None };
    unsafe { CloseHandle(h) };
    created
}

/// Ask a process to close, like `taskkill /PID` without /F; Windows has no SIGTERM.
pub fn terminate(pid: u32) {
    let _ = Command::new("taskkill").args(["/PID", &pid.to_string()]).creation_flags(CREATE_NO_WINDOW).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status();
}

pub fn kill(pid: u32) {
    if let Some(h) = open(pid, PROCESS_TERMINATE) {
        unsafe {
            TerminateProcess(h, 1);
            CloseHandle(h);
        }
    }
}
