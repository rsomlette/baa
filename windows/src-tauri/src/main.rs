// Baa for Windows: a tray icon and a small popup around `baa-core watch`.
// The core does all the thinking; this file runs it, draws the tray icon from its state, shows the
// popup (../ui) and passes the popup's commands back. No console window in release builds.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use serde_json::Value;
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};
use tauri::image::Image;
use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Emitter, Manager, PhysicalPosition, RunEvent, WebviewWindow, WindowEvent};
use tauri_plugin_notification::NotificationExt;

struct Core(Mutex<Option<ChildStdin>>);

/// When the popup last hid because it lost focus. Clicking the tray icon to close it first steals
/// focus (hiding it), and the same click would then reopen it.
static HID_AT: AtomicU64 = AtomicU64::new(0);

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

#[tauri::command]
fn send(line: String, core: tauri::State<Core>) {
    if let Some(stdin) = core.0.lock().unwrap().as_mut() {
        let _ = writeln!(stdin, "{}", line.replace('\n', " "));
        let _ = stdin.flush();
    }
}

/// `BAA_CORE`, then next to this program, then on PATH.
fn core_path() -> PathBuf {
    if let Some(p) = std::env::var_os("BAA_CORE") {
        return p.into();
    }
    if let Some(dir) = std::env::current_exe().ok().and_then(|e| e.parent().map(|d| d.to_path_buf())) {
        let next_to_us = dir.join("baa-core.exe");
        if next_to_us.is_file() {
            return next_to_us;
        }
    }
    "baa-core".into()
}

fn spawn_core() -> std::io::Result<std::process::Child> {
    let mut cmd = Command::new(core_path());
    cmd.args(["watch", "--interval", "10"]).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut cmd, 0x0800_0000); // CREATE_NO_WINDOW
    cmd.spawn()
}

// ---- the tray icon: the same little meters as the top bar on Linux -------------------------------

const SIZE: usize = 32;

fn level_color(free_pct: f64, warn: f64, crit: f64) -> [u8; 4] {
    if free_pct <= crit { [231, 76, 60, 255] } else if free_pct <= warn { [230, 184, 0, 255] } else { [53, 132, 228, 255] }
}

/// (what, fraction used, percent free) for each resource the layout shows and the machine has.
fn meters(state: &Value) -> Vec<(String, f64, f64)> {
    let mut out = Vec::new();
    for slot in state["settings"]["bar"].as_array().into_iter().flatten() {
        let what = slot["what"].as_str().unwrap_or("");
        let free = match what {
            "ram" => state["free_pct"].as_f64(),
            "disk" => {
                let d = &state["disk"];
                d["total_bytes"].as_f64().filter(|t| *t > 0.0).map(|t| 100.0 * d["free_bytes"].as_f64().unwrap_or(0.0) / t)
            }
            "gpu" => state["gpus"].get(0).and_then(|g| g["total_bytes"].as_f64().filter(|t| *t > 0.0).map(|t| 100.0 * g["free_bytes"].as_f64().unwrap_or(0.0) / t)),
            _ => None,
        };
        if let Some(f) = free {
            out.push((what.to_string(), 1.0 - f / 100.0, f));
        }
    }
    out
}

fn draw_icon(state: &Value) -> Vec<u8> {
    let mut px = vec![0u8; SIZE * SIZE * 4];
    let bars = meters(state);
    if bars.is_empty() {
        return px;
    }
    let (warn, crit) = (state["settings"]["warn"].as_f64().unwrap_or(15.0), state["settings"]["crit"].as_f64().unwrap_or(8.0));
    let n = bars.len();
    let gap = 3;
    let width = (SIZE - gap * (n + 1)) / n;
    let top = 2;
    let height = SIZE - 2 * top;
    for (i, (_, used, free)) in bars.iter().enumerate() {
        let x0 = gap + i * (width + gap);
        let fill = ((height as f64) * used.clamp(0.0, 1.0)).round().max(2.0) as usize;
        let color = level_color(*free, warn, crit);
        for y in 0..height {
            let c = if y >= height - fill { color } else { [90, 90, 98, 255] };
            for x in x0..x0 + width {
                let o = ((top + y) * SIZE + x) * 4;
                px[o..o + 4].copy_from_slice(&c);
            }
        }
    }
    px
}

fn tooltip(state: &Value) -> String {
    let names = [("ram", "RAM"), ("disk", "Disk"), ("gpu", "GPU")];
    meters(state)
        .iter()
        .map(|(what, _, free)| format!("{} {:.0}% free", names.iter().find(|n| n.0 == what).map(|n| n.1).unwrap_or("?"), free))
        .collect::<Vec<_>>()
        .join(" · ")
}

