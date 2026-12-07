# Baa for Linux (early version)

This Linux implementation lives alongside the original macOS application. It
uses Linux MemAvailable, shows free space on the home filesystem, and lists the
current user's largest processes. Selecting a process asks for confirmation
before sending SIGTERM; processes are never stopped automatically. A large
process is not necessarily abandoned, and RSS can include shared memory.

The tray warns below 15% available RAM and gives a critical warning below 8%.
Status is shown with coloured dots (🟢 normal, 🟡 below 15% free, 🔴 below 8%
free) in the panel label and beside the RAM, GPU and home-disk lines, since
AppIndicator labels and menus cannot colour text. Low-memory notifications name
the largest processes.
On NVIDIA systems with `nvidia-smi`, it also shows GPU utilization, free VRAM,
and driver-reported GPU processes, with warnings at the same free-memory
thresholds. GPU processes owned by the current user can be stopped after
confirmation. The process list depends on the driver's reporting and may not
account for all VRAM (for example, graphics and driver allocations). AMD and
Intel GPU monitoring are not yet supported. Missing NVIDIA tools do not affect
RAM monitoring.

The leftover detection, disk cleanup, "ask AI", trend warning, notification
policy, score and warning levels are not written in Python. They live in the
shared Rust core (`core/`), the same code the macOS app is moving to, and the
tray only draws what `baa-core watch` sends. Build it once:

    cd core && cargo build --release

The tray looks for `core/target/release/baa-core`, then `$BAA_CORE`, then
`baa-core` on PATH. Choose **Open Baa…** in the tray menu (or start with
`--show`) for the window: a Memory tab (health, trend, leftovers you can
shear, biggest apps) and a Disk tab (dev junk, things agents left behind,
"find more space"). Warning levels and the baa sound are under ⚙ and 🔊.

Agent leftovers (git worktrees under `~/worktrees` or `.claude/worktrees`,
`/tmp/claude-*`, old Claude shell snapshots, big old items in Downloads) are
listed for one-at-a-time review. They are never part of a bulk clean, and a
worktree is only offered when it is clean, fully pushed, untouched for three
days and no process is working inside it. Removal uses plain
`git worktree remove`, never `--force`; other items go to the Trash.

Ubuntu requires Python 3, GTK 3, and the Ayatana AppIndicator introspection
package (`python3-gi gir1.2-gtk-3.0 gir1.2-ayatanaappindicator3-0.1`). GNOME
also needs an AppIndicator extension, such as Ubuntu's default extension.
Run `/usr/bin/python3 linux/baa.py --status` for a terminal readout, or omit
`--status` to launch the tray app.

The original Baa project is by Selvi Arora and is distributed under the MIT
license in the repository root.
