import importlib.util
from pathlib import Path
import tempfile
import unittest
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


if __name__ == '__main__':
    unittest.main()
