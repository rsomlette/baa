//! What the top-bar item shows. The core keeps the choice so every UI (GNOME, macOS) draws the same thing;
//! a UI only decides how to draw a slot, and drops slots it cannot fill (no GPU, say).

use serde::{Deserialize, Serialize};

pub const WHATS: [&str; 3] = ["ram", "disk", "gpu"];
pub const SHOWS: [&str; 3] = ["both", "bar", "percent"];

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Slot {
    pub what: String,
    pub show: String,
}

pub fn default_bar() -> Vec<Slot> {
    WHATS.iter().map(|w| Slot { what: w.to_string(), show: "both".into() }).collect()
}

/// `ram:both,disk:bar,gpu:percent`. Order is kept; a resource left out (or `:off`) is hidden;
/// anything unknown is ignored. `None` when nothing usable is left, so a typo cannot blank the bar.
pub fn parse(spec: &str) -> Option<Vec<Slot>> {
    let mut slots: Vec<Slot> = Vec::new();
    for part in spec.split(',') {
        let (what, show) = part.trim().split_once(':').unwrap_or((part.trim(), "both"));
        if !WHATS.contains(&what) || !SHOWS.contains(&show) || slots.iter().any(|s| s.what == what) {
            continue;
        }
        slots.push(Slot { what: what.into(), show: show.into() });
    }
    if slots.is_empty() { None } else { Some(slots) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_order_and_drops_what_it_does_not_know() {
        let s = parse("gpu:bar, ram , nope:both,disk:wide,ram:percent").unwrap();
        assert_eq!(s.iter().map(|x| (x.what.as_str(), x.show.as_str())).collect::<Vec<_>>(), vec![("gpu", "bar"), ("ram", "both")]);
    }

    #[test]
    fn a_typo_cannot_blank_the_bar() {
        assert_eq!(parse("off"), None);
        assert_eq!(parse(""), None);
        assert_eq!(parse("ram:off"), None);
    }

    #[test]
    fn the_default_shows_everything() {
        assert_eq!(default_bar().len(), 3);
    }
}
