#!/usr/bin/python3
"""A small, Linux-native memory monitor for the Baa project."""
import argparse
import csv
import io
import os
from pathlib import Path
import signal
import shutil
import subprocess
import sys
import threading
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


def play_baa():
    """The little baa when freeing actually frees something."""
    wav = Path(__file__).resolve().parent.parent / 'sounds' / 'baa.wav'
    for player in ('pw-play', 'paplay', 'aplay'):
        if shutil.which(player) and wav.exists():
            subprocess.Popen([player, str(wav)], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
            return


def tray():
    import gi
    gi.require_version('Gtk', '3.0')
    gi.require_version('AyatanaAppIndicator3', '0.1')
    from gi.repository import Gtk, GLib, AyatanaAppIndicator3 as Indicator
    sys.path.insert(0, str(Path(__file__).resolve().parent))
    from core_client import CoreClient, find_core
    from window import BaaWindow, size

    icon = str(Path(__file__).resolve().parent.parent / 'icon' / 'icon_1024.png')
    indicator = Indicator.Indicator.new('baa-linux', icon, Indicator.IndicatorCategory.SYSTEM_SERVICES)
    indicator.set_status(Indicator.IndicatorStatus.ACTIVE)
    state = {'gpu': {}, 'last': None}

    client = CoreClient(lambda message: on_message(message), post=GLib.idle_add)
    window = BaaWindow(client, Gtk.main_quit)

    def show_window(_item=None):
        window.show_all()
        window.limits.set_visible(False)
        window.present()
        window.refresh()
        client.send('disk-scan 900')

    def notify(notice):
        """A desktop notification; when it has a button, pressing it sends the command to the core."""
        body = '\n'.join(part for part in (notice['subtitle'], notice['body']) if part)
        command = ['notify-send', '-a', 'Baa', '-i', icon, notice['title'], body]
        action = notice.get('action')
        if notice.get('button') and action:
            command[1:1] = ['--action=do=' + notice['button'], '--wait']

        def run():
            try:
                result = subprocess.run(command, capture_output=True, text=True, timeout=600)
            except (OSError, subprocess.SubprocessError):
                return
            if action and result.stdout.strip() == 'do':
                client.send(f'{action["kind"]} {action["id"]}')
        threading.Thread(target=run, daemon=True).start()

    def on_message(message):
        kind = message.get('type')
        if kind == 'state':
            state['last'] = message
            window.update(message)
            refresh_tray(message)
        elif kind == 'notice':
            notify(message)
        elif kind == 'toast':
            window.flash(message['text'])
        elif kind == 'sheared':
            window.burst()
            if state['last'] and not state['last']['settings']['muted']:
                play_baa()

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
        client.send('tick')

    def add(menu, text, callback=None):
        item = Gtk.MenuItem(label=text)
        if callback:
            item.connect('activate', callback)
        else:
            item.set_sensitive(False)
        menu.append(item)
        return item

    def refresh_tray(st):
        """The panel label and the menu. The rules and numbers all come from the core."""
        try:
            h, percent = st['health'], st['free_pct']
            gpu = gpu_info()
            label = f'{h["dot"]} {percent}% free'
            if gpu and gpu[0][0][2]:
                first_gpu = 100 * gpu[0][0][3] / gpu[0][0][2]
                label = f'{h["dot"]} RAM {percent}% | {dot(first_gpu)} GPU {first_gpu:.0f}% free'
            indicator.set_label(label, '🟢 RAM 100% | 🟢 GPU 100% free')
            mem = st['memory']
            indicator.set_title(f'Baa: {human(mem["available_bytes"])} available of {human(mem["total_bytes"])}')
            menu = Gtk.Menu()
            add(menu, 'Open Baa…', show_window)
            menu.append(Gtk.SeparatorMenuItem())
            add(menu, f'{h["dot"]} RAM {h["title"]}: {human(mem["available_bytes"])} / {human(mem["total_bytes"])} ({percent}%)')
            add(menu, h['line'])
            disk = st['disk']
            if disk['total_bytes']:
                disk_percent = 100 * disk['free_bytes'] / disk['total_bytes']
                add(menu, f'{dot(disk_percent)} Home disk available: {human(disk["free_bytes"])} ({disk_percent:.0f}%)')
            if st['findings']:
                menu.append(Gtk.SeparatorMenuItem())
                add(menu, f'🧶 {len(st["findings"])} leftovers · {size(st["freeable_bytes"])}')
                add(menu, f'✂️  Shear all ({size(st["freeable_bytes"])})', lambda _i: client.send('free-all'))
            menu.append(Gtk.SeparatorMenuItem())
            current_processes = processes()
            if gpu:
                devices, gpu_processes = gpu
                by_pid = {process[1]: process for process in current_processes}
                for uuid, name, gpu_total, gpu_free, utilization in devices:
                    gpu_percent = 100 * gpu_free / gpu_total if gpu_total else 0
                    add(menu, f'{dot(gpu_percent)} {name}: {human(gpu_free)} / {human(gpu_total)} VRAM free ({gpu_percent:.0f}%)')
                    add(menu, f'GPU utilization: {utilization}%')
                    for _, pid, process_name, used in sorted((p for p in gpu_processes if p[0] == uuid), key=lambda p: p[3], reverse=True)[:10]:
                        process = by_pid.get(pid)
                        item = add(menu, f'{Path(process_name).name[:25]} | {human(used)} VRAM | PID {pid}')
                        if process:
                            item.set_sensitive(True)
                            item.connect('activate', stop_process, process, used)
                    notify_gpu(uuid, name, gpu_percent, gpu_free, gpu_processes)
                menu.append(Gtk.SeparatorMenuItem())
            add(menu, 'Largest processes (click to review)')
            for process in current_processes[:10]:
                rss, pid, _, name = process
                item = add(menu, f'{name[:32]}  |  {human(rss)}  |  PID {pid}')
                item.set_sensitive(True)
                item.connect('activate', stop_process, process)
            menu.append(Gtk.SeparatorMenuItem())
            add(menu, 'Refresh', lambda _: client.send('tick'))
            add(menu, 'Quit Baa', lambda _: Gtk.main_quit())
            menu.show_all()
            indicator.set_menu(menu)
        except (OSError, ValueError, KeyError) as exc:
            print(f'Baa refresh failed: {exc}', file=sys.stderr)

    def notify_gpu(uuid, name, gpu_percent, gpu_free, gpu_processes):
        """GPU memory is read here (NVIDIA only), so its warning is raised here, with the same limits."""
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

    if not find_core():
        menu = Gtk.Menu()
        add(menu, 'baa-core is not built. Run: cd core && cargo build --release')
        add(menu, 'Quit Baa', lambda _: Gtk.main_quit())
        menu.show_all()
        indicator.set_menu(menu)
        indicator.set_label('⚪ Baa', 'Baa')
        Gtk.main()
        return
    client.on_exit = lambda: (print('baa-core stopped', file=sys.stderr), Gtk.main_quit())
    client.start()
    if '--show' in sys.argv:
        GLib.idle_add(show_window)
    try:
        Gtk.main()
    finally:
        client.stop()


def main():
    parser = argparse.ArgumentParser(description='Baa Linux memory monitor')
    parser.add_argument('--status', action='store_true', help='print memory and largest processes')
    parser.add_argument('--show', action='store_true', help='open the window at start')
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
