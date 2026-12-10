//! The decisions the apps make on top of the raw readings: how healthy memory is, whether it is
//! falling fast, and when to tell the user. Pure functions of their inputs (time included), so
//! they are tested here once instead of once per UI.
use crate::engine::size;
use crate::model::{AppUsage, Finding, Junk, Kind};
use serde::Serialize;
use std::collections::HashMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Health {
    Ok,
    Falling,
    Tight,
    Critical,
}

impl Health {
    pub fn word(self) -> &'static str {
        match self {
            Health::Ok => "healthy",
            Health::Falling => "dropping fast",
            Health::Tight => "getting tight",
            Health::Critical => "critical",
        }
    }
    pub fn dot(self) -> &'static str {
        match self {
            Health::Ok => "🟢",
            Health::Falling => "🟠",
            Health::Tight => "🟡",
            Health::Critical => "🔴",
        }
    }

    /// Yellow and red are only ever the user's own numbers; orange is the trend.
    pub fn of(free: i32, warn: i32, crit: i32, minutes_to_red: Option<f64>) -> Health {
        if free <= crit {
            Health::Critical
        } else if free <= warn {
            Health::Tight
        } else if minutes_to_red.map(|m| m <= 5.0).unwrap_or(false) {
            Health::Falling
        } else {
            Health::Ok
        }
    }
}

/// When to go yellow / red, in % free, and whether to warn about a steep fall.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Settings {
    pub warn: i32,
    pub crit: i32,
    pub trend: bool,
    pub muted: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Settings { warn: 15, crit: 8, trend: true, muted: false }
    }
}

impl Settings {
    /// Keeps `crit` below `warn`, as the apps do.
    pub fn normalised(mut self) -> Settings {
        self.warn = self.warn.clamp(5, 50);
        self.crit = self.crit.clamp(2, (self.warn - 1).max(2));
        self
    }
}

/// Least-squares slope of free % per minute.
pub fn slope(points: &[(f64, i32)]) -> f64 {
    let Some(&(t0, _)) = points.first() else { return 0.0 };
    let n = points.len() as f64;
    let xs: Vec<f64> = points.iter().map(|p| (p.0 - t0) / 60.0).collect();
    let ys: Vec<f64> = points.iter().map(|p| p.1 as f64).collect();
    let (mx, my) = (xs.iter().sum::<f64>() / n, ys.iter().sum::<f64>() / n);
    let den: f64 = xs.iter().map(|x| (x - mx) * (x - mx)).sum();
    if den > 0.0 {
        xs.iter().zip(&ys).map(|(x, y)| (x - mx) * (y - my)).sum::<f64>() / den
    } else {
        0.0
    }
}

/// "Dropping fast" only when it is a real slide, not one app launch that already levelled off:
/// falling over the last 3 minutes AND still falling in the last minute, and already within 10
/// points of yellow. Returns (% per minute, minutes until red).
pub fn trend(history: &[(f64, i32)], free: i32, warn: i32, on: bool) -> (f64, Option<f64>) {
    if history.len() < 8 {
        return (0.0, None);
    }
    let per = slope(history);
    let recent = slope(&history[history.len().saturating_sub(6)..]);
    let gap = free - warn;
    let red = (on && per < -1.5 && recent < -1.5 && gap > 0 && gap <= 10).then(|| gap as f64 / -per);
    (per, red)
}

/// The headline under the percentage.
pub fn headline(h: Health, has_findings: bool, minutes_to_red: Option<f64>) -> (String, String) {
    let (t, l) = match h {
        Health::Ok => ("room to breathe", if has_findings { "no need to shear yet".to_string() } else { "nothing to shear right now".to_string() }),
        Health::Falling => ("dropping fast", format!("you'll hit red in ~{} min", minutes_to_red.unwrap_or(1.0).round().max(1.0) as i64)),
        Health::Tight => ("getting tight", if has_findings { "shear the leftovers to make room".to_string() } else { "close an app you're done with".to_string() }),
        Health::Critical => ("about to freeze", if has_findings { "shear now".to_string() } else { "close something big now".to_string() }),
    };
    (t.to_string(), l)
}

/// What to do when there is no leftover to clear.
pub fn fix_text(apps: &[AppUsage]) -> String {
    let has = |n: &str| apps.iter().any(|a| a.name == n);
    if has("Xcode") && has("Android Studio") {
        "Xcode + Android Studio are both open → quit one".into()
    } else if has("Android emulator") {
        "Emulator is running → close it, test on your phone".into()
    } else if has("iOS Simulator") {
        "iOS Simulator is open → quit it if you're on your phone".into()
    } else if let Some(top) = apps.first() {
        format!("{} is the biggest → close what you're done with", top.name)
    } else {
        "close what you're done with".into()
    }
}

