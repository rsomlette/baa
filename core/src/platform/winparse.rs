//! Windows text formats, parsed on every OS so their tests run everywhere; only Windows calls them.
#![allow(dead_code)]

pub(crate) fn is_system(exe: &str, name: &str) -> bool {
    const NAMES: [&str; 12] = ["system", "registry", "smss.exe", "csrss.exe", "wininit.exe", "winlogon.exe", "services.exe", "lsass.exe", "svchost.exe", "dwm.exe", "fontdrvhost.exe", "explorer.exe"];
    let exe = exe.to_ascii_lowercase().replace('/', "\\");
    exe.starts_with("c:\\windows\\") || NAMES.contains(&name.to_ascii_lowercase().as_str())
}

/// `netstat -ano` rows: `  TCP    0.0.0.0:3000    0.0.0.0:0    LISTENING    4321` (IPv6 as `[::]:3000`).
pub(crate) fn parse_netstat(text: &str) -> Vec<(u32, u16)> {
    text.lines()
        .filter_map(|line| {
            let f: Vec<&str> = line.split_whitespace().collect();
            if f.len() < 5 || !f[0].starts_with("TCP") || !f[3].eq_ignore_ascii_case("LISTENING") {
                return None;
            }
            let port = f[1].rsplit(':').next()?.parse().ok()?;
            Some((f[4].parse().ok()?, port))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn listening_rows_give_pid_and_port_for_v4_and_v6() {
        let text = "Active Connections\n\n  Proto  Local Address          Foreign Address        State           PID\n  TCP    0.0.0.0:3000           0.0.0.0:0              LISTENING       4321\n  TCP    [::]:5432              [::]:0                 LISTENING       99\n  TCP    127.0.0.1:50000        127.0.0.1:3000         ESTABLISHED     4321\n  UDP    0.0.0.0:5353           *:*                                    12\n";
        assert_eq!(parse_netstat(text), vec![(4321, 3000), (99, 5432)]);
    }

    #[test]
    fn windows_itself_is_not_suggested_for_stopping() {
        assert!(is_system("C:\\Windows\\System32\\svchost.exe", "svchost.exe"));
        assert!(is_system("", "System"));
        assert!(!is_system("C:\\Users\\me\\node.exe", "node.exe"));
    }
}
