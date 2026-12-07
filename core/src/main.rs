mod apply;
mod ask;
mod disk;
mod engine;
mod model;
mod platform;
mod trash;

use model::{level_for, Finding, Kind, Process, Scan, Status};
use platform::Platform;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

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

fn now_secs() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

fn scan(platform: &impl Platform) -> std::io::Result<Scan> {
    let me = unsafe { libc::getuid() };
    engine::Engine::new().scan(platform, now_secs(), me, std::process::id())
}

fn gib(bytes: u64) -> String {
    format!("{:.1} GiB", bytes as f64 / 1_073_741_824.0)
}

fn print_status(s: &Status) {
    println!("{:?} RAM available: {} / {} ({:.0}%)", level_for(s.memory.free_percent), gib(s.memory.available_bytes), gib(s.memory.total_bytes), s.memory.free_percent);
    println!("{:?} Disk {}: {} free ({:.0}%)", level_for(s.disk.free_percent), s.disk.path, gib(s.disk.available_bytes), s.disk.free_percent);
    for p in s.processes.iter().take(10) {
        let Process { pid, rss_bytes, name, .. } = p;
        println!("  {name:<28} {:>10}  PID {pid}", gib(*rss_bytes));
    }
}

fn icon(kind: Kind) -> &'static str {
    match kind {
        Kind::Ghost => "👻",
        Kind::Agent => "🤖",
        Kind::Idle => "💤",
        Kind::Hot => "🔥",
    }
}

fn print_scan(s: &Scan) {
    for a in &s.apps {
        println!("  {:<20} {:>8}", a.name, engine::size(a.bytes));
    }
    if s.findings.is_empty() {
        println!("\nleftovers: nothing to headbutt ✨");
        return;
    }
    println!("\nleftovers · {} you can free", engine::size(s.freeable_bytes));
    for Finding { id, kind, title, detail, bytes, .. } in &s.findings {
        println!("  {} {title}  {}\n     {detail}\n     → baa-core free {id}", icon(*kind), engine::size(*bytes));
    }
}

/// Long-running mode for UIs: one JSON object per line, `{"status":..,"scan":..}`, every
/// `interval` seconds. The engine lives across ticks, so idle and CPU history builds up.
/// Ends when the reader closes the pipe.
fn watch(platform: &impl Platform, interval: Duration) -> std::io::Result<()> {
    use std::io::Write;
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/"));
    let me = unsafe { libc::getuid() };
    let mut engine = engine::Engine::new();
    let mut out = std::io::stdout().lock();
    loop {
        let line = match (status(platform, &home), engine.scan(platform, now_secs(), me, std::process::id())) {
            (Ok(st), Ok(sc)) => serde_json::json!({ "status": st, "scan": sc }),
            (Err(e), _) | (_, Err(e)) => serde_json::json!({ "error": e.to_string() }),
        };
        writeln!(out, "{line}")?;
        out.flush()?;
        std::thread::sleep(interval);
    }
}

fn home_dir() -> PathBuf {
    std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/"))
}

fn disk_scanner<'a>(platform: &'a dyn Platform, home: &PathBuf) -> disk::Scanner<'a> {
    disk::Scanner { platform, home: home.clone(), now: SystemTime::now(), opts: disk::Opts::default(), cleaned_models: disk::load_cleaned(home) }
}

fn print_disk(s: &model::DiskScan) {
    if s.junk.is_empty() {
        println!("disk: nothing worth clearing ✨");
        return;
    }
    println!("disk · {} you can clear", engine::size(s.reclaimable_bytes));
    for j in &s.junk {
        let tag = if j.review { " [review]" } else { "" };
        let blocked = j.blocked_by.as_deref().map(|b| format!(" ({b})")).unwrap_or_default();
        println!("  {} {}  {}{tag}{blocked}\n     {}\n     → baa-core clean {}", j.icon, j.title, engine::size(j.bytes), j.detail, j.id);
    }
}