pub fn free_label(f: &Finding) -> String {
    if f.kind == Kind::Hot { "Stop".into() } else { format!("Free {}", size(f.bytes)) }
}

pub fn emoji(k: Kind) -> &'static str {
    match k {
        Kind::Hot => "🔥",
        Kind::Ghost => "👻",
        Kind::Agent => "🤖",
        Kind::Idle => "💤",
    }
}

/// Who left it running, from "started by X (…)" in the detail.
pub fn culprit(f: &Finding) -> String {
    if let Some(i) = f.detail.find("started by ") {
        let rest = &f.detail[i + "started by ".len()..];
        let who: String = rest.chars().take_while(|c| !matches!(c, '(' | '·' | ',')).collect();
        return who.trim().to_string();
    }
    if f.kind == Kind::Idle { "Sitting idle".into() } else { "Left behind".into() }
}

/// What a process actually is, for names nobody recognises.
pub fn what_is(name: &str) -> Option<&'static str> {
    let n = name.to_lowercase();
    const TABLE: [(&str, &str); 28] = [
        ("chrome", "browser"), ("safari", "browser"), ("arc", "browser"), ("firefox", "browser"),
        ("xcode", "iOS dev"), ("simulator", "iPhone simulator"), ("simmetalhost", "simulator graphics"),
        ("android studio", "android dev"), ("emulator", "android emulator"), ("gradle", "android builds"), ("kotlin", "android builds"),
        ("java", "runtime"), ("claude", "ai agent"), ("codex", "ai agent"), ("cursor", "code editor"), ("code", "code editor"),
        ("docker", "containers"), ("virtual", "virtual machine"), ("ollama", "local ai model"), ("python", "script"), ("node", "javascript"),
        ("spotify", "music"), ("slack", "chat"), ("discord", "chat"), ("zoom", "calls"), ("wispr", "dictation"),
        ("windowserver", "draws your screen"), ("mds", "spotlight indexing"),
    ];
    TABLE.iter().find(|(k, _)| n.contains(k)).map(|(_, v)| *v)
}

// ---- notifications ------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Action {
    /// `free` or `clean`.
    pub kind: &'static str,
    pub id: String,
}

/// Something to tell the user, optionally with one button.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Notice {
    pub title: String,
    pub subtitle: String,
    pub body: String,
    pub button: Option<String>,
    pub action: Option<Action>,
}

/// Remembers when each kind of notice last went out, so the user is told once, not repeatedly.
#[derive(Debug, Default)]
pub struct Policy {
    last_ping: Option<(f64, bool)>,
    trend_ping: Option<f64>,
    disk_ping: Option<f64>,
    gpu_pings: HashMap<String, (u8, f64)>,
    pub ghost_pings: HashMap<String, f64>,
}

const HALF_HOUR: f64 = 1800.0;

pub fn subtitle(apps: &[AppUsage]) -> String {
    apps.iter().take(3).map(|a| format!("{} {:.1} GB", a.name, a.bytes / 1_073_741_824.0)).collect::<Vec<_>>().join("  ·  ")
}

fn with_best_fix(title: String, apps: &[AppUsage], findings: &[Finding]) -> Notice {
    match findings.first() {
        Some(f) => Notice {
            title, subtitle: subtitle(apps), body: format!("{}: {}", f.title, f.detail),
            button: Some(free_label(f)), action: Some(Action { kind: "free", id: f.id.clone() }),
        },
        None => Notice { title, subtitle: subtitle(apps), body: fix_text(apps), button: None, action: None },
    }
}

impl Policy {
    /// Memory pressure: one ping per 30 minutes, unless it just got worse (yellow to red).
    pub fn pressure(&mut self, now: f64, h: Health, free: i32, minutes_to_red: Option<f64>, apps: &[AppUsage], findings: &[Finding]) -> Option<Notice> {
        match h {
            Health::Tight | Health::Critical => {
                if let Some((at, critical)) = self.last_ping {
                    if (h != Health::Critical || critical) && now - at < HALF_HOUR {
                        return None;
                    }
                }
                self.last_ping = Some((now, h == Health::Critical));
                Some(with_best_fix(format!("{} RAM {} · {free}% free", h.dot(), h.word()), apps, findings))
            }
            _ => {
                self.last_ping = None;
                if let (Health::Falling, Some(m)) = (h, minutes_to_red) {
                    if self.trend_ping.map(|t| now - t > HALF_HOUR).unwrap_or(true) {
                        self.trend_ping = Some(now);
                        return Some(with_best_fix(format!("🟠 RAM dropping fast · red in ~{} min", m.round().max(1.0) as i64), apps, findings));
                    }
                }
                None
            }
        }
    }

