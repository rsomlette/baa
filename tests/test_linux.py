import importlib.util
import os
from pathlib import Path
import tempfile
import threading
import unittest
from unittest import mock
from unittest.mock import patch
import subprocess

spec = importlib.util.spec_from_file_location('baa', Path(__file__).resolve().parents[1] / 'linux' / 'baa.py')
baa = importlib.util.module_from_spec(spec)
spec.loader.exec_module(baa)


class LinuxTests(unittest.TestCase):
    def test_memory_available_not_free(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / 'meminfo'
            path.write_text('MemTotal: 1000 kB\nMemFree: 100 kB\nMemAvailable: 400 kB\n')
            self.assertEqual(baa.memory_info(path), (1024000, 409600))

    def test_human(self):
        self.assertEqual(baa.human(1024), '1.0 KiB')

    def test_real_processes_are_sorted(self):
        entries = baa.processes()
        self.assertEqual(entries, sorted(entries, reverse=True))
        self.assertNotIn(__import__('os').getpid(), [entry[1] for entry in entries])

    def test_level_boundaries(self):
        self.assertEqual(baa.level_for(100), 'normal')
        self.assertEqual(baa.level_for(15), 'normal')
        self.assertEqual(baa.level_for(14.9), 'low')
        self.assertEqual(baa.level_for(8), 'low')
        self.assertEqual(baa.level_for(7.9), 'critical')
        self.assertEqual(baa.level_for(0), 'critical')

    def test_dot_matches_level(self):
        self.assertEqual([baa.dot(50), baa.dot(10), baa.dot(2)], ['🟢', '🟡', '🔴'])

    def test_culprits_names_biggest_and_limits_to_three(self):
        entries = [(40 * 1024 ** 3, 'Isolated Web Co'), (2 * 1024 ** 3, 'python'),
                   (1024 ** 3, 'claude'), (512 * 1024 ** 2, 'ignored')]
        self.assertEqual(baa.culprits(entries), 'Firefox tab 40.0 GiB, python 2.0 GiB, claude 1.0 GiB')

    def test_culprits_empty(self):
        self.assertEqual(baa.culprits([]), '')

    @patch.object(baa.subprocess, 'run')
    def test_nvidia_gpu_and_processes(self, run):
        run.side_effect = [subprocess.CompletedProcess([], 0, 'GPU-1, Test GPU, 1000, 200, 50\n'),
                           subprocess.CompletedProcess([], 0, 'GPU-1, 123, python, 500\n')]
        devices, processes = baa.gpu_info()
        self.assertEqual(devices, [('GPU-1', 'Test GPU', 1000 * 1048576, 200 * 1048576, 50)])
        self.assertEqual(processes, [('GPU-1', 123, 'python', 500 * 1048576)])

    @patch.object(baa.subprocess, 'run', side_effect=FileNotFoundError())
    def test_missing_nvidia_is_optional(self, _run):
        self.assertIsNone(baa.gpu_info())

    @patch.object(baa.subprocess, 'run')
    def test_process_query_failure_keeps_device(self, run):
        run.side_effect = [subprocess.CompletedProcess([], 0, 'GPU-1, Test GPU, 1000, 200, 50\n'),
                           subprocess.CalledProcessError(1, 'nvidia-smi')]
        devices, processes = baa.gpu_info()
        self.assertEqual(len(devices), 1)
        self.assertEqual(processes, [])



class CoreClientTests(unittest.TestCase):
    """The client only starts the core, reads its lines and forwards commands."""

    def load(self):
        import sys
        sys.path.insert(0, str(Path(__file__).resolve().parents[1] / 'linux'))
        import core_client
        return core_client

    def test_lines_arrive_as_messages_and_commands_reach_the_core(self):
        core_client = self.load()
        seen = []
        done = threading.Event()

        def on_message(message):
            seen.append(message)
            if message.get('type') == 'echo':
                done.set()
        # A stand-in core: prints a state line, then echoes every command it is sent.
        script = ('echo \'{"type":"state","free_pct":42}\'; echo "not json"; '
                  'while read c; do echo "{\\"type\\":\\"echo\\",\\"c\\":\\"$c\\"}"; done')
        client = core_client.CoreClient(on_message, command=['/bin/sh', '-c', script])
        client.start()
        client.send('free agent-1')
        self.assertTrue(done.wait(5))
        client.stop()
        self.assertEqual(seen[0], {'type': 'state', 'free_pct': 42})
        self.assertEqual(seen[1], {'type': 'echo', 'c': 'free agent-1'})
        # stop() sends `quit`, which the stand-in echoes too; the junk line produced nothing.
        self.assertEqual([m['type'] for m in seen], ['state', 'echo', 'echo'])

    def test_sending_after_the_core_has_gone_is_harmless(self):
        core_client = self.load()
        client = core_client.CoreClient(lambda m: None, command=['/bin/true'])
        client.start()
        client.process.wait()
        client.send('free x')
        client.stop()

    def test_the_core_is_found_by_environment_override(self):
        core_client = self.load()
        with mock.patch.dict(os.environ, {'BAA_CORE': '/bin/sh'}):
            self.assertEqual(core_client.find_core(), '/bin/sh')


class WindowWordingTests(unittest.TestCase):
    def test_sizes_read_like_the_mac_app(self):
        import sys
        sys.path.insert(0, str(Path(__file__).resolve().parents[1] / 'linux'))
        try:
            import window
        except (ImportError, ValueError) as exc:
            self.skipTest(f'GTK is not available: {exc}')
        self.assertEqual(window.size(3.5 * 1073741824), '3.5 GB')
        self.assertEqual(window.size(300 * 1048576), '300 MB')


if __name__ == '__main__':
    unittest.main()
