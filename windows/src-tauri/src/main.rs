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
use tauri::{AppHandle, Emitter, LogicalPosition, Manager, PhysicalPosition, RunEvent, WebviewWindow, WindowEvent};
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

#[tauri::command]
fn quit(app: AppHandle) {
    app.exit(0);
}

/// Size the popup to what it shows. Only on macOS, where it hangs below the menu bar; on Windows it
/// sits above the taskbar, and changing its height would detach it.
#[tauri::command]
fn fit(height: f64, window: WebviewWindow) {
    if cfg!(target_os = "macos") {
        let _ = window.set_size(tauri::LogicalSize::new(392.0, height.clamp(120.0, 640.0)));
    }
}

/// `BAA_CORE`, then next to this program, then on PATH.
fn core_path() -> PathBuf {
    if let Some(p) = std::env::var_os("BAA_CORE") {
        return p.into();
    }
    if let Some(dir) = std::env::current_exe().ok().and_then(|e| e.parent().map(|d| d.to_path_buf())) {
        let next_to_us = dir.join(format!("baa-core{}", std::env::consts::EXE_SUFFIX));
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
    // An app opened from Finder gets a bare PATH, which hides docker, git from Homebrew and claude
    // from the core.
    #[cfg(target_os = "macos")]
    {
        let home = std::env::var("HOME").unwrap_or_default();
        let path = std::env::var("PATH").unwrap_or_default();
        cmd.env("PATH", format!("{path}:/opt/homebrew/bin:/usr/local/bin:{home}/.local/bin:{home}/.cargo/bin"));
    }
    cmd.spawn()
}

// ---- the tray icon: the same little meters as the top bar on Linux -------------------------------

const SIZE: usize = 32;

fn level_color(free_pct: f64, warn: f64, crit: f64) -> [u8; 4] {
    if free_pct <= crit { [231, 76, 60, 255] } else if free_pct <= warn { [230, 184, 0, 255] } else { [53, 132, 228, 255] }
}

/// (what, fraction used, percent free, show) for each resource the layout lists and the machine has.
/// `show` is the user's choice: both, bar, percent or off.
fn meters(state: &Value) -> Vec<(String, f64, f64, String)> {
    let mut out = Vec::new();
    for slot in state["settings"]["bar"].as_array().into_iter().flatten() {
        let what = slot["what"].as_str().unwrap_or("");
        let show = slot["show"].as_str().unwrap_or("both");
        if show == "off" {
            continue;
        }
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
            out.push((what.to_string(), 1.0 - f / 100.0, f, show.to_string()));
        }
    }
    out
}

/// Which meters get a bar. On macOS the numbers go beside the icon as text, so a "number only"
/// resource has no bar; elsewhere there is no text, so every shown resource keeps its bar.
fn wants_bar(show: &str) -> bool {
    if cfg!(target_os = "macos") { show == "both" || show == "bar" } else { true }
}

