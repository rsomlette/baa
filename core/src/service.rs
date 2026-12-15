//! `baa-core watch`: the long-running brain behind a UI. It reads memory and leftovers on a timer,
//! decides what the user should hear about, and keeps the score and settings. A UI only has to
//! draw what it is sent and forward button presses.
//!
//! Output, one JSON object per line: `state` (the whole picture, after every change), `notice`
//! (something to notify), `toast` (a short confirmation), `sheared` (a free just worked).
//! Input, one command per line: `free <id>`, `free-all`, `clean <id>`, `disk-scan`,
//! `usage`, `usage-in <row>`, `usage-up`, `space`, `ask`, `set warn|crit <n>`, `set trend|muted|bar-icon on|off`, `set bar ram:both,disk:bar,gpu:percent`, `bar-ask <what you want, in words>`, `tick`, `test`, `quit`.
use crate::apply::apply_many;
use crate::ask;
use crate::brain::{self, Health, Notice, Policy, Settings};
use crate::disk::{self, Opts, Scanner};
use crate::engine::{self, Engine};
use crate::model::{AppUsage, DiskScan, Finding, Fix, Scan, Space, Verdict};
use crate::platform::{self, Platform};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// What is kept between runs.
#[derive(Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Saved {
    pub warn: i32,
    pub crit: i32,
    pub trend: bool,
    pub muted: bool,
    /// Top-bar layout: which resources, in what order, as a bar, a number or both.
    pub bar: Vec<crate::bar::Slot>,
    /// A small sheep in front of the bar item.
    pub bar_icon: bool,
    pub freed_all: f64,
    pub freed_day: String,
    pub freed_today: f64,
    /// Remembered across restarts so a relaunch does not re-ping the same leftover.
    pub ghost_pings: HashMap<String, f64>,
}

impl Default for Saved {
    fn default() -> Self {
        let s = Settings::default();
        Saved { warn: s.warn, crit: s.crit, trend: s.trend, muted: s.muted, bar: crate::bar::default_bar(), bar_icon: false, freed_all: 0.0, freed_day: String::new(), freed_today: 0.0, ghost_pings: HashMap::new() }
    }
}

pub fn state_path(home: &Path) -> PathBuf {
    home.join(".config/baa/state.json")
}

pub fn load(home: &Path) -> Saved {
    std::fs::read_to_string(state_path(home)).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

fn save(home: &Path, s: &Saved) {
    let path = state_path(home);
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = std::fs::write(path, serde_json::to_string_pretty(s).unwrap_or_default());
}

fn scan_cache_path(home: &Path) -> PathBuf {
    home.join(".config/baa/disk-scan.json")
}

/// The last finished disk scan, so a restart shows something at once. It is only for display:
/// nothing in it can be acted on until a fresh scan replaces it.
fn load_scan_cache(home: &Path) -> Option<(f64, DiskScan)> {
    let v: Value = serde_json::from_str(&std::fs::read_to_string(scan_cache_path(home)).ok()?).ok()?;
    Some((v["scanned_at"].as_f64()?, serde_json::from_value(v["scan"].clone()).ok()?))
}

fn save_scan_cache(home: &Path, at: f64, scan: &DiskScan) {
    let path = scan_cache_path(home);
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = std::fs::write(path, json!({"scanned_at": at, "scan": scan}).to_string());
}

fn today() -> String {
    crate::trash::local_timestamp().chars().take(10).collect()
}

fn now_secs() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

enum Msg {
    Tick,
    Cmd(String),
    Freed { ids: Vec<String>, bytes: f64, text: String },
    Cleaned { id: String, bytes: f64, text: String, error: Option<String> },
    DiskDone(DiskScan),
    SpaceDone(Vec<Space>),
    AskDone(Result<Vec<Verdict>, String>),
    BarDone(Result<String, String>),
    UsageDone(crate::usage::Listing),
}

struct Brain<P: Platform + Copy + Send + Sync + 'static> {
    platform: P,
    home: PathBuf,
    tx: Sender<Msg>,
    engine: Engine,
    policy: Policy,
    saved: Saved,
    history: Vec<(f64, i32)>,
    spark: Vec<i32>,
    /// Free VRAM % per GPU over the last half hour, same length as the RAM one.
    gpu_spark: HashMap<String, Vec<i32>>,
    scan: Scan,
    per_min: f64,
    minutes_to_red: Option<f64>,
    memory: Option<crate::model::Memory>,
    disk_free: f64,
    disk_total: f64,
    gpus: Vec<crate::gpu::Gpu>,
    disk: Option<DiskScan>,
    disk_scanning: bool,
    scan_started: f64,
    scanned_at: Option<f64>,
    scan_secs: Option<f64>,
    /// The list on screen came from the last run's cache and has not been refreshed yet.
    cached: bool,
    /// Items cleaned since the last scan began, and when. They stay out of the list even if a scan
    /// that started before the clean finishes afterwards.
    cleaned: Vec<(String, f64)>,
    space: Option<Vec<Space>>,
    /// The "what is using the disk" view: the folder last measured, and whether a measure is running.
    usage: Option<crate::usage::Listing>,
    usage_busy: bool,
    usage_at: Option<f64>,
    verdicts: Option<Vec<Verdict>>,
    measuring: bool,
    asking: bool,
    ai_error: Option<String>,
    busy: HashSet<String>,
    out: io::Stdout,
}

