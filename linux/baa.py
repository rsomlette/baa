#!/usr/bin/python3
"""A small, Linux-native memory monitor for the Baa project."""
import argparse
import csv
import io
import os
from pathlib import Path
import signal
import subprocess
import sys
import time


def memory_info(path=Path('/proc/meminfo')):
    values = {}
    for line in path.read_text().splitlines():
        key, _, value = line.partition(':')
        if value.strip():
            values[key] = int(value.split()[0]) * 1024
    return values['MemTotal'], values['MemAvailable']


def processes(proc=Path('/proc')):
    found = []
    for directory in proc.iterdir():
        if not directory.name.isdigit():
            continue
        try:
            if directory.stat().st_uid != os.getuid():
                continue
            stat = (directory / 'stat').read_text()
            name = stat[stat.index('(') + 1:stat.rindex(')')]
            fields = stat[stat.rindex(')') + 2:].split()
            rss = int(fields[21]) * os.sysconf('SC_PAGE_SIZE')
            start = int(fields[19])
            if rss > 0 and int(directory.name) != os.getpid():
                found.append((rss, int(directory.name), start, name))
        except (OSError, ValueError, IndexError):
            continue
    return sorted(found, reverse=True)


def human(size):
    for unit in ('B', 'KiB', 'MiB', 'GiB', 'TiB'):
        if size < 1024 or unit == 'TiB':
            return f'{size:.1f} {unit}'
        size /= 1024


WARN_BELOW = 15
CRITICAL_BELOW = 8
LEVEL_DOTS = {'normal': '🟢', 'low': '🟡', 'critical': '🔴'}


def level_for(percent_free):
    """Classify a free-space percentage as 'normal', 'low' or 'critical'."""
    if percent_free < CRITICAL_BELOW:
        return 'critical'
    if percent_free < WARN_BELOW:
        return 'low'
    return 'normal'


def dot(percent_free):
    """Coloured status dot for a free-space percentage (the tray can't colour text)."""
    return LEVEL_DOTS[level_for(percent_free)]


FRIENDLY_NAMES = {
    'Isolated Web Co': 'Firefox tab',
    'Web Content': 'Firefox tab',
    'WebExtensions': 'Firefox extension',
    'RDD Process': 'Firefox media',
    'Privileged Cont': 'Firefox (privileged)',
}


def friendly(name):
    """Turn a truncated process name into something readable."""
    return FRIENDLY_NAMES.get(name, name)


def culprits(entries, count=3):
    """Summarise the biggest (size, name) pairs, e.g. 'Firefox tab 38.2 GiB, python 2.3 GiB'."""
    return ', '.join(f'{friendly(name)} {human(size)}' for size, name in entries[:count])


def gpu_info():
    """Return NVIDIA device and process data, or None if unavailable."""
    def query(arguments):
        result = subprocess.run(['nvidia-smi', *arguments, '--format=csv,noheader,nounits'],
                                capture_output=True, text=True, timeout=3, check=True)
        return list(csv.reader(io.StringIO(result.stdout), skipinitialspace=True))

    try:
        devices = []
        for uuid, name, total, free, utilization in query([
                '--query-gpu=uuid,name,memory.total,memory.free,utilization.gpu']):
            devices.append((uuid, name, int(total) * 1048576, int(free) * 1048576, int(utilization)))
        if not devices:
            return None
        entries = []
        try:
            for uuid, pid, name, used in query([
                    '--query-compute-apps=gpu_uuid,pid,process_name,used_memory']):
                try:
                    entries.append((uuid, int(pid), name, int(used) * 1048576))
                except ValueError:
                    continue
        except (OSError, subprocess.SubprocessError, ValueError):
            pass
        return devices, entries
    except (OSError, subprocess.SubprocessError, ValueError):
        return None