fn draw_icon(state: &Value) -> Option<Vec<u8>> {
    let mut px = vec![0u8; SIZE * SIZE * 4];
    let bars: Vec<_> = meters(state).into_iter().filter(|m| wants_bar(&m.3)).collect();
    if bars.is_empty() {
        return if cfg!(target_os = "macos") { None } else { Some(px) };
    }
    let (warn, crit) = (state["settings"]["warn"].as_f64().unwrap_or(15.0), state["settings"]["crit"].as_f64().unwrap_or(8.0));
    let n = bars.len();
    let gap = 3;
    let width = (SIZE - gap * (n + 1)) / n;
    let top = 2;
    let height = SIZE - 2 * top;
    for (i, (_, used, free, _)) in bars.iter().enumerate() {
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
    Some(px)
}

/// The text beside the icon (macOS only): the percent free of each resource set to show a number.
fn title(state: &Value) -> Option<String> {
    let shown = meters(state);
    // A bare number does not say what it is, so when any resource is number-only, every number
    // gets a little picture.
    let pictures = shown.iter().any(|m| m.3 == "percent");
    let emoji = |what: &str| match what { "ram" => "🐑", "disk" => "💾", _ => "🎮" };
    let text: Vec<String> = shown.iter().filter(|m| m.3 == "both" || m.3 == "percent")
        .map(|m| if pictures { format!("{}{:.0}%", emoji(&m.0), m.2) } else { format!("{:.0}%", m.2) }).collect();
    (cfg!(target_os = "macos") && !text.is_empty()).then(|| text.join(" "))
}

fn tooltip(state: &Value) -> String {
    let names = [("ram", "RAM"), ("disk", "Disk"), ("gpu", "GPU")];
    meters(state)
        .iter()
        .map(|(what, _, free, _)| format!("{} {:.0}% free", names.iter().find(|n| n.0 == what).map(|n| n.1).unwrap_or("?"), free))
        .collect::<Vec<_>>()
        .join(" · ")
}

// ---- the popup ----------------------------------------------------------------------------------

/// A screen or a window as (x, y, width, height), origin at the top left.
type Rect = (f64, f64, f64, f64);

/// Where the popup goes for a click at `point`: centred on it and kept inside the screen that was
/// clicked. It opens above the click where there is room (a taskbar), and below it otherwise (a menu
/// bar).
fn popup_position(point: (f64, f64), (w, h): (f64, f64), screens: &[Rect]) -> Option<(f64, f64)> {
    let (px, py) = point;
    let &(sx, sy, sw, _) = screens.iter().find(|&&(x, y, sw, sh)| px >= x && px < x + sw && py >= y && py < y + sh)?;
    let x = (px - w / 2.0).clamp(sx, (sx + sw - w).max(sx));
    let above = py - h - 12.0;
    Some((x, if above >= sy { above } else { py + 12.0 }))
}

/// Move the popup under the pointer, on whichever screen the pointer is.
///
/// On macOS everything is worked out in points. Tauri's "physical" positions there are points times
/// a scale factor that differs from screen to screen (and the tray click's position uses yet another
/// one), so with a Retina and a non-Retina screen they cannot be compared.
fn place(win: &WebviewWindow, click: Option<PhysicalPosition<f64>>) {
    let mac = cfg!(target_os = "macos");
    let unit = |scale: f64| if mac { scale } else { 1.0 };
    let point = match click {
        Some(c) if !mac => Some((c.x, c.y)),
        // The pointer's position is scaled by the primary screen's factor.
        _ => match (win.cursor_position(), win.primary_monitor()) {
            (Ok(c), Ok(Some(m))) => Some((c.x / unit(m.scale_factor()), c.y / unit(m.scale_factor()))),
            _ => None,
        },
    };
    let (Some(point), Ok(size), Ok(scale), Ok(monitors)) = (point, win.outer_size(), win.scale_factor(), win.available_monitors()) else { return };
    let screens: Vec<Rect> = monitors
        .iter()
        .map(|m| {
            let (p, s, u) = (m.position(), m.size(), unit(m.scale_factor()));
            (p.x as f64 / u, p.y as f64 / u, s.width as f64 / u, s.height as f64 / u)
        })
        .collect();
    let size = (size.width as f64 / unit(scale), size.height as f64 / unit(scale));
    if let Some((x, y)) = popup_position(point, size, &screens) {
        let _ = if mac { win.set_position(LogicalPosition::new(x, y)) } else { win.set_position(PhysicalPosition::new(x, y)) };
    }
}

fn toggle(win: &WebviewWindow, click: PhysicalPosition<f64>) {
    if win.is_visible().unwrap_or(false) {
        let _ = win.hide();
        return;
    }
    if now_ms().saturating_sub(HID_AT.load(Ordering::Relaxed)) < 400 {
        return; // that click is what just closed it
    }
    place(win, Some(click));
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
            let _ = tray.set_icon(draw_icon(&msg).map(|px| Image::new_owned(px, SIZE as u32, SIZE as u32)));
            #[cfg(target_os = "macos")]
            let _ = tray.set_title(title(&msg));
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
        .invoke_handler(tauri::generate_handler![send, quit, fit])
        .setup(|app| {
            // A menu bar app: no Dock icon, no app menu.
            #[cfg(target_os = "macos")]
            app.set_activation_policy(tauri::ActivationPolicy::Accessory);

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
                            place(&w, None);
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
                // Open on the Space in front, not on the one the popup was last shown on.
                #[cfg(target_os = "macos")]
                let _ = w.set_visible_on_all_workspaces(true);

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

#[cfg(test)]
mod tests {
    use super::popup_position;

    /// A laptop screen as the primary one, a wide screen left of it and a 4K one above.
    const SCREENS: [(f64, f64, f64, f64); 3] = [(0.0, 0.0, 1512.0, 982.0), (-3440.0, 0.0, 3440.0, 1440.0), (0.0, -2160.0, 3840.0, 2160.0)];

    #[test]
    fn stays_on_the_clicked_screen() {
        let size = (392.0, 600.0);
        assert_eq!(popup_position((1000.0, 12.0), size, &SCREENS), Some((804.0, 24.0)));
        assert_eq!(popup_position((-100.0, 12.0), size, &SCREENS), Some((-392.0, 24.0)));
        assert_eq!(popup_position((3800.0, -2148.0), size, &SCREENS), Some((3448.0, -2136.0)));
    }

    #[test]
    fn opens_above_a_taskbar() {
        assert_eq!(popup_position((1000.0, 970.0), (392.0, 600.0), &SCREENS), Some((804.0, 358.0)));
    }
}