// ---- the popup ----------------------------------------------------------------------------------

fn toggle(win: &WebviewWindow, click: PhysicalPosition<f64>) {
    if win.is_visible().unwrap_or(false) {
        let _ = win.hide();
        return;
    }
    if now_ms().saturating_sub(HID_AT.load(Ordering::Relaxed)) < 400 {
        return; // that click is what just closed it
    }
    if let (Ok(size), Ok(Some(monitor))) = (win.outer_size(), win.current_monitor().or_else(|_| win.primary_monitor())) {
        let (mp, ms) = (monitor.position(), monitor.size());
        let (w, h) = (size.width as f64, size.height as f64);
        let x = (click.x - w / 2.0).clamp(mp.x as f64, (mp.x as f64 + ms.width as f64 - w).max(mp.x as f64));
        // The taskbar is usually at the bottom: open above the click, or below when it is at the top.
        let above = click.y - h - 12.0;
        let y = if above >= mp.y as f64 { above } else { click.y + 12.0 };
        let _ = win.set_position(PhysicalPosition::new(x, y));
    }
    let _ = win.show();
    let _ = win.set_focus();
}

fn notify(app: &AppHandle, notice: &Value) {
    let body = [notice["subtitle"].as_str(), notice["body"].as_str()].iter().flatten().filter(|s| !s.is_empty()).cloned().collect::<Vec<_>>().join("\n");
    let _ = app.notification().builder().title(notice["title"].as_str().unwrap_or("Baa")).body(body).show();
}

fn handle_line(app: &AppHandle, tray: &TrayIcon, line: &str) {
    let Ok(msg) = serde_json::from_str::<Value>(line) else { return };
    match msg["type"].as_str() {
        Some("state") => {
            if let Ok(icon) = Ok::<_, ()>(Image::new_owned(draw_icon(&msg), SIZE as u32, SIZE as u32)) {
                let _ = tray.set_icon(Some(icon));
            }
            let _ = tray.set_tooltip(Some(tooltip(&msg)));
        }
        Some("notice") => notify(app, &msg),
        _ => {}
    }
    let _ = app.emit("baa", msg);
}

fn main() {
    let app = tauri::Builder::default()
        .plugin(tauri_plugin_notification::init())
        .manage(Core(Mutex::new(None)))
        .invoke_handler(tauri::generate_handler![send])
        .setup(|app| {
            let open = MenuItem::with_id(app, "open", "Open Baa", true, None::<&str>)?;
            let quit = MenuItem::with_id(app, "quit", "Quit Baa", true, None::<&str>)?;
            let menu = Menu::with_items(app, &[&open, &quit])?;
            let tray = TrayIconBuilder::with_id("baa")
                .icon(Image::new_owned(vec![0u8; SIZE * SIZE * 4], SIZE as u32, SIZE as u32))
                .tooltip("Baa")
                .menu(&menu)
                .show_menu_on_left_click(false)
                .on_menu_event(|app, event| match event.id().as_ref() {
                    "quit" => app.exit(0),
                    "open" => {
                        if let Some(w) = app.get_webview_window("main") {
                            let _ = w.show();
                            let _ = w.set_focus();
                        }
                    }
                    _ => {}
                })
                .on_tray_icon_event(|tray, event| {
                    if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, position, .. } = event {
                        if let Some(w) = tray.app_handle().get_webview_window("main") {
                            toggle(&w, position);
                        }
                    }
                })
                .build(app)?;

            if let Some(w) = app.get_webview_window("main") {
                let hider = w.clone();
                w.on_window_event(move |e| {
                    if let WindowEvent::Focused(false) = e {
                        HID_AT.store(now_ms(), Ordering::Relaxed);
                        let _ = hider.hide();
                    }
                });
            }

            let handle = app.handle().clone();
            match spawn_core() {
                Ok(mut child) => {
                    *app.state::<Core>().0.lock().unwrap() = child.stdin.take();
                    let stdout = child.stdout.take().expect("piped");
                    std::thread::spawn(move || {
                        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                            handle_line(&handle, &tray, &line);
                        }
                        let _ = tray.set_tooltip(Some("Baa: baa-core stopped"));
                        let _ = child.wait();
                    });
                }
                Err(e) => {
                    let _ = tray.set_tooltip(Some(format!("Baa: could not start baa-core ({e}). Put baa-core.exe next to Baa.exe.")));
                }
            }
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("error while building Baa");

    app.run(|app, event| {
        if let RunEvent::Exit = event {
            if let Some(stdin) = app.state::<Core>().0.lock().unwrap().as_mut() {
                let _ = writeln!(stdin, "quit");
            }
        }
    });
}