type Done = io::Result<bool>;

impl<P: Platform + Copy + Send + Sync + 'static> Brain<P> {
    fn settings(&self) -> Settings {
        Settings { warn: self.saved.warn, crit: self.saved.crit, trend: self.saved.trend, muted: self.saved.muted }
    }

    fn write(&mut self, v: Value) -> io::Result<()> {
        let mut lock = self.out.lock();
        writeln!(lock, "{v}")?;
        lock.flush()
    }

    fn notify(&mut self, n: Notice) -> io::Result<()> {
        let mut v = serde_json::to_value(&n).unwrap_or(Value::Null);
        v["type"] = json!("notice");
        self.write(v)
    }

    fn gpus_json(&self) -> Value {
        let mut v = serde_json::to_value(&self.gpus).unwrap_or(Value::Null);
        for g in v.as_array_mut().into_iter().flatten() {
            let uuid = g["uuid"].as_str().unwrap_or("").to_string();
            g["spark"] = json!(self.gpu_spark.get(&uuid).cloned().unwrap_or_default());
        }
        v
    }

    fn toast(&mut self, text: String) -> io::Result<()> {
        self.write(json!({"type": "toast", "text": text}))
    }

    fn me(&self) -> u32 {
        platform::current_uid()
    }

    fn scan_now(&mut self) -> Option<Scan> {
        self.engine.scan(&self.platform, now_secs(), self.me(), std::process::id()).ok()
    }

    fn tick(&mut self) -> io::Result<()> {
        let now = now_secs();
        if let Ok(mem) = self.platform.memory() {
            let free = mem.free_percent.round() as i32;
            self.memory = Some(mem);
            self.history.push((now, free));
            self.history.retain(|p| now - p.0 <= 180.0);
            self.spark.push(free);
            if self.spark.len() > 180 {
                self.spark.remove(0);
            }
            let s = self.settings();
            (self.per_min, self.minutes_to_red) = brain::trend(&self.history, free, s.warn, s.trend);
        }
        if let Ok(d) = platform::disk(&self.home) {
            self.disk_free = d.available_bytes as f64;
            self.disk_total = d.total_bytes as f64;
        }
        self.gpus = self.platform.gpus();
        let (warn, crit) = (self.saved.warn, self.saved.crit);
        for g in &self.gpus {
            let hist = self.gpu_spark.entry(g.uuid.clone()).or_default();
            hist.push(g.free_percent().round() as i32);
            if hist.len() > 180 {
                hist.remove(0);
            }
        }
        for g in self.gpus.clone() {
            if let Some(n) = self.policy.gpu_low(now, &g, warn, crit) {
                self.notify(n)?;
            }
        }
        if let Some(scan) = self.scan_now() {
            self.scan = scan;
        }
        if let Some(mem) = &self.memory {
            let free = mem.free_percent.round() as i32;
            let s = self.settings();
            let h = Health::of(free, s.warn, s.crit, self.minutes_to_red);
            if let Some(n) = self.policy.pressure(now, h, free, self.minutes_to_red, &self.scan.apps, &self.scan.findings) {
                self.notify(n)?;
            }
        }
        if let Some(n) = self.policy.ghost(now, &self.scan.findings) {
            self.saved.ghost_pings = self.policy.ghost_pings.clone();
            save(&self.home, &self.saved);
            self.notify(n)?;
        }
        // Disk scans are manual: nothing here starts one.
        self.state()
    }

    fn start_disk_scan(&mut self) {
        if self.disk_scanning {
            return;
        }
        self.disk_scanning = true;
        self.scan_started = now_secs();
        let (tx, platform, home) = (self.tx.clone(), self.platform, self.home.clone());
        let cleaned = disk::load_cleaned(&home);
        std::thread::spawn(move || {
            lower_priority();
            let scan = Scanner { platform: &platform, home, now: SystemTime::now(), opts: Opts::default(), cleaned_models: cleaned }.scan();
            let _ = tx.send(Msg::DiskDone(scan));
        });
    }

    fn usage_json(&self) -> Value {
        let view = self.usage.as_ref().map(|l| crate::usage::json(l, &self.home, self.disk_total, self.disk_free));
        json!({"scanning": self.usage_busy, "at": self.usage_at, "view": view,
               "can_up": self.usage.as_ref().map(|l| crate::usage::parent(&self.home, &l.path).is_some()).unwrap_or(false)})
    }

    /// Measure `path` (a folder under the home folder) at idle priority, in the background.
    fn start_usage(&mut self, path: PathBuf) {
        if self.usage_busy {
            return;
        }
        self.usage_busy = true;
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            lower_priority();
            let _ = tx.send(Msg::UsageDone(crate::usage::measure(&path)));
        });
    }

    fn sheared(&mut self, bytes: f64) -> io::Result<()> {
        let day = today();
        if self.saved.freed_day != day {
            self.saved.freed_day = day;
            self.saved.freed_today = 0.0;
        }
        self.saved.freed_today += bytes;
        self.saved.freed_all += bytes;
        save(&self.home, &self.saved);
        self.write(json!({"type": "sheared", "bytes": bytes}))
    }

    fn finding_json(f: &Finding) -> Value {
        let mut v = serde_json::to_value(f).unwrap_or(Value::Null);
        v["free_label"] = json!(brain::free_label(f));
        v["emoji"] = json!(brain::emoji(f.kind));
        v["culprit"] = json!(brain::culprit(f));
        v
    }

    fn groups(&self) -> Vec<Value> {
        let mut by: BTreeMap<String, Vec<&Finding>> = BTreeMap::new();
        for f in &self.scan.findings {
            by.entry(brain::culprit(f)).or_default().push(f);
        }
        let mut groups: Vec<(String, Vec<&Finding>)> = by.into_iter().collect();
        groups.sort_by(|a, b| {
            let (x, y): (f64, f64) = (a.1.iter().map(|f| f.bytes).sum(), b.1.iter().map(|f| f.bytes).sum());
            y.partial_cmp(&x).unwrap_or(std::cmp::Ordering::Equal)
        });
        groups
            .into_iter()
            .map(|(who, items)| {
                let total = engine::size(items.iter().map(|f| f.bytes).sum());
                let header = if items[0].detail.contains("started by ") {
                    format!("{who} left {} · {total}", if items.len() == 1 { "this" } else { "these" })
                } else {
                    format!("{who} · {total}")
                };
                json!({"who": who, "header": header, "items": items.iter().map(|f| Self::finding_json(f)).collect::<Vec<_>>()})
            })
            .collect()
    }

    fn state(&mut self) -> io::Result<()> {
        let s = self.settings();
        let free = self.memory.as_ref().map(|m| m.free_percent.round() as i32).unwrap_or(100);
        let h = Health::of(free, s.warn, s.crit, self.minutes_to_red);
        let (title, line) = brain::headline(h, !self.scan.findings.is_empty(), self.minutes_to_red);
        let apps: Vec<Value> = self.scan.apps.iter().map(|a: &AppUsage| json!({"name": a.name, "bytes": a.bytes, "what": brain::what_is(&a.name)})).collect();
        let disk = json!({
            "path": self.home.display().to_string(), "total_bytes": self.disk_total, "free_bytes": self.disk_free,
            "scanned": self.disk.is_some(), "scanning": self.disk_scanning, "cached": self.cached,
            "scan_started": if self.disk_scanning { Some(self.scan_started) } else { None }, "scanned_at": self.scanned_at,
            "last_scan_secs": self.scan_secs,
            "junk": self.disk.as_ref().map(|d| d.junk.clone()).unwrap_or_default(),
            "reclaimable_bytes": self.disk.as_ref().map(|d| d.reclaimable_bytes).unwrap_or(0.0),
            "low": self.disk_total > 0.0 && self.disk_free < (self.disk_total * 0.1).max(15e9),
        });
        let mut busy: Vec<&String> = self.busy.iter().collect();
        busy.sort();
        let v = json!({
            "type": "state", "platform": self.platform.name(),
            "memory": self.memory, "free_pct": free,
            "health": {"id": h, "word": h.word(), "dot": h.dot(), "title": title, "line": line},
            "per_min": self.per_min, "minutes_to_red": self.minutes_to_red, "spark": self.spark,
            "apps": apps, "groups": self.groups(),
            "findings": self.scan.findings.iter().map(Self::finding_json).collect::<Vec<_>>(),
            "freeable_bytes": self.scan.freeable_bytes, "disk": disk, "gpus": self.gpus_json(),
            "space": self.space, "usage": self.usage_json(), "verdicts": self.verdicts,
            "ai": {"cli": ask::cli(&self.home).map(|c| c.name), "error": self.ai_error, "asking": self.asking, "measuring": self.measuring},
            "busy": busy,
            "score": {"today": if self.saved.freed_day == today() { self.saved.freed_today } else { 0.0 }, "all": self.saved.freed_all},
            "settings": {"warn": s.warn, "crit": s.crit, "trend": s.trend, "muted": s.muted, "bar": self.saved.bar, "bar_icon": self.saved.bar_icon},
        });
        self.write(v)
    }

    fn command(&mut self, line: &str) -> Done {
        let mut words = line.split_whitespace();
        let cmd = words.next().unwrap_or("");
        let arg = words.next();
        match (cmd, arg) {
            ("quit", _) => return Ok(false),
            ("tick", _) => self.tick()?,
            ("free", Some(id)) => self.free(vec![id.to_string()])?,
            ("free-all", _) => {
                let ids = self.scan.findings.iter().map(|f| f.id.clone()).collect();
                self.free(ids)?
            }
            ("clean", Some(id)) => self.clean(id.to_string())?,
            ("disk-scan", _) => {
                // Only ever on request: the Rescan button, or the first scan.
                self.start_disk_scan();
                self.state()?
            }
            ("usage", _) => {
                let home = self.home.clone();
                self.start_usage(home);
                self.state()?
            }
            ("usage-in", Some(n)) => {
                let target = n.parse::<usize>().ok().and_then(|n| self.usage.as_ref().and_then(|l| crate::usage::child(l, n)));
                if let Some(p) = target {
                    self.start_usage(p);
                }
                self.state()?
            }
            ("usage-up", _) => {
                let target = self.usage.as_ref().and_then(|l| crate::usage::parent(&self.home, &l.path));
                if let Some(p) = target {
                    self.start_usage(p);
                }
                self.state()?
            }
            ("space", _) => {
                self.measuring = true;
                self.verdicts = None;
                let (tx, platform, home) = (self.tx.clone(), self.platform, self.home.clone());
                std::thread::spawn(move || {
                    let space = Scanner { platform: &platform, home, now: SystemTime::now(), opts: Opts::default(), cleaned_models: HashSet::new() }.space();
                    let _ = tx.send(Msg::SpaceDone(space));
                });
                self.state()?
            }
            ("ask", _) => self.ask()?,
            ("bar-ask", Some(first)) => {
                let request: String = std::iter::once(first).chain(words).collect::<Vec<_>>().join(" ").chars().take(300).collect();
                let (tx, home) = (self.tx.clone(), self.home.clone());
                self.toast("Asking for a layout…".into())?;
                std::thread::spawn(move || {
                    let _ = tx.send(Msg::BarDone(ask::ask_bar(&home, &request, Duration::from_secs(90))));
                });
                self.state()?
            }
            ("set", Some("bar")) => {
                // The spec has no spaces, so one word is enough; a bad one leaves the layout as it was.
                if let Some(slots) = crate::bar::parse(words.next().unwrap_or("")) {
                    self.saved.bar = slots;
                    save(&self.home, &self.saved);
                }
                self.state()?
            }
            ("set", Some("bar-icon")) => {
                self.saved.bar_icon = words.next() == Some("on");
                save(&self.home, &self.saved);
                self.state()?
            }
            ("set", Some(key)) => {
                let value = words.next().unwrap_or("");
                let mut s = self.settings();
                match key {
                    "warn" => s.warn = value.parse().unwrap_or(s.warn),
                    "crit" => s.crit = value.parse().unwrap_or(s.crit),
                    "trend" => s.trend = value == "on",
                    "muted" => s.muted = value == "on",
                    _ => {}
                }
                let s = s.normalised();
                (self.saved.warn, self.saved.crit, self.saved.trend, self.saved.muted) = (s.warn, s.crit, s.trend, s.muted);
                if !s.trend {
                    self.minutes_to_red = None;
                }
                save(&self.home, &self.saved);
                self.state()?
            }
            ("test", _) => {
                let free = self.memory.as_ref().map(|m| m.free_percent.round() as i32).unwrap_or(100);
                let s = self.settings();
                let h = Health::of(free, s.warn, s.crit, self.minutes_to_red);
                let n = Notice {
                    title: format!("{} RAM {} · {free}% free", h.dot(), h.word()),
                    subtitle: brain::subtitle(&self.scan.apps),
                    body: self.scan.findings.first().map(|f| format!("{}: {}", f.title, f.detail)).unwrap_or_else(|| brain::fix_text(&self.scan.apps)),
                    button: self.scan.findings.first().map(brain::free_label),
                    action: self.scan.findings.first().map(|f| brain::Action { kind: "free", id: f.id.clone() }),
                };
                self.notify(n)?
            }
            _ => {}
        }
        Ok(true)
    }

    fn free(&mut self, ids: Vec<String>) -> io::Result<()> {
        let ids: Vec<String> = ids.into_iter().filter(|i| !self.busy.contains(i)).collect();
        if ids.is_empty() {
            return Ok(());
        }
        // Look again right now: the user may be acting on a list that is a few seconds old.
        let fresh = self.scan_now().map(|s| s.findings).unwrap_or_default();
        let chosen: Vec<Finding> = fresh.into_iter().filter(|f| ids.contains(&f.id)).collect();
        if chosen.is_empty() {
            return self.tick();
        }
        let bytes: f64 = chosen.iter().map(|f| f.bytes).sum();
        let done_ids: Vec<String> = chosen.iter().map(|f| f.id.clone()).collect();
        self.busy.extend(done_ids.iter().cloned());
        let text = if chosen.len() == 1 { format!("Freed {} · {}", engine::size(bytes), chosen[0].title) } else { format!("Freed {}", engine::size(bytes)) };
        let (tx, platform) = (self.tx.clone(), self.platform);
        std::thread::spawn(move || {
            let fixes: Vec<&Fix> = chosen.iter().map(|f| &f.fix).collect();
            let _ = apply_many(&platform, &fixes, std::process::id(), Duration::from_secs(4));
            let _ = tx.send(Msg::Freed { ids: done_ids, bytes, text });
        });
        self.state()
    }

    fn clean(&mut self, id: String) -> io::Result<()> {
        if self.busy.contains(&id) {
            return Ok(());
        }
        if self.cached {
            return self.toast("Still refreshing the list · try again in a moment".into());
        }
        let Some(junk) = self.disk.as_ref().and_then(|d| d.junk.iter().find(|j| j.id == id)).cloned() else { return Ok(()) };
        self.busy.insert(id.clone());
        let (tx, platform, home) = (self.tx.clone(), self.platform, self.home.clone());
        std::thread::spawn(move || {
            // Review items (worktrees, scratch folders) are checked again right before they go:
            // a commit made since the scan must stop the removal.
            let junk = if junk.review {
                let fresh = Scanner { platform: &platform, home: home.clone(), now: SystemTime::now(), opts: Opts::default(), cleaned_models: HashSet::new() }.agent_leftovers();
                fresh.into_iter().find(|j| j.id == junk.id)
            } else {
                Some(junk)
            };
            let msg = match junk {
                None => Msg::Cleaned { id, bytes: 0.0, text: "Skipped: it changed since the scan".into(), error: Some("changed".into()) },
                Some(j) => {
                    let trashes = matches!(j.fix, Fix::Trash(_));
                    match disk::clean(&platform, &home, &j) {
                        Ok(()) => Msg::Cleaned {
                            id,
                            bytes: j.bytes,
                            text: if trashes { format!("Moved {} to the Trash · empty it to get the space back", engine::size(j.bytes)) } else { format!("Cleared {} · {}", engine::size(j.bytes), j.title) },
                            error: None,
                        },
                        Err(e) => Msg::Cleaned { id, bytes: 0.0, text: format!("Could not clear {}: {e}", j.title), error: Some(e.to_string()) },
                    }
                }
            };
            let _ = tx.send(msg);
        });
        self.state()
    }

    fn ask(&mut self) -> io::Result<()> {
        let Some(space) = self.space.clone() else { return Ok(()) };
        self.asking = true;
        self.ai_error = None;
        let (tx, home) = (self.tx.clone(), self.home.clone());
        std::thread::spawn(move || {
            let _ = tx.send(Msg::AskDone(ask::ask(&home, &space, Duration::from_secs(150))));
        });
        self.state()
    }

    fn handle(&mut self, msg: Msg) -> Done {
        match msg {
            Msg::Tick => self.tick()?,
            Msg::Cmd(line) => return self.command(line.trim()),
            Msg::Freed { ids, bytes, text } => {
                for i in &ids {
                    self.busy.remove(i);
                }
                self.sheared(bytes)?;
                self.toast(text)?;
                self.tick()?;
            }
            Msg::Cleaned { id, bytes, text, error } => {
                self.busy.remove(&id);
                if error.is_none() {
                    self.sheared(bytes)?;
                    // Gone from the list right now; the rescan below only confirms it.
                    self.cleaned.push((id.clone(), now_secs()));
                    if let Some(d) = self.disk.as_mut() {
                        d.junk.retain(|j| j.id != id);
                        d.reclaimable_bytes = d.junk.iter().filter(|j| !j.review).map(|j| j.bytes).sum();
                    }
                }
                self.toast(text)?;
                self.state()?;
            }
            Msg::DiskDone(mut scan) => {
                self.disk_scanning = false;
                // A scan that began after a clean already saw the result; an older one may not have.
                let started = self.scan_started;
                self.cleaned.retain(|(_, at)| *at >= started);
                if !self.cleaned.is_empty() {
                    scan.junk.retain(|j| !self.cleaned.iter().any(|(id, _)| *id == j.id));
                    scan.reclaimable_bytes = scan.junk.iter().filter(|j| !j.review).map(|j| j.bytes).sum();
                }
                if let Some(n) = self.policy.disk_low(now_secs(), self.disk_free, self.disk_total, &scan.junk) {
                    self.notify(n)?;
                }
                self.scan_secs = Some(now_secs() - self.scan_started);
                self.scanned_at = Some(now_secs());
                self.cached = false;
                save_scan_cache(&self.home, now_secs(), &scan);
                self.disk = Some(scan);
                self.state()?;
            }
            Msg::UsageDone(listing) => {
                self.usage_busy = false;
                self.usage_at = Some(now_secs());
                self.usage = Some(listing);
                self.state()?;
            }
            Msg::SpaceDone(space) => {
                self.measuring = false;
                let any = !space.is_empty();
                self.space = Some(space);
                if any && ask::cli(&self.home).is_some() {
                    return self.ask().map(|_| true);
                }
                self.state()?;
            }
            Msg::BarDone(result) => {
                match result.map_err(|e| e).and_then(|t| crate::bar::parse_answer(&t).ok_or("couldn't read an answer, try other words".to_string())) {
                    Ok((slots, icon)) => {
                        self.saved.bar = slots;
                        if let Some(on) = icon {
                            self.saved.bar_icon = on;
                        }
                        save(&self.home, &self.saved);
                        self.toast("Top bar updated".into())?;
                    }
                    Err(e) => self.toast(format!("Top bar unchanged: {e}"))?,
                }
                self.state()?;
            }
            Msg::AskDone(result) => {
                self.asking = false;
                match result {
                    Ok(v) => self.verdicts = Some(v),
                    Err(e) => self.ai_error = Some(e),
                }
                self.state()?;
            }
        }
        Ok(true)
    }
}

