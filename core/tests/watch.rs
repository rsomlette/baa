//! Drives the real `baa-core watch` process the way a UI does: commands in, JSON lines out.
use serde_json::Value;
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::time::Duration;

struct Watch {
    child: Child,
    stdin: ChildStdin,
    lines: Receiver<Value>,
}

impl Watch {
    fn start(home: &std::path::Path) -> Watch {
        let mut child = Command::new(env!("CARGO_BIN_EXE_baa-core"))
            .args(["watch", "--interval", "1"])
            .env("HOME", home)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let stdin = child.stdin.take().unwrap();
        let out = child.stdout.take().unwrap();
        let (tx, lines) = mpsc::channel();
        std::thread::spawn(move || {
            for l in BufReader::new(out).lines().map_while(Result::ok) {
                if let Ok(v) = serde_json::from_str::<Value>(&l) {
                    if tx.send(v).is_err() {
                        break;
                    }
                }
            }
        });
        Watch { child, stdin, lines }
    }

    fn send(&mut self, line: &str) {
        writeln!(self.stdin, "{line}").unwrap();
    }

    /// The next line of this type that also satisfies `ok`.
    fn wait(&self, kind: &str, ok: impl Fn(&Value) -> bool) -> Value {
        for _ in 0..200 {
            match self.lines.recv_timeout(Duration::from_secs(15)) {
                Ok(v) if v["type"] == kind && ok(&v) => return v,
                Ok(_) => continue,
                Err(_) => break,
            }
        }
        panic!("no `{kind}` line arrived");
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn home(name: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("baa watch {name} {}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

#[test]
fn the_first_line_is_a_whole_picture_of_the_machine() {
    let h = home("first");
    let w = Watch::start(&h);
    let s = w.wait("state", |_| true);
    assert!(s["memory"]["total_bytes"].as_u64().unwrap() > 0);
    assert!(s["free_pct"].as_i64().unwrap() > 0);
    assert!(["ok", "falling", "tight", "critical"].contains(&s["health"]["id"].as_str().unwrap()));
    assert_eq!(s["settings"]["warn"], 15);
    assert!(s["disk"]["total_bytes"].as_f64().unwrap() > 0.0);
    assert!(s["findings"].is_array() && s["groups"].is_array() && s["apps"].is_array());
    let _ = std::fs::remove_dir_all(&h);
}

#[test]
fn settings_are_applied_kept_in_order_and_survive_a_restart() {
    let h = home("settings");
    {
        let mut w = Watch::start(&h);
        w.wait("state", |_| true);
        w.send("set warn 20");
        w.send("set crit 50");
        w.send("set trend off");
        let s = w.wait("state", |s| s["settings"]["warn"] == 20 && s["settings"]["trend"] == false);
        assert_eq!(s["settings"]["crit"], 19, "red stays below yellow");
    }
    let w = Watch::start(&h);
    let s = w.wait("state", |_| true);
    assert_eq!((s["settings"]["warn"].as_i64(), s["settings"]["trend"].as_bool()), (Some(20), Some(false)));
    let _ = std::fs::remove_dir_all(&h);
}

#[test]
fn the_top_bar_layout_is_kept_and_a_bad_one_changes_nothing() {
    let h = home("bar");
    {
        let mut w = Watch::start(&h);
        let s = w.wait("state", |_| true);
        assert_eq!(s["settings"]["bar"].as_array().map(|a| a.len()), Some(3), "everything shows by default");
        w.send("set bar disk:bar,ram:percent");
        w.send("set bar-icon on");
        let s = w.wait("state", |s| s["settings"]["bar_icon"] == true);
        assert_eq!(s["settings"]["bar"], serde_json::json!([{"what": "disk", "show": "bar"}, {"what": "ram", "show": "percent"}]));
        w.send("set bar nonsense");
        let s = w.wait("state", |_| true);
        assert_eq!(s["settings"]["bar"].as_array().map(|a| a.len()), Some(2), "a typo leaves the layout alone");
    }
    let w = Watch::start(&h);
    let s = w.wait("state", |_| true);
    assert_eq!(s["settings"]["bar"][0]["what"], "disk");
    assert_eq!(s["settings"]["bar_icon"], true);
    let _ = std::fs::remove_dir_all(&h);
}

#[test]
fn the_disk_is_never_scanned_unless_asked() {
    let h = home("manual-scan");
    let mut w = Watch::start(&h);
    w.wait("state", |_| true);
    for _ in 0..3 {
        w.send("tick");
    }
    let s = w.wait("state", |_| true);
    assert_eq!((s["disk"]["scanning"].as_bool(), s["disk"]["scanned"].as_bool()), (Some(false), Some(false)));
    w.send("disk-scan");
    w.wait("state", |s| s["disk"]["scanning"] == true || s["disk"]["scanned"] == true);
    let _ = std::fs::remove_dir_all(&h);
}

#[test]
fn the_test_command_sends_a_notice_and_the_stream_keeps_ticking() {
    let h = home("notice");
    let mut w = Watch::start(&h);
    w.wait("state", |_| true);
    w.send("test");
    let n = w.wait("notice", |_| true);
    assert!(n["title"].as_str().unwrap().contains("RAM"));
    // Another state arrives on the timer.
    w.wait("state", |_| true);
    let _ = std::fs::remove_dir_all(&h);
}

#[test]
fn freeing_something_that_is_not_there_changes_nothing() {
    let h = home("nothing");
    let mut w = Watch::start(&h);
    w.wait("state", |_| true);
    w.send("free no-such-leftover");
    w.send("clean no-such-junk");
    let s = w.wait("state", |_| true);
    assert_eq!(s["busy"].as_array().unwrap().len(), 0);
    assert_eq!(s["score"]["all"], 0.0);
    let _ = std::fs::remove_dir_all(&h);
}

#[test]
fn a_disk_scan_on_request_reports_junk_and_clean_moves_it_to_the_trash() {
    let h = home("disk");
    let cache = h.join(".gradle/caches");
    std::fs::create_dir_all(&cache).unwrap();
    std::fs::write(cache.join("blob"), vec![1u8; 210 * 1024 * 1024]).unwrap();
    let mut w = Watch::start(&h);
    w.wait("state", |_| true);
    w.send("disk-scan");
    let s = w.wait("state", |s| s["disk"]["scanned"] == true);
    let junk = s["disk"]["junk"].as_array().unwrap();
    assert!(junk.iter().any(|j| j["id"] == "gradle"), "{junk:?}");
    w.send("clean gradle");
    let toast = w.wait("toast", |_| true);
    assert!(toast["text"].as_str().unwrap().contains("Trash"), "{toast}");
    assert!(!cache.exists());
    let done = w.wait("state", |s| s["score"]["all"].as_f64().unwrap_or(0.0) > 0.0);
    assert!(done["score"]["today"].as_f64().unwrap() > 200e6);
    // It leaves the list at once, not 30 seconds later when the rescan finishes.
    let still = |s: &serde_json::Value| s["disk"]["junk"].as_array().unwrap().iter().any(|j| j["id"] == "gradle");
    assert!(!still(&done), "cleaned item still listed: {done}");
    let rescanned = w.wait("state", |s| s["disk"]["scanning"] == false);
    assert!(!still(&rescanned), "it came back after the rescan");
    let _ = std::fs::remove_dir_all(&h);
}

#[test]
fn a_restart_shows_the_last_scan_but_will_not_act_on_it_until_refreshed() {
    let h = home("cache");
    let cache = h.join(".gradle/caches");
    std::fs::create_dir_all(&cache).unwrap();
    std::fs::write(cache.join("blob"), vec![1u8; 210 * 1024 * 1024]).unwrap();
    {
        let mut w = Watch::start(&h);
        w.wait("state", |_| true);
        w.send("disk-scan");
        let s = w.wait("state", |s| s["disk"]["scanned"] == true);
        assert_eq!(s["disk"]["cached"], false);
        assert!(s["disk"]["scanned_at"].as_f64().is_some() && s["disk"]["last_scan_secs"].as_f64().is_some());
    }
    let mut w = Watch::start(&h);
    let s = w.wait("state", |_| true);
    assert_eq!(s["disk"]["scanned"], true, "the old list is there at once");
    assert_eq!(s["disk"]["cached"], true);
    assert!(s["disk"]["junk"].as_array().unwrap().iter().any(|j| j["id"] == "gradle"));
    w.send("clean gradle");
    let toast = w.wait("toast", |_| true);
    assert!(toast["text"].as_str().unwrap().contains("refreshing"), "{toast}");
    assert!(cache.exists(), "nothing was touched");
    let _ = std::fs::remove_dir_all(&h);
}

#[test]
fn quit_ends_the_process() {
    let h = home("quit");
    let mut w = Watch::start(&h);
    w.wait("state", |_| true);
    w.send("quit");
    for _ in 0..50 {
        if w.child.try_wait().unwrap().is_some() {
            let _ = std::fs::remove_dir_all(&h);
            return;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    panic!("watch did not quit");
}

#[test]
fn usage_lists_the_biggest_things_opens_a_folder_and_goes_back_but_never_leaves_home() {
    let h = home("usage");
    std::fs::create_dir_all(h.join("proj/data")).unwrap();
    std::fs::write(h.join("proj/data/big"), vec![1u8; 300_000]).unwrap();
    std::fs::write(h.join("note"), vec![1u8; 20_000]).unwrap();
    let mut w = Watch::start(&h);
    let s = w.wait("state", |_| true);
    assert!(s["usage"]["view"].is_null(), "nothing is measured until asked");
    w.send("usage");
    let s = w.wait("state", |s| !s["usage"]["view"].is_null());
    let v = &s["usage"]["view"];
    assert_eq!(v["home"], true);
    let names: Vec<&str> = v["entries"].as_array().unwrap().iter().map(|e| e["name"].as_str().unwrap()).collect();
    assert_eq!(names[0], "proj");
    assert_eq!(s["usage"]["can_up"], false);
    // Open the biggest folder (row 0), then go back up.
    w.send("usage-in 0");
    let s = w.wait("state", |s| s["usage"]["view"]["name"] == "proj");
    assert_eq!(s["usage"]["can_up"], true);
    w.send("usage-up");
    w.wait("state", |s| s["usage"]["view"]["home"] == true && s["usage"]["scanning"] == false);
    // Junk rows, a file row and "up" at home change nothing.
    for bad in ["usage-in 99", "usage-in -1", "usage-in ../..", "usage-up"] {
        w.send(bad);
    }
    let s = w.wait("state", |_| true);
    assert_eq!(s["usage"]["view"]["home"], true);
    let _ = std::fs::remove_dir_all(&h);
}