def tray():
    import gi
    gi.require_version('Gtk', '3.0')
    gi.require_version('AyatanaAppIndicator3', '0.1')
    from gi.repository import Gtk, GLib, AyatanaAppIndicator3 as Indicator

    icon = str(Path(__file__).resolve().parent.parent / 'icon' / 'icon_1024.png')
    indicator = Indicator.Indicator.new('baa-linux', icon, Indicator.IndicatorCategory.SYSTEM_SERVICES)
    indicator.set_status(Indicator.IndicatorStatus.ACTIVE)
    state = {'level': None, 'last_notice': 0, 'gpu': {}}

    def stop_process(_item, process, gpu_memory=None):
        rss, pid, start, name = process
        dialog = Gtk.MessageDialog(None, 0, Gtk.MessageType.WARNING, Gtk.ButtonsType.CANCEL,
                                   f'Stop {name} (PID {pid})?')
        detail = f'Estimated GPU memory: {human(gpu_memory)}. ' if gpu_memory is not None else f'Estimated resident memory: {human(rss)}. '
        dialog.format_secondary_text('This may interrupt work or cause unsaved data loss. ' + detail + 'Only this process receives SIGTERM; memory may not be immediately reclaimed.')
        dialog.add_button('Stop process', Gtk.ResponseType.OK)
        response = dialog.run()
        dialog.destroy()
        if response != Gtk.ResponseType.OK:
            return
        try:
            if not hasattr(os, 'pidfd_open') or not hasattr(signal, 'pidfd_send_signal'):
                raise OSError('Safe process signalling is not supported by this Python/kernel.')
            fd = os.pidfd_open(pid)
            try:
                current = next((p for p in processes() if p[1] == pid), None)
                if current is None or current[2] != start:
                    raise OSError('Process has exited or changed; nothing was stopped.')
                signal.pidfd_send_signal(fd, signal.SIGTERM)
            finally:
                os.close(fd)
        except OSError as exc:
            error = Gtk.MessageDialog(None, 0, Gtk.MessageType.ERROR, Gtk.ButtonsType.CLOSE, 'Could not stop process')
            error.format_secondary_text(str(exc))
            error.run()
            error.destroy()
        refresh()

    def add(menu, text, callback=None):
        item = Gtk.MenuItem(label=text)
        if callback:
            item.connect('activate', callback)
        else:
            item.set_sensitive(False)
        menu.append(item)
        return item

    def refresh():
        try:
            total, available = memory_info()
            percent = available * 100 / total
            level = level_for(percent)
            indicator.set_label(f'{dot(percent)} {percent:.0f}% free', '🟢 100% free')
            indicator.set_title(f'Baa: {human(available)} available of {human(total)}')
            menu = Gtk.Menu()
            add(menu, f'{dot(percent)} RAM available: {human(available)} / {human(total)} ({percent:.0f}%)')
            disk = os.statvfs(str(Path.home()))
            disk_percent = 100 * disk.f_bavail / disk.f_blocks if disk.f_blocks else 100
            add(menu, f'{dot(disk_percent)} Home disk available: {human(disk.f_bavail * disk.f_frsize)} ({disk_percent:.0f}%)')
            menu.append(Gtk.SeparatorMenuItem())
            gpu = gpu_info()
            current_processes = processes()
            if gpu:
                devices, gpu_processes = gpu
                if devices[0][2]:
                    first_gpu = 100 * devices[0][3] / devices[0][2]
                    indicator.set_label(f'{dot(percent)} RAM {percent:.0f}% | {dot(first_gpu)} GPU {first_gpu:.0f}% free',
                                        '🟢 RAM 100% | 🟢 GPU 100% free')
                by_pid = {process[1]: process for process in current_processes}
                for uuid, name, gpu_total, gpu_free, utilization in devices:
                    gpu_percent = 100 * gpu_free / gpu_total if gpu_total else 0
                    add(menu, f'{dot(gpu_percent)} {name}: {human(gpu_free)} / {human(gpu_total)} VRAM free ({gpu_percent:.0f}%)')
                    add(menu, f'GPU utilization: {utilization}%')
                    for _, pid, process_name, used in sorted((p for p in gpu_processes if p[0] == uuid), key=lambda p: p[3], reverse=True)[:10]:
                        process = by_pid.get(pid)
                        label = f'{Path(process_name).name[:25]} | {human(used)} VRAM | PID {pid}'
                        item = add(menu, label)
                        if process:
                            item.set_sensitive(True)
                            item.connect('activate', stop_process, process, used)
                    gpu_level = level_for(gpu_percent)
                    previous, last = state['gpu'].get(uuid, (None, 0))
                    now = time.monotonic()
                    if gpu_level != 'normal' and (gpu_level != previous or now - last > 900):
                        top_gpu = sorted(((p[3], Path(p[2]).name) for p in gpu_processes if p[0] == uuid), reverse=True)
                        detail = f' Biggest: {culprits(top_gpu)}.' if top_gpu else ''
                        subprocess.Popen(['notify-send', '-a', 'Baa', 'GPU memory running low',
                                          f'{name}: {gpu_percent:.0f}% VRAM free ({human(gpu_free)}).{detail}'])
                        last = now
                    state['gpu'][uuid] = (gpu_level, last)
                menu.append(Gtk.SeparatorMenuItem())
            add(menu, 'Largest processes (click to review)')
            for process in current_processes[:10]:
                rss, pid, _, name = process
                item = add(menu, f'{name[:32]}  |  {human(rss)}  |  PID {pid}')
                item.set_sensitive(True)
                item.connect('activate', stop_process, process)
            menu.append(Gtk.SeparatorMenuItem())
            add(menu, 'Refresh', lambda _: refresh())
            add(menu, 'Quit Baa', lambda _: Gtk.main_quit())
            menu.show_all()
            indicator.set_menu(menu)
            now = time.monotonic()
            if level != 'normal' and (level != state['level'] or now - state['last_notice'] > 900):
                top = culprits([(rss, name) for rss, _, _, name in current_processes])
                detail = f' Biggest: {top}.' if top else ''
                subprocess.Popen(['notify-send', '-a', 'Baa', 'Memory running low',
                                  f'{percent:.0f}% available ({human(available)}).{detail}'])
                state['last_notice'] = now
            state['level'] = level
        except (OSError, ValueError, KeyError) as exc:
            print(f'Baa refresh failed: {exc}', file=sys.stderr)
        return True

    refresh()
    GLib.timeout_add_seconds(10, refresh)
    Gtk.main()


def main():
    parser = argparse.ArgumentParser(description='Baa Linux memory monitor')
    parser.add_argument('--status', action='store_true', help='print memory and largest processes')
    args = parser.parse_args()
    if args.status:
        total, available = memory_info()
        print(f'RAM available: {human(available)} / {human(total)} ({available / total:.0%})')
        for rss, pid, _, name in processes()[:10]:
            print(f'{pid:>7}  {human(rss):>10}  {name}')
        gpu = gpu_info()
        if gpu:
            devices, gpu_processes = gpu
            for uuid, name, total, free, utilization in devices:
                print(f'\n{name}: {human(free)} / {human(total)} VRAM free; GPU utilization {utilization}%')
                for _, pid, process_name, used in sorted((p for p in gpu_processes if p[0] == uuid), key=lambda p: p[3], reverse=True):
                    print(f'{pid:>7}  {human(used):>10}  {process_name}')
        else:
            print('\nNVIDIA GPU information unavailable.')
    else:
        tray()


if __name__ == '__main__':
    main()
