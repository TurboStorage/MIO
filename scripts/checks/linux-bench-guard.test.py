#!/usr/bin/env python3
"""Tests for scripts/linux/bench/disk_guard.py: the 2026-11-30 root-drive guard compares the PHYSICAL disk under the root
filesystem and under the test folder, not the mount source strings. Two partitions of one NVMe are the same disk.

Pure tests over canned text: nothing here reads a disk.

Run: python3 -B scripts/checks/linux-bench-guard.test.py   (also run by scripts/checks/linux-bench.test.mjs)
"""
import io
import os
import sys
import unittest
from contextlib import redirect_stdout

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, os.path.join(HERE, "..", "linux", "bench"))

import disk_guard as g  # noqa: E402

# `lsblk -nrpo NAME,PKNAME` on a example layout: root is btrfs on nvme0n1p2, the test folder's partition is nvme0n1p3.
LSBLK = """\
/dev/nvme0n1
/dev/nvme0n1p1 /dev/nvme0n1
/dev/nvme0n1p2 /dev/nvme0n1
/dev/nvme0n1p3 /dev/nvme0n1
/dev/mapper/vg-data /dev/nvme0n1p3
/dev/sda
/dev/sda1 /dev/sda
"""


class StripSubvolume(unittest.TestCase):
    def test_a_btrfs_subvolume_suffix_is_removed(self):
        self.assertEqual(g.strip_subvolume("/dev/nvme0n1p2[/@home]"), "/dev/nvme0n1p2")

    def test_a_plain_source_is_unchanged(self):
        self.assertEqual(g.strip_subvolume("/dev/sda1"), "/dev/sda1")


class ParseLsblk(unittest.TestCase):
    def test_the_parent_table_maps_each_device_to_its_parent_or_none(self):
        parents = g.parse_lsblk(LSBLK)
        self.assertEqual(parents["/dev/nvme0n1p2"], "/dev/nvme0n1")
        self.assertIsNone(parents["/dev/nvme0n1"])
        self.assertEqual(parents["/dev/mapper/vg-data"], "/dev/nvme0n1p3")


class TopDisk(unittest.TestCase):
    def setUp(self):
        self.parents = g.parse_lsblk(LSBLK)

    def test_a_partition_resolves_to_its_disk(self):
        self.assertEqual(g.top_disk("/dev/nvme0n1p2", self.parents), "/dev/nvme0n1")

    def test_a_mapper_device_resolves_through_its_partition_to_the_disk(self):
        self.assertEqual(g.top_disk("/dev/mapper/vg-data", self.parents), "/dev/nvme0n1")

    def test_an_unknown_device_is_refused_not_guessed(self):
        with self.assertRaises(ValueError):
            g.top_disk("/dev/md9", self.parents)


class SameDisk(unittest.TestCase):
    def setUp(self):
        self.parents = g.parse_lsblk(LSBLK)

    def test_another_partition_of_the_root_disk_is_refused(self):
        # The case the source-string guard missed: the test folder is on nvme0n1p3, root on nvme0n1p2.
        self.assertTrue(g.same_disk("/dev/nvme0n1p2[/@]", "/dev/nvme0n1p3", self.parents))

    def test_a_subvolume_of_the_same_partition_is_refused(self):
        self.assertTrue(g.same_disk("/dev/nvme0n1p2[/@]", "/dev/nvme0n1p2[/@home]", self.parents))

    def test_a_different_disk_is_allowed(self):
        self.assertFalse(g.same_disk("/dev/nvme0n1p2[/@]", "/dev/sda1", self.parents))

    def test_an_unresolved_target_is_refused(self):
        self.assertTrue(g.same_disk("/dev/nvme0n1p2[/@]", "tmpfs", self.parents))


class Command(unittest.TestCase):
    """CLI: disk_guard.py ROOT_SOURCE TARGET_SOURCE, lsblk text on stdin. Exit 0 only when the disks differ."""

    def _run(self, root, target, text):
        import tempfile
        stdin_path = None
        with tempfile.NamedTemporaryFile("w", delete=False, encoding="utf-8") as f:
            f.write(text)
            stdin_path = f.name
        buf = io.StringIO()
        try:
            with open(stdin_path, encoding="utf-8") as src, redirect_stdout(buf):
                code = g.main(["disk_guard.py", root, target], stdin=src)
        finally:
            os.unlink(stdin_path)
        return code, buf.getvalue()

    def test_different_disks_exit_zero(self):
        code, _ = self._run("/dev/nvme0n1p2[/@]", "/dev/sda1", LSBLK)
        self.assertEqual(code, 0)

    def test_the_same_disk_exits_three_with_the_reason(self):
        code, text = self._run("/dev/nvme0n1p2[/@]", "/dev/nvme0n1p3", LSBLK)
        self.assertEqual(code, 3)
        self.assertIn("/dev/nvme0n1", text)


if __name__ == "__main__":
    unittest.main()
