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
The app does not yet implement the macOS app's leftover detection, disk
cleanup, AI advice, trend prediction, or configuration controls.

Ubuntu requires Python 3, GTK 3, and the Ayatana AppIndicator introspection
package (`python3-gi gir1.2-gtk-3.0 gir1.2-ayatanaappindicator3-0.1`). GNOME
also needs an AppIndicator extension, such as Ubuntu's default extension.
Run `/usr/bin/python3 linux/baa.py --status` for a terminal readout, or omit
`--status` to launch the tray app.

The original Baa project is by Selvi Arora and is distributed under the MIT
license in the repository root.