    /// Big leftovers get one heads-up every 6 hours, even when memory is fine.
    pub fn ghost(&mut self, now: f64, findings: &[Finding]) -> Option<Notice> {
        let f = findings.iter().find(|f| {
            (f.kind == Kind::Hot || (f.kind != Kind::Idle && f.bytes >= 1_073_741_824.0))
                && self.ghost_pings.get(&f.id).map(|t| now - t > 6.0 * 3600.0).unwrap_or(true)
        })?;
        self.ghost_pings.insert(f.id.clone(), now);
        Some(Notice {
            title: if f.kind == Kind::Hot { "🔥 stuck burning CPU".into() } else { format!("👻 {} still running", size(f.bytes)) },
            subtitle: f.title.clone(), body: f.detail.clone(), button: Some(free_label(f)),
            action: Some(Action { kind: "free", id: f.id.clone() }),
        })
    }

    /// VRAM running low: told when the level changes, then at most every 15 minutes while it stays low.
    pub fn gpu_low(&mut self, now: f64, g: &crate::gpu::Gpu, warn: i32, crit: i32) -> Option<Notice> {
        let pct = g.free_percent();
        let level: u8 = if pct < crit as f64 { 2 } else if pct < warn as f64 { 1 } else { 0 };
        let (prev, last) = self.gpu_pings.get(&g.uuid).copied().unwrap_or((0, f64::NEG_INFINITY));
        let fire = level > 0 && (level != prev || now - last > 900.0);
        self.gpu_pings.insert(g.uuid.clone(), (level, if fire { now } else { last }));
        if !fire {
            return None;
        }
        let biggest = g.processes.iter().take(3).map(|p| format!("{} {}", p.name, size(p.used_bytes as f64))).collect::<Vec<_>>().join(", ");
        Some(Notice {
            title: "GPU memory running low".into(),
            subtitle: String::new(),
            body: format!("{}: {:.0}% VRAM free ({}).{}", g.name, pct, size(g.free_bytes as f64), if biggest.is_empty() { String::new() } else { format!(" Biggest: {biggest}.") }),
            button: None,
            action: None,
        })
    }