fn usage() -> ExitCode {
    eprintln!("usage: baa-core status [--json]\n       baa-core scan [--json]\n       baa-core watch [--interval SECONDS]\n       baa-core free <id|all>\n       baa-core disk [--json]\n       baa-core space [--json]\n       baa-core clean <id|all>   (all skips review items)\n       baa-core ask [--json]     (opt-in: asks your claude/pi CLI which big folders are safe)");
    ExitCode::from(2)
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let json = args.iter().any(|a| a == "--json");
    let platform = platform::current();
    let result: std::io::Result<()> = match args.first().map(String::as_str) {
        Some("status") => {
            let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/"));
            status(&platform, &home).map(|s| {
                if json {
                    println!("{}", serde_json::to_string_pretty(&s).expect("status is serializable"));
                } else {
                    print_status(&s);
                }
            })
        }
        Some("scan") => scan(&platform).map(|s| {
            if json {
                println!("{}", serde_json::to_string_pretty(&s).expect("scan is serializable"));
            } else {
                print_scan(&s);
            }
        }),
        Some("free") => match args.get(1) {
            None => return usage(),
            Some(target) => scan(&platform).and_then(|s| {
                let chosen: Vec<&Finding> = s.findings.iter().filter(|f| target == "all" || &f.id == target).collect();
                if chosen.is_empty() {
                    return Err(std::io::Error::new(std::io::ErrorKind::NotFound, format!("no leftover with id '{target}' (run `baa-core scan`)")));
                }
                for f in chosen {
                    apply::apply(&platform, &f.fix, std::process::id(), Duration::from_secs(4))?;
                    println!("freed {} ({})", f.title, engine::size(f.bytes));
                }
                Ok(())
            }),
        },
        Some("disk") => {
            let home = home_dir();
            let s = disk_scanner(&platform, &home).scan();
            if json { println!("{}", serde_json::to_string_pretty(&s).expect("serializable")); } else { print_disk(&s); }
            Ok(())
        }
        Some("space") => {
            let home = home_dir();
            let s = disk_scanner(&platform, &home).space();
            if json {
                println!("{}", serde_json::to_string_pretty(&s).expect("serializable"));
            } else {
                for d in s { println!("  {:>9}  {}", engine::size(d.bytes), d.path); }
            }
            Ok(())
        }
        Some("clean") => match args.get(1) {
            None => return usage(),
            Some(target) => {
                let home = home_dir();
                let scan = disk_scanner(&platform, &home).scan();
                let chosen: Vec<&model::Junk> = scan.junk.iter().filter(|j| if target == "all" { !j.review && j.blocked_by.is_none() } else { &j.id == target }).collect();
                if chosen.is_empty() {
                    eprintln!("baa-core: nothing to clean for '{target}' (run `baa-core disk`)");
                    return ExitCode::FAILURE;
                }
                let mut failed = false;
                for j in chosen {
                    match disk::clean(&platform, &home, j) {
                        Ok(()) => println!("cleared {} ({})", j.title, engine::size(j.bytes)),
                        Err(e) => { eprintln!("baa-core: {e}"); failed = true; }
                    }
                }
                return if failed { ExitCode::FAILURE } else { ExitCode::SUCCESS };
            }
        },
        Some("ask") => {
            let home = home_dir();
            let space = disk_scanner(&platform, &home).space();
            ask::ask(&home, &space, Duration::from_secs(150)).map_err(std::io::Error::other).map(|v| {
                if json {
                    println!("{}", serde_json::to_string_pretty(&v).expect("serializable"));
                } else {
                    for x in v { println!("  {:<8} {:>9}  {}  ({})\n           {}", x.verdict, engine::size(x.bytes), x.name, x.path, x.why); }
                }
            })
        }
        Some("watch") => {
            let secs = args.iter().position(|a| a == "--interval").and_then(|i| args.get(i + 1)).and_then(|v| v.parse::<f64>().ok()).unwrap_or(10.0);
            watch(&platform, Duration::from_secs_f64(secs.max(1.0)))
        }
        _ => return usage(),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("baa-core: {e}");
            ExitCode::FAILURE
        }
    }
}
