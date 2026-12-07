"""Talks to `baa-core watch`: the shared brain that does the readings, the leftover rules,
the cleanup rules and the notification policy. This file only starts it, reads its JSON lines
and forwards commands, so it has no rules of its own."""
import json
import os
from pathlib import Path
import shutil
import subprocess
import threading

ROOT = Path(__file__).resolve().parent.parent


def find_core():
    """The baa-core binary: $BAA_CORE, a build in this checkout, or one on PATH."""
    candidates = [os.environ.get('BAA_CORE'),
                  ROOT / 'core' / 'target' / 'release' / 'baa-core',
                  ROOT / 'core' / 'target' / 'debug' / 'baa-core',
                  shutil.which('baa-core')]
    for candidate in candidates:
        if candidate and os.access(str(candidate), os.X_OK):
            return str(candidate)
    return None


class CoreClient:
    """Runs the core and calls `on_message(dict)` for each line it prints.

    `post` decides which thread the callback runs on; the GTK app passes GLib.idle_add so the
    UI is only ever touched from its own thread. Tests pass a plain function.
    """

    def __init__(self, on_message, post=lambda fn, *a: fn(*a), command=None, interval=10):
        self.on_message = on_message
        self.post = post
        self.command = command or [find_core() or 'baa-core', 'watch', '--interval', str(interval)]
        self.process = None
        self.on_exit = None

    def start(self):
        self.process = subprocess.Popen(self.command, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                        stderr=subprocess.DEVNULL, text=True, bufsize=1)
        threading.Thread(target=self._read, daemon=True).start()

    def _read(self):
        for line in self.process.stdout:
            try:
                message = json.loads(line)
            except ValueError:
                continue
            self.post(self.on_message, message)
        if self.on_exit:
            self.post(self.on_exit)

    def send(self, command):
        """One command per line, e.g. 'free agent-12' or 'set warn 20'."""
        if self.process and self.process.poll() is None:
            try:
                self.process.stdin.write(command + '\n')
                self.process.stdin.flush()
            except OSError:
                pass

    def stop(self):
        if self.process and self.process.poll() is None:
            self.send('quit')
            try:
                self.process.wait(timeout=2)
            except subprocess.TimeoutExpired:
                self.process.kill()
