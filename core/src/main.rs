mod model;
mod platform;

use model::{level_for, Process, Status};
use platform::Platform;
use std::path::PathBuf;
use std::process::ExitCode;

fn status(platform: &impl Platform, disk_path: &std::path::Path) -> std::io::Result<Status> {
    let mut processes = platform.processes()?;
    processes.sort_by(|a, b| b.rss_bytes.cmp(&a.rss_bytes));
    Ok(Status {
        platform: platform.name(),
        memory: platform.memory()?,
        disk: platform::disk(disk_path)?,
        processes,
    })
}

fn gib(bytes: u64) -> String {
    format!("{:.1} GiB", bytes as f64 / 1_073_741_824.0)
}

fn print_text(s: &Status) {
    println!("{:?} RAM available: {} / {} ({:.0}%)", level_for(s.memory.free_percent), gib(s.memory.available_bytes), gib(s.memory.total_bytes), s.memory.free_percent);
    println!("{:?} Disk {}: {} free ({:.0}%)", level_for(s.disk.free_percent), s.disk.path, gib(s.disk.available_bytes), s.disk.free_percent);
    for p in s.processes.iter().take(10) {
        let Process { pid, rss_bytes, name, .. } = p;
        println!("  {name:<28} {:>10}  PID {pid}", gib(*rss_bytes));
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let json = args.iter().any(|a| a == "--json");
    if args.first().map(String::as_str) != Some("status") {
        eprintln!("usage: baa-core status [--json]");
        return ExitCode::from(2);
    }
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/"));
    match status(&platform::current(), &home) {
        Ok(s) if json => {
            println!("{}", serde_json::to_string_pretty(&s).expect("status is serializable"));
            ExitCode::SUCCESS
        }
        Ok(s) => {
            print_text(&s);
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("baa-core: {e}");
            ExitCode::FAILURE
        }
    }
}
