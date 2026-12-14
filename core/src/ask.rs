//! Opt-in "ask AI": which of the big folders rules cannot judge are safe to delete. It goes through
//! the user's own `claude` or `pi` CLI, so there is no key to set up. Only folder names and sizes are
//! sent, never file contents, and nothing is ever deleted from here.
use crate::engine::size;
use crate::model::{Space, Verdict};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

pub struct Cli {
    pub name: &'static str,
    pub path: PathBuf,
    pub args: Vec<&'static str>,
}

/// First executable called `name` in the usual places, then on PATH. On Windows a tool is
/// `claude.exe` or `claude.cmd`.
fn find(name: &str, home: &Path) -> Option<PathBuf> {
    let usual = ["/opt/homebrew/bin", "/usr/local/bin"]
        .map(PathBuf::from)
        .into_iter()
        .chain([home.join(".local/bin"), home.join(".claude/local"), home.join("AppData/Roaming/npm")]);
    let on_path: Vec<PathBuf> = std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()).filter(|d| !d.as_os_str().is_empty()).collect();
    let names: Vec<String> = if cfg!(windows) { ["", ".exe", ".cmd"].iter().map(|e| format!("{name}{e}")).collect() } else { vec![name.to_string()] };
    usual.chain(on_path).flat_map(|d| names.iter().map(move |n| d.join(n))).find(|p| p.is_file())
}

pub fn cli(home: &Path) -> Option<Cli> {
    if let Some(path) = find("claude", home) {
        return Some(Cli { name: "Claude", path, args: vec!["-p", "--tools", "", "--model", "sonnet"] });
    }
    find("pi", home).map(|path| Cli { name: "pi", path, args: vec!["-p", "--no-session", "--no-tools"] })
}

/// The big folders, plus what is inside the ones that are not obviously yours (caches, hidden
/// folders). Your own folders are sent by name only.
pub fn folders(home: &Path, space: &[Space]) -> HashMap<String, f64> {
    let mut out = HashMap::new();
    let prefix = format!("{}/", home.display());
    for d in space.iter().take(10) {
        out.insert(d.path.clone(), d.bytes);
        let rel = d.path.strip_prefix(&prefix).unwrap_or(&d.path);
        if !(rel.starts_with("Library/") || rel.starts_with('.')) {
            continue;
        }
        #[cfg(windows)]
        {
            // No `du` here: list the folder's children and size each one.
            if let Ok(rd) = std::fs::read_dir(&d.path) {
                for e in rd.flatten() {
                    let bytes = crate::walk::size(&e.path());
                    if bytes >= 1_000_000_000 {
                        out.insert(e.path().display().to_string(), bytes as f64);
                    }
                }
            }
        }
        #[cfg(not(windows))]
        if let Ok(o) = Command::new("du").args(["-kx", "-d", "2", &d.path]).output() {
            for l in String::from_utf8_lossy(&o.stdout).lines() {
                let mut f = l.splitn(2, '\t');
                if let (Some(kb), Some(path)) = (f.next().and_then(|k| k.parse::<f64>().ok()), f.next()) {
                    if kb * 1024.0 >= 1e9 {
                        out.insert(path.to_string(), kb * 1024.0);
                    }
                }
            }
        }
    }
    out
}

pub fn prompt(home: &Path, sizes: &HashMap<String, f64>) -> String {
    let mut rows: Vec<(&String, &f64)> = sizes.iter().collect();
    rows.sort_by(|a, b| b.1.partial_cmp(a.1).unwrap_or(std::cmp::Ordering::Equal));
    let home = home.to_string_lossy();
    let lines: Vec<String> = rows.iter().map(|(p, b)| format!("{}\t{}", size(**b), p.replacen(home.as_ref(), "~", 1))).collect();
    format!(
        "Someone wants to free disk space on their computer. These are the biggest folders in their home (size, path). \
         For the most useful paths, say whether deleting it is safe. Reply with ONLY a JSON array, no other text: \
         [{{\"path\": \"~/...\", \"name\": \"2-4 plain words, eg Spotify cache\", \"verdict\": \"safe\" | \"app\" | \"yours\" | \"unsure\", \"why\": \"under 12 words\"}}]. \
         safe = caches, build output, logs or old downloads that regenerate or aren't needed. \
         app = an installed app needs it (its models, data, settings), so deleting breaks it or it downloads again. \
         yours = the person's own files or projects. unsure = can't tell. \
         Prefer the most specific path, skip a parent if you judged its children. At most 10 items, biggest first.\n\n{}",
        lines.join("\n")
    )
}

