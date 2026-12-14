# Baa for Windows

A tray icon and a small popup around `baa-core` (the shared Rust core, in `../core`).

- The **tray icon** is the same little meters as the top bar on Linux: one bar per resource
  (memory, disk, GPU), blue normally, amber and red at the warn and crit lines. Hover for the numbers.
  Which resources, and in what order, is the `bar` setting in the core (popup → ⚙ Tray icon).
- **Left-click** opens the popup (Memory, Disk, GPU), **right-click** has Open / Quit.
- Warnings are Windows notifications. They have no buttons yet; use the popup.

## Build

```powershell
cargo install tauri-cli --version "^2"     # once
.\build.ps1                                 # core + tray app; installer ends up in src-tauri\target\release\bundle\nsis
```

For a quick run without an installer: build the core (`cd ..\core; cargo build --release`), then

```powershell
cd src-tauri
$env:BAA_CORE = "..\..\core\target\release\baa-core.exe"
cargo tauri dev
```

## What was and was not checked

Checked from Linux: the core and this app compile for `x86_64-pc-windows-msvc`, the popup renders
correctly in Chrome with real state, and the text parsers (netstat, system-process names) and the
folder walker have tests.

**Not run on Windows yet**, so test these first:
1. `baa-core status` and `baa-core watch` print sensible numbers (memory, disk, processes).
2. The tray icon appears and its bars move; the popup opens above the taskbar and closes when it loses focus.
3. Disk tab → Scan disk → the lists look right (pip/npm caches are under `%LOCALAPPDATA%`).
4. Trash a cache: it should land in the Recycle Bin and be restorable from Explorer.
5. Stopping a process from the Memory tab (`taskkill` asks, `TerminateProcess` forces).
6. Worktree removal (`git worktree remove`) on a real repo.

## Known gaps

- Command lines and working directories of other processes are not read, so dev servers are
  recognised by name and port only, and a worktree in use by a running editor is not detected
  (git itself still refuses to remove a locked folder or a dirty tree).
- Orphan detection is off: Windows never re-parents a process, so there is nothing to detect.
- No autostart yet (put a shortcut to `Baa.exe` in `shell:startup`), and no sound.
- NVIDIA GPUs only, through `nvidia-smi`.
