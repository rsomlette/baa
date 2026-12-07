//! Parsers for `lsof -F` output (macOS uses lsof for ports and working directories).
use std::collections::HashMap;

/// `lsof -nP -iTCP -sTCP:LISTEN -Fpn`: `p<pid>` lines, each followed by `n<addr>:<port>` lines.
pub(crate) fn parse_ports(text: &str) -> HashMap<u32, Vec<u16>> {
    let mut out: HashMap<u32, Vec<u16>> = HashMap::new();
    let mut current = 0u32;
    for line in text.lines() {
        if let Some(pid) = line.strip_prefix('p') {
            current = pid.parse().unwrap_or(0);
        } else if let Some(addr) = line.strip_prefix('n') {
            let port = addr.rsplit_once(':').and_then(|(_, p)| p.parse::<u16>().ok());
            if let (Some(port), true) = (port, current != 0) {
                let ports = out.entry(current).or_default();
                if !ports.contains(&port) {
                    ports.push(port);
                }
            }
        }
    }
    out
}

/// `lsof -a -d cwd -p <pids> -Fpn`: `p<pid>` then `n<path>`.
pub(crate) fn parse_cwds(text: &str) -> HashMap<u32, String> {
    let mut out = HashMap::new();
    let mut current = 0u32;
    for line in text.lines() {
        if let Some(pid) = line.strip_prefix('p') {
            current = pid.parse().unwrap_or(0);
        } else if let Some(path) = line.strip_prefix('n') {
            if current != 0 {
                out.insert(current, path.to_string());
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ports_are_grouped_and_deduplicated() {
        let p = parse_ports("p100\nn*:3000\nn[::1]:3000\nn127.0.0.1:5173\np200\nn*:8080\n");
        assert_eq!(p[&100], vec![3000, 5173]);
        assert_eq!(p[&200], vec![8080]);
    }

    #[test]
    fn ports_ignore_junk() {
        assert!(parse_ports("n*:3000\npabc\nn*:http\n").is_empty());
    }

    #[test]
    fn cwds_keep_paths_with_spaces() {
        let c = parse_cwds("p9\nn/Users/me/My Project\np10\nn/tmp\n");
        assert_eq!(c[&9], "/Users/me/My Project");
        assert_eq!(c[&10], "/tmp");
    }
}