/// Run until the reader goes away or sends `quit`.
pub fn run<P: Platform + Copy + Send + Sync + 'static>(platform: P, home: PathBuf, interval: Duration) -> io::Result<()> {
    let (tx, rx): (Sender<Msg>, Receiver<Msg>) = mpsc::channel();
    let saved = load(&home);
    let mut policy = Policy::default();
    policy.ghost_pings = saved.ghost_pings.clone();
    let mut brain = Brain {
        platform, home, tx: tx.clone(), engine: Engine::new(), policy, saved, history: vec![], spark: vec![], gpu_spark: HashMap::new(),
        scan: Scan { apps: vec![], findings: vec![], freeable_bytes: 0.0 }, per_min: 0.0, minutes_to_red: None, memory: None,
        disk_free: 0.0, disk_total: 0.0, gpus: Vec::new(), disk: None, disk_scanning: false, scan_started: 0.0, scanned_at: None, scan_secs: None, cached: false, cleaned: Vec::new(),
        space: None, usage: None, usage_busy: false, usage_at: None, verdicts: None, measuring: false, asking: false, ai_error: None, busy: HashSet::new(), out: io::stdout(),
    };
    if let Some((at, scan)) = load_scan_cache(&brain.home) {
        brain.scanned_at = Some(at);
        brain.cached = true;
        brain.disk = Some(scan);
    }
    let ticker = tx.clone();
    // If whoever started us dies without closing our stdin (a killed tray can leave the pipe open in
    // a child it spawned), the parent changes. Quit then, instead of running forever unseen.
    #[cfg(unix)]
    let parent = unsafe { libc::getppid() };
    std::thread::spawn(move || loop {
        std::thread::sleep(interval);
        // Windows has no such check (a child keeps its dead parent's pid); a closed stdin ends it there.
        #[cfg(unix)]
        if unsafe { libc::getppid() } != parent {
            let _ = ticker.send(Msg::Cmd("quit".into()));
            break;
        }
        if ticker.send(Msg::Tick).is_err() {
            break;
        }
    });
    let reader = tx.clone();
    std::thread::spawn(move || {
        for line in io::stdin().lock().lines().map_while(Result::ok) {
            if reader.send(Msg::Cmd(line)).is_err() {
                break;
            }
        }
        // Stdin closed: keep watching, there is just nobody to take commands from.
    });
    brain.tick()?;
    drop(tx);
    while let Ok(msg) = rx.recv() {
        if !brain.handle(msg)? {
            break;
        }
    }
    Ok(())
}

/// Run the calling thread at the lowest CPU and disk priority, so a scan never competes with real work.
fn lower_priority() {
    #[cfg(target_os = "linux")]
    unsafe {
        let tid = libc::syscall(libc::SYS_gettid) as libc::id_t;
        libc::setpriority(libc::PRIO_PROCESS, tid, 19);
        libc::syscall(libc::SYS_ioprio_set, 1, tid as libc::c_long, 3 << 13); // IOPRIO_WHO_PROCESS, idle class
    }
    #[cfg(target_os = "macos")]
    unsafe {
        libc::setpriority(libc::PRIO_DARWIN_THREAD, 0, libc::PRIO_DARWIN_BG);
    }
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_MODE_BACKGROUND_BEGIN};
        SetThreadPriority(GetCurrentThread(), THREAD_MODE_BACKGROUND_BEGIN); // lowers CPU and I/O priority
    }
}