/// Pull the JSON array out of whatever the model said around it.
pub fn parse_answer(text: &str, home: &Path, sizes: &HashMap<String, f64>) -> Option<Vec<Verdict>> {
    let (a, b) = (text.find('[')?, text.rfind(']')?);
    if a >= b {
        return None;
    }
    let items: Vec<HashMap<String, String>> = serde_json::from_str(&text[a..=b]).ok()?;
    let home = home.to_string_lossy();
    Some(
        items
            .into_iter()
            .filter_map(|i| {
                let path = i.get("path")?;
                let full = if let Some(rest) = path.strip_prefix('~') { format!("{home}{rest}") } else { path.clone() };
                Some(Verdict {
                    bytes: sizes.get(&full).copied().unwrap_or(0.0),
                    verdict: i.get("verdict").cloned().unwrap_or_else(|| "unsure".into()),
                    why: i.get("why").cloned().unwrap_or_default(),
                    name: i.get("name").cloned().unwrap_or_else(|| full.rsplit('/').next().unwrap_or("").to_string()),
                    path: full,
                })
            })
            .collect(),
    )
}

/// Run the user's own CLI on one prompt and return what it printed.
pub fn run(c: &Cli, prompt: String, timeout: Duration) -> Result<String, String> {
    let mut child = Command::new(&c.path)
        .args(&c.args)
        .arg(prompt)
        .current_dir(std::env::temp_dir())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| format!("couldn't start {}", c.name))?;
    let mut stdout = child.stdout.take().ok_or("no output")?;
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut text = String::new();
        let _ = std::io::Read::read_to_string(&mut stdout, &mut text);
        let _ = tx.send(text);
    });
    let text = match rx.recv_timeout(timeout) {
        Ok(t) => t,
        Err(_) => {
            let _ = child.kill();
            let _ = child.wait();
            return Err(format!("{} didn't answer in time, try again", c.name));
        }
    };
    let _ = child.wait();
    Ok(text)
}

pub fn ask(home: &Path, space: &[Space], timeout: Duration) -> Result<Vec<Verdict>, String> {
    let c = cli(home).ok_or("no claude or pi CLI found")?;
    let sizes = folders(home, space);
    let text = run(&c, prompt(home, &sizes), timeout)?;
    parse_answer(&text, home, &sizes).ok_or_else(|| format!("{} didn't answer in time, try again", c.name))
}

/// "Describe the top bar you want": only the person's own sentence is sent, nothing from the machine.
pub fn ask_bar(home: &Path, request: &str, timeout: Duration) -> Result<String, String> {
    let c = cli(home).ok_or("no claude or pi CLI found")?;
    let prompt = format!(
        "A small system monitor shows an item in the menu bar. It can show up to three resources: ram, disk, gpu. \
         Each is drawn as: both (a little bar and a number), bar (bar only) or percent (number only). \
         The person says what they want. Reply with ONLY these two lines and nothing else:\n\
         bar=<resource>:<how>,<resource>:<how>   (in the order to show them; leave out what they do not want)\n\
         icon=on|off   (a small sheep in front; off unless they ask for it)\n\n\
         They said: {}",
        request.replace('\n', " ")
    );
    run(&c, prompt, timeout)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_answer_is_found_inside_chatter() {
        let sizes = HashMap::from([("/home/u/.cache/foo".to_string(), 5e9)]);
        let text = "Sure! Here you go:\n[{\"path\": \"~/.cache/foo\", \"name\": \"Foo cache\", \"verdict\": \"safe\", \"why\": \"regenerates\"}]\nHope that helps.";
        let v = parse_answer(text, Path::new("/home/u"), &sizes).unwrap();
        assert_eq!(v.len(), 1);
        assert_eq!((v[0].path.as_str(), v[0].bytes, v[0].verdict.as_str()), ("/home/u/.cache/foo", 5e9, "safe"));
    }

    #[test]
    fn missing_fields_fall_back_to_unsure() {
        let v = parse_answer("[{\"path\": \"/x/y\"}]", Path::new("/home/u"), &HashMap::new()).unwrap();
        assert_eq!((v[0].verdict.as_str(), v[0].name.as_str()), ("unsure", "y"));
    }

    #[test]
    fn rubbish_is_not_an_answer() {
        assert!(parse_answer("no json here", Path::new("/h"), &HashMap::new()).is_none());
        assert!(parse_answer("] [", Path::new("/h"), &HashMap::new()).is_none());
    }

    #[test]
    fn the_prompt_sends_sizes_and_paths_only() {
        let sizes = HashMap::from([("/home/u/Documents".to_string(), 3e9)]);
        let p = prompt(Path::new("/home/u"), &sizes);
        assert!(p.contains("~/Documents") && !p.contains("/home/u"));
    }
}
