# baa-core

The shared brain of Baa. One Rust crate with a `Platform` trait (`src/platform/`: Linux reads
`/proc`, macOS uses `ps`, `lsof`, `launchctl` and `proc_pidpath`); every rule, threshold and
notification decision is written once, in `engine.rs`, `disk.rs` and `brain.rs`. The UIs only draw.

    cargo build --release
    cargo test

| command | what it does |
| --- | --- |
| `status [--json]` | RAM, disk, biggest processes |
| `scan [--json]` / `free <id\|all>` | memory leftovers, and stopping them |
| `disk [--json]` / `clean <id\|all>` | dev junk and agent leftovers; `all` skips review items |
| `space [--json]` | biggest folders in the home directory |
| `ask [--json]` | opt-in: asks your `claude` or `pi` CLI which big folders are safe (names and sizes only) |
| `watch [--interval N]` | long-running mode for UIs, below |

## `watch` protocol

Output is one JSON object per line.

- `{"type":"state", …}` the whole picture, after every change: `memory`, `free_pct`, `health`
  (`id`, `word`, `dot`, `title`, `line`), `spark`, `apps`, `findings`, `groups`, `disk`
  (`junk`, `scanned`, `low`, …), `space`, `verdicts`, `ai`, `busy`, `score`, `settings`.
- `{"type":"notice", title, subtitle, body, button, action}` show a notification; if the user
  presses the button, send `action.kind` and `action.id` back (`free <id>` or `clean <id>`).
- `{"type":"toast","text":…}` a short confirmation. `{"type":"sheared","bytes":…}` a free worked.

Input is one command per line: `free <id>`, `free-all`, `clean <id>`, `disk-scan [min-age-secs]`,
`space`, `ask`, `set warn|crit <n>`, `set trend|muted on|off`, `tick`, `test`, `quit`.

Settings, the score and the leftovers already announced are kept in `~/.config/baa/`.
