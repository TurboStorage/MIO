#!/usr/bin/env python3
"""Tests for scripts/linux/bench/settings_line.py: the one-line settings record each fio and MapIO run writes to
settings.txt before it starts. The fields and their order are the contract; a missing field is an error, not a blank.

Run: python3 -B scripts/checks/linux-bench-settings.test.py   (also run by scripts/checks/linux-bench.test.mjs)
"""
import json
import os
import shlex
import sys
import unittest

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, os.path.join(HERE, "..", "linux", "bench"))

import settings_line as s  # noqa: E402


def fio_fields(**over):
    base = {
        "name": "SEQ 1M Q8T1 read",
        "fio_version": "fio-3.36",
        "ioengine": "io_uring",
        "direct": "1",
        "time_based": "1",
        "runtime": "6",
        "cpus": "1,3,6,8",
        "bs": "1M",
        "iodepth": "8",
        "batch_submit": "8",
        "batch_complete_max": "8",
        "numjobs": "1",
        "rw": "read",
        "size": "4096M",
        "extra": "",
    }
    base.update(over)
    return base


class FioLine(unittest.TestCase):
    def test_one_line_with_every_setting_in_the_fixed_order(self):
        line = s.fio_line(fio_fields())
        self.assertNotIn("\n", line)
        tokens = shlex.split(line)
        self.assertEqual(tokens[0], "fio")
        keys = [t.split("=", 1)[0] for t in tokens[1:]]
        self.assertEqual(keys, list(s.FIO_KEYS))

    def test_the_name_with_spaces_survives_as_one_value(self):
        tokens = shlex.split(s.fio_line(fio_fields()))
        self.assertIn("name=SEQ 1M Q8T1 read", tokens)

    def test_the_engine_direct_time_based_and_cpus_are_printed(self):
        tokens = shlex.split(s.fio_line(fio_fields()))
        for expected in ("ioengine=io_uring", "direct=1", "time_based=1", "cpus=1,3,6,8", "fio_version=fio-3.36"):
            self.assertIn(expected, tokens)

    def test_the_extra_fio_arguments_are_printed(self):
        # The write comparison passes --sync=dsync or --fdatasync=1; those change the result, so they are printed.
        tokens = shlex.split(s.fio_line(fio_fields(extra="--sync=dsync")))
        self.assertIn("extra=--sync=dsync", tokens)

    def test_a_missing_setting_is_an_error(self):
        fields = fio_fields()
        del fields["ioengine"]
        with self.assertRaises(ValueError):
            s.fio_line(fields)

    def test_a_field_that_is_not_in_the_contract_is_an_error(self):
        with self.assertRaises(ValueError):
            s.fio_line(fio_fields(group_reporting="1"))


class MapioLine(unittest.TestCase):
    def test_the_whole_config_is_printed_not_only_its_path(self):
        config = {"drive": "/dev/shm/x", "size_mb": 4096, "tests": [{"name": "SEQ 1M Q8T1 read", "qd": 8}]}
        line = s.mapio_line("SEQ 1M Q8T1 read", "1,3,6,8", "/bin/mapio-bench", json.dumps(config), "/tmp/out.json", "/data/f")
        self.assertNotIn("\n", line)
        tokens = shlex.split(line)
        self.assertEqual(tokens[0], "mapio")
        config_token = next(t for t in tokens if t.startswith("config="))
        self.assertEqual(json.loads(config_token[len("config="):]), config)

    def test_the_settings_are_in_the_fixed_order(self):
        tokens = shlex.split(s.mapio_line("n", "1", "/b", "{}", "/o", "/f"))
        keys = [t.split("=", 1)[0] for t in tokens[1:]]
        self.assertEqual(keys, list(s.MAPIO_KEYS))

    def test_a_config_that_spans_lines_is_refused(self):
        with self.assertRaises(ValueError):
            s.mapio_line("n", "1", "/b", "{\n}", "/o", "/f")


class Command(unittest.TestCase):
    def test_key_value_arguments_build_the_same_line(self):
        args = [f"{k}={v}" for k, v in fio_fields().items()]
        self.assertEqual(s.main(["settings_line.py", "fio"] + args), s.fio_line(fio_fields()))


if __name__ == "__main__":
    unittest.main()
