//! GPU memory. NVIDIA only for now, read through `nvidia-smi`. Parsing is shared and tested everywhere;
//! only the Linux adapter calls the query.
use serde::Serialize;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct GpuProc {
    pub pid: u32,
    pub name: String,
    pub used_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Gpu {
    pub uuid: String,
    pub name: String,
    pub total_bytes: u64,
    pub free_bytes: u64,
    /// 0..=100, how busy the GPU is right now.
    pub utilization: u32,
    /// Biggest first.
    pub processes: Vec<GpuProc>,
}

impl Gpu {
    pub fn free_percent(&self) -> f64 {
        if self.total_bytes == 0 {
            return 100.0;
        }
        100.0 * self.free_bytes as f64 / self.total_bytes as f64
    }
}

const MIB: u64 = 1_048_576;

/// `--query-gpu=uuid,name,memory.total,memory.free,utilization.gpu` and
/// `--query-compute-apps=gpu_uuid,pid,process_name,used_memory`, both `--format=csv,noheader,nounits`.
pub fn parse(devices: &str, apps: &str) -> Vec<Gpu> {
    let mut gpus: Vec<Gpu> = devices
        .lines()
        .filter_map(|line| {
            let f: Vec<&str> = line.split(',').map(str::trim).collect();
            if f.len() < 5 {
                return None;
            }
            Some(Gpu {
                uuid: f[0].to_string(),
                name: f[1].to_string(),
                total_bytes: f[2].parse::<u64>().ok()? * MIB,
                free_bytes: f[3].parse::<u64>().ok()? * MIB,
                utilization: f[4].parse().unwrap_or(0),
                processes: Vec::new(),
            })
        })
        .collect();
    for line in apps.lines() {
        let f: Vec<&str> = line.split(',').map(str::trim).collect();
        if f.len() < 4 {
            continue;
        }
        let (Ok(pid), Ok(used)) = (f[1].parse::<u32>(), f[3].parse::<u64>()) else { continue };
        if let Some(g) = gpus.iter_mut().find(|g| g.uuid == f[0]) {
            let name = f[2].rsplit('/').next().unwrap_or(f[2]).to_string();
            g.processes.push(GpuProc { pid, name, used_bytes: used * MIB });
        }
    }
    for g in &mut gpus {
        g.processes.sort_by(|a, b| b.used_bytes.cmp(&a.used_bytes));
    }
    gpus
}

#[allow(dead_code)] // only the Linux adapter queries it
fn smi(args: &[&str]) -> Option<String> {
    let mut child = Command::new("nvidia-smi")
        .args(args)
        .arg("--format=csv,noheader,nounits")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()
        .ok()?;
    let mut out = child.stdout.take()?;
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut text = String::new();
        let _ = std::io::Read::read_to_string(&mut out, &mut text);
        let _ = tx.send(text);
    });
    // A wedged driver must not freeze the service.
    match rx.recv_timeout(Duration::from_secs(3)) {
        Ok(text) => child.wait().ok().filter(|s| s.success()).map(|_| text),
        Err(_) => {
            let _ = child.kill();
            let _ = child.wait();
            None
        }
    }
}

/// Every NVIDIA GPU, or none when there is no driver, no card, or the driver is out of step.
#[allow(dead_code)] // only the Linux adapter queries it
pub fn nvidia() -> Vec<Gpu> {
    let Some(devices) = smi(&["--query-gpu=uuid,name,memory.total,memory.free,utilization.gpu"]) else { return Vec::new() };
    let apps = smi(&["--query-compute-apps=gpu_uuid,pid,process_name,used_memory"]).unwrap_or_default();
    parse(&devices, &apps)
}

#[cfg(test)]
mod tests {
    use super::*;

    const DEVICES: &str = "GPU-aaa, NVIDIA GeForce RTX 5080, 16303, 2900, 6\n";
    const APPS: &str = "GPU-aaa, 100, /usr/bin/ptyxis, 141\nGPU-aaa, 200, /opt/llama/llama-server, 9396\nGPU-zzz, 300, other, 5\nGPU-aaa, x, bad, 1\n";

    #[test]
    fn reads_devices_and_sorts_processes_biggest_first() {
        let g = parse(DEVICES, APPS);
        assert_eq!(g.len(), 1);
        assert_eq!(g[0].name, "NVIDIA GeForce RTX 5080");
        assert_eq!(g[0].total_bytes, 16303 * MIB);
        assert_eq!(g[0].utilization, 6);
        let names: Vec<&str> = g[0].processes.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, ["llama-server", "ptyxis"], "short names, biggest first, unknown gpu and bad rows skipped");
        assert!((g[0].free_percent() - 17.8).abs() < 0.1);
    }

    #[test]
    fn garbage_is_no_gpu() {
        assert!(parse("Failed to initialize NVML: Driver/library version mismatch", "").is_empty());
        assert!(parse("", "").is_empty());
    }
}