    /// Under 10% or 15 GB free: one ping every 12 hours, with the biggest safe cleanup on it.
    pub fn disk_low(&mut self, now: f64, free: f64, total: f64, junk: &[Junk]) -> Option<Notice> {
        if total <= 0.0 || free >= (total * 0.1).max(15e9) || self.disk_ping.map(|t| now - t <= 12.0 * 3600.0).unwrap_or(false) {
            return None;
        }
        self.disk_ping = Some(now);
        let title = format!("💾 Disk almost full · {} left", size(free));
        Some(match junk.iter().find(|j| j.blocked_by.is_none() && j.pingable) {
            Some(j) => Notice {
                title, subtitle: format!("{} of dev junk you can clear", size(junk.iter().filter(|j| !j.review).map(|j| j.bytes).sum())),
                body: format!("{}: {}", j.title, j.detail), button: Some(format!("Clear {}", size(j.bytes))),
                action: Some(Action { kind: "clean", id: j.id.clone() }),
            },
            None => Notice { title, subtitle: String::new(), body: "open baa to see what you can clear".into(), button: None, action: None },
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Fix;

    fn finding(id: &str, kind: Kind, bytes: f64) -> Finding {
        Finding { id: id.into(), kind, title: format!("{id} title"), detail: "started by Claude Code (3d)".into(), bytes, fix: Fix::Kill(vec![]) }
    }

    fn app(name: &str, gb: f64) -> AppUsage {
        AppUsage { name: name.into(), bytes: gb * 1_073_741_824.0 }
    }

    /// One sample every 10 s.
    fn series(values: &[i32]) -> Vec<(f64, i32)> {
        values.iter().enumerate().map(|(i, v)| (i as f64 * 10.0, *v)).collect()
    }

    #[test]
    fn gpu_warns_on_change_then_every_quarter_hour() {
        let mut p = Policy::default();
        let g = |free: u64| crate::gpu::Gpu { uuid: "u".into(), name: "RTX".into(), total_bytes: 1000u64 << 20, free_bytes: free << 20, utilization: 0, processes: vec![] };
        assert!(p.gpu_low(0.0, &g(500), 15, 8).is_none(), "plenty free");
        assert!(p.gpu_low(10.0, &g(100), 15, 8).is_some(), "10% free is low");
        assert!(p.gpu_low(20.0, &g(100), 15, 8).is_none(), "same level, too soon");
        assert!(p.gpu_low(30.0, &g(50), 15, 8).is_some(), "worse level speaks up");
        assert!(p.gpu_low(1000.0, &g(50), 15, 8).is_some(), "still low after 15 minutes");
    }

    #[test]
    fn health_follows_the_users_numbers() {
        assert_eq!(Health::of(8, 15, 8, None), Health::Critical);
        assert_eq!(Health::of(15, 15, 8, None), Health::Tight);
        assert_eq!(Health::of(16, 15, 8, None), Health::Ok);
        assert_eq!(Health::of(20, 15, 8, Some(3.0)), Health::Falling);
        // The trend never turns into yellow or red by itself.
        assert_eq!(Health::of(20, 15, 8, Some(9.0)), Health::Ok);
    }

    #[test]
    fn settings_keep_red_below_yellow() {
        let s = Settings { warn: 10, crit: 30, ..Default::default() }.normalised();
        assert_eq!((s.warn, s.crit), (10, 9));
        let s = Settings { warn: 1, crit: 1, ..Default::default() }.normalised();
        assert_eq!((s.warn, s.crit), (5, 2));
    }

    #[test]
    fn a_steady_line_has_no_slope_and_a_slide_does() {
        assert!(slope(&series(&[50; 10])).abs() < 1e-9);
        // 2 points lost every 10 s = 12 per minute.
        let s = slope(&series(&[50, 48, 46, 44, 42, 40]));
        assert!((s + 12.0).abs() < 1e-9, "{s}");
    }

    #[test]
    fn trend_needs_history_and_a_real_slide_near_yellow() {
        assert_eq!(trend(&series(&[30, 29, 28]), 28, 15, true), (0.0, None));
        let sliding = series(&[30, 28, 26, 24, 22, 20, 18, 16, 14]);
        // Far from yellow: no heads-up.
        assert_eq!(trend(&sliding, 26, 15, true).1, None);
        // Within 10 points: red in gap / rate minutes.
        let (per, red) = trend(&sliding, 20, 15, true);
        assert!((per + 12.0).abs() < 1e-9);
        assert!((red.unwrap() - 5.0 / 12.0).abs() < 1e-9);
        // Switched off.
        assert_eq!(trend(&sliding, 20, 15, false).1, None);
    }

    #[test]
    fn a_slide_that_already_levelled_off_is_not_dropping_fast() {
        let levelled = series(&[40, 38, 36, 34, 32, 30, 30, 30, 30, 30, 30, 30]);
        assert_eq!(trend(&levelled, 22, 15, true).1, None);
    }

    #[test]
    fn headlines_match_the_mac_app() {
        assert_eq!(headline(Health::Ok, false, None), ("room to breathe".into(), "nothing to shear right now".into()));
        assert_eq!(headline(Health::Falling, true, Some(2.4)).1, "you'll hit red in ~2 min");
        assert_eq!(headline(Health::Tight, true, None).1, "shear the leftovers to make room");
        assert_eq!(headline(Health::Critical, false, None), ("about to freeze".into(), "close something big now".into()));
    }

    #[test]
    fn fix_text_names_the_most_useful_app() {
        assert_eq!(fix_text(&[app("Xcode", 5.0), app("Android Studio", 4.0)]), "Xcode + Android Studio are both open → quit one");
        assert_eq!(fix_text(&[app("Chrome", 5.0)]), "Chrome is the biggest → close what you're done with");
        assert_eq!(fix_text(&[]), "close what you're done with");
    }

    #[test]
    fn culprit_and_labels() {
        let f = finding("a", Kind::Agent, 2.0 * 1_073_741_824.0);
        assert_eq!(culprit(&f), "Claude Code");
        assert_eq!(free_label(&f), "Free 2.0 GB");
        let hot = finding("h", Kind::Hot, 1.0);
        assert_eq!(free_label(&hot), "Stop");
        let mut idle = finding("i", Kind::Idle, 1.0);
        idle.detail = "idle".into();
        assert_eq!(culprit(&idle), "Sitting idle");
        assert_eq!(what_is("Google Chrome Helper"), Some("browser"));
        assert_eq!(what_is("zzz"), None);
    }

    #[test]
    fn a_pressure_ping_names_the_biggest_fix_and_is_not_repeated_for_half_an_hour() {
        let mut p = Policy::default();
        let findings = [finding("agent-1", Kind::Agent, 3.0 * 1_073_741_824.0)];
        let apps = [app("Chrome", 4.0)];
        let n = p.pressure(0.0, Health::Tight, 12, None, &apps, &findings).unwrap();
        assert_eq!(n.title, "🟡 RAM getting tight · 12% free");
        assert_eq!(n.action, Some(Action { kind: "free", id: "agent-1".into() }));
        assert_eq!(n.button.as_deref(), Some("Free 3.0 GB"));
        assert!(p.pressure(600.0, Health::Tight, 12, None, &apps, &findings).is_none());
        // Getting worse is told straight away.
        assert!(p.pressure(601.0, Health::Critical, 6, None, &apps, &findings).is_some());
        // And again after half an hour.
        assert!(p.pressure(601.0 + 1801.0, Health::Critical, 6, None, &apps, &findings).is_some());
    }

    #[test]
    fn with_nothing_to_clear_the_ping_says_what_to_close() {
        let mut p = Policy::default();
        let n = p.pressure(0.0, Health::Critical, 5, None, &[app("Chrome", 4.0)], &[]).unwrap();
        assert_eq!(n.body, "Chrome is the biggest → close what you're done with");
        assert!(n.button.is_none());
    }

    #[test]
    fn recovering_resets_the_ping_and_a_fast_drop_pings_once() {
        let mut p = Policy::default();
        let apps = [app("Chrome", 4.0)];
        p.pressure(0.0, Health::Tight, 12, None, &apps, &[]);
        assert!(p.pressure(10.0, Health::Ok, 30, None, &apps, &[]).is_none());
        assert!(p.pressure(20.0, Health::Tight, 12, None, &apps, &[]).is_some(), "told again after recovering");
        assert!(p.pressure(30.0, Health::Falling, 20, Some(2.0), &apps, &[]).unwrap().title.contains("red in ~2 min"));
        assert!(p.pressure(40.0, Health::Falling, 19, Some(1.0), &apps, &[]).is_none());
    }

    #[test]
    fn leftovers_get_one_heads_up_per_six_hours_and_idle_ones_none() {
        let mut p = Policy::default();
        let big = finding("agent-7", Kind::Agent, 2.0 * 1_073_741_824.0);
        let small = finding("agent-8", Kind::Agent, 1.0);
        let idle = finding("idle-9", Kind::Idle, 9.0 * 1_073_741_824.0);
        let hot = finding("hot-1", Kind::Hot, 1.0);
        assert!(p.ghost(0.0, &[small.clone(), idle.clone()]).is_none());
        let n = p.ghost(0.0, &[big.clone()]).unwrap();
        assert_eq!(n.title, "👻 2.0 GB still running");
        assert!(p.ghost(100.0, &[big.clone()]).is_none());
        assert!(p.ghost(100.0, &[big.clone(), hot.clone()]).unwrap().title.contains("burning CPU"));
        assert!(p.ghost(6.0 * 3600.0 + 1.0, &[big]).is_some());
    }

    fn junk(id: &str, bytes: f64, pingable: bool, blocked: bool) -> Junk {
        Junk { id: id.into(), icon: "".into(), title: id.into(), detail: "d".into(), bytes, fix: Fix::Trash(vec![]),
            blocked_by: blocked.then(|| "quit Xcode first".to_string()), pingable, review: false, idle_days: None }
    }

    #[test]
    fn a_full_disk_offers_the_biggest_clearable_item_every_twelve_hours() {
        let mut p = Policy::default();
        let items = [junk("xcode", 5e9, true, true), junk("hf", 4e9, false, false), junk("gradle", 2e9, true, false)];
        assert!(p.disk_low(0.0, 100e9, 500e9, &items).is_none(), "plenty of room");
        let n = p.disk_low(0.0, 10e9, 500e9, &items).unwrap();
        assert_eq!(n.action, Some(Action { kind: "clean", id: "gradle".into() }));
        assert!(n.button.unwrap().starts_with("Clear"));
        assert!(p.disk_low(3600.0, 10e9, 500e9, &items).is_none());
        assert!(p.disk_low(12.0 * 3600.0 + 1.0, 10e9, 500e9, &items).is_some());
        let mut q = Policy::default();
        assert_eq!(q.disk_low(0.0, 10e9, 500e9, &[]).unwrap().action, None);
    }
}
