#!/usr/bin/env python3
"""Tests for scripts/linux/bench/match_rows.py (the Linux side of the cdm_match rule: rows are matched by name).

Run: python3 scripts/checks/linux-bench-match.test.py   (also run by scripts/checks/linux-bench.test.mjs)
"""
import os
import sys
import unittest

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, os.path.join(HERE, "..", "linux", "bench"))

import match_rows as m  # noqa: E402


def run(rows, status="completed", flags=None, total_oio=None, qd_device=None):
    out = []
    for name, v in rows:
        r = {"name": name, "mbps": v}
        if total_oio is not None:
            r["total_oio"] = total_oio
        if qd_device is not None:
            r["qd_device"] = qd_device
        if flags is not None:
            r["flags"] = flags
        out.append(r)
    return {"status": status, "results": out}


def fio(jobs):
    out = []
    for name, read_bw, write_bw in jobs:
        job = {"jobname": name, "read": {"bw_bytes": read_bw}, "write": {"bw_bytes": write_bw}}
        out.append(job)
    return {"jobs": out}


def fio_entry(name, iodepth, iops, lat_ns, bw=None):
    """One fio worker entry read job (group_reporting is off, so each worker has its own entry)."""
    d = {"bw_bytes": bw if bw is not None else int(iops * 4096), "iops": iops, "lat_ns": {"mean": lat_ns}}
    return {"jobname": name, "job options": {"iodepth": str(iodepth)}, "read": d}


class MapioRows(unittest.TestCase):
    def test_rows_are_keyed_by_name_and_converted_to_mb_per_second(self):
        rows = m.mapio_rows(run([("SEQ 1M Q8T1 read", 2_500_000_000.0), ("RND 4K Q1T1 read", 50_000_000.0)]))
        self.assertEqual(rows, {"SEQ 1M Q8T1 read": 2500.0, "RND 4K Q1T1 read": 50.0})

    def test_a_run_that_did_not_complete_is_refused(self):
        with self.assertRaises(ValueError):
            m.mapio_rows(run([("SEQ 1M Q8T1 read", 1.0)], status="failed"))

    def test_a_duplicate_row_name_is_refused(self):
        with self.assertRaises(ValueError):
            m.mapio_rows(run([("RND 4K Q1T1 read", 1.0), ("RND 4K Q1T1 read", 2.0)]))

    def test_a_run_without_results_is_refused(self):
        with self.assertRaises(ValueError):
            m.mapio_rows({"status": "completed"})


class FioRows(unittest.TestCase):
    def test_read_and_write_bandwidth_are_summed_per_job_in_mb_per_second(self):
        rows = m.fio_rows(fio([("SEQ 1M Q8T1 read", 3_000_000_000, 0), ("SEQ 1M Q8T1 write", 0, 1_000_000_000)]))
        self.assertEqual(rows, {"SEQ 1M Q8T1 read": 3000.0, "SEQ 1M Q8T1 write": 1000.0})

    def test_a_missing_direction_counts_as_zero(self):
        doc = {"jobs": [{"jobname": "RND 4K Q1T1 read", "read": {"bw_bytes": 5_000_000}}]}
        self.assertEqual(m.fio_rows(doc), {"RND 4K Q1T1 read": 5.0})

    def test_workers_that_share_a_name_are_summed_into_one_row(self):
        # Without group_reporting fio writes one entry per worker; the row is the sum over them.
        doc = {"jobs": [fio_entry("RND 4K Q1T1 read", 8, 1000, 8e6, bw=4_000_000),
                        fio_entry("RND 4K Q1T1 read", 8, 1000, 8e6, bw=6_000_000)]}
        self.assertEqual(m.fio_rows(doc), {"RND 4K Q1T1 read": 10.0})


class QueueDepthJudgement(unittest.TestCase):
    def test_a_healthy_single_worker_row_is_judged(self):
        # 1000 IOPS at 8 ms in flight: 1000 x 0.008 = 8 requests, the requested QD.
        doc = {"jobs": [fio_entry("RND 4K Q8T1 read", 8, 1000, 8e6)]}
        row = m.fio_detail(doc)["RND 4K Q8T1 read"]
        self.assertAlmostEqual(row["achieved"], 8.0)
        self.assertEqual(row["requested"], 8)
        self.assertEqual(m.judge(row), [])

    def test_a_shallow_multi_worker_row_is_not_judged_ok(self):
        # numjobs=4 iodepth=32 asks for 128 in flight; each worker only keeps 1 (1000 IOPS at 1 ms).
        doc = {"jobs": [fio_entry("RND 4K Q32T4 read", 32, 1000, 1e6) for _ in range(4)]}
        row = m.fio_detail(doc)["RND 4K Q32T4 read"]
        self.assertAlmostEqual(row["achieved"], 4.0)
        self.assertEqual(row["requested"], 128)
        reasons = m.judge(row)
        self.assertTrue(any("short" in r for r in reasons), reasons)

    def test_one_starved_worker_is_reported_even_when_the_total_is_fine(self):
        # Total 8 + 1 = 9 of 16 requested is short anyway, so use 3 workers: two full, one starved.
        doc = {"jobs": [fio_entry("RND 4K Q8T3 read", 8, 1000, 8e6),
                        fio_entry("RND 4K Q8T3 read", 8, 1000, 8e6),
                        fio_entry("RND 4K Q8T3 read", 8, 1000, 1e6)]}
        row = m.fio_detail(doc)["RND 4K Q8T3 read"]
        self.assertEqual(row["worker_short"], 1)
        self.assertTrue(any("worker" in r for r in m.judge(row)), m.judge(row))

    def test_a_fio_row_without_its_queue_depth_is_unjudged(self):
        doc = {"jobs": [{"jobname": "x", "read": {"iops": 1000, "lat_ns": {"mean": 8e6}, "bw_bytes": 1}}]}
        row = m.fio_detail(doc)["x"]
        self.assertIsNone(row["requested"])
        self.assertTrue(m.judge(row))

    def test_a_fio_row_without_latency_is_unjudged(self):
        doc = {"jobs": [{"jobname": "x", "job options": {"iodepth": "8"}, "read": {"iops": 1000, "bw_bytes": 1}}]}
        row = m.fio_detail(doc)["x"]
        self.assertIsNone(row["achieved"])
        self.assertTrue(m.judge(row))

    def test_a_mapio_row_below_ninety_percent_is_unjudged(self):
        row = m.mapio_detail(run([("SEQ 1M Q8T1 read", 1e9)], total_oio=8, qd_device=7.0))["SEQ 1M Q8T1 read"]
        self.assertTrue(any("short" in r for r in m.judge(row)), m.judge(row))

    def test_a_mapio_row_without_a_queue_depth_judgement_is_unjudged(self):
        row = m.mapio_detail(run([("SEQ 1M Q8T1 read", 1e9)], total_oio=8))["SEQ 1M Q8T1 read"]
        self.assertTrue(m.judge(row))

    def test_a_mapio_row_flagged_as_changed_during_the_run_is_unjudged(self):
        row = m.mapio_detail(run([("SEQ 1M Q8T1 read", 1e9)], total_oio=8, qd_device=8.0,
                                 flags=["existing_file_changed_during_run"]))["SEQ 1M Q8T1 read"]
        self.assertTrue(any("existing_file_changed_during_run" in r for r in m.judge(row)))

    def test_a_clean_mapio_row_is_judged(self):
        row = m.mapio_detail(run([("SEQ 1M Q8T1 read", 1e9)], total_oio=8, qd_device=7.9, flags=[]))["SEQ 1M Q8T1 read"]
        self.assertEqual(m.judge(row), [])

    def test_a_short_mapio_row_makes_the_round_not_ok(self):
        mapio = m.mapio_detail(run([("A", 1e9)], total_oio=8, qd_device=4.0))
        fio_d = m.fio_detail({"jobs": [fio_entry("A", 8, 1000, 8e6)]})
        pairs, only_m, only_f = m.match({k: v["mb"] for k, v in mapio.items()}, {k: v["mb"] for k, v in fio_d.items()})
        unjudged = [f"unjudged MapIO row A: {r}" for r in m.judge(mapio["A"])]
        _, ok = m.report(pairs, only_m, only_f, unjudged)
        self.assertFalse(ok)


class MatchByName(unittest.TestCase):
    def test_rows_pair_by_name_not_by_position(self):
        mapio = {"SEQ 1M Q8T1 read": 2500.0, "RND 4K Q1T1 read": 50.0}
        # fio lists the rows in the opposite order: a position match would swap them.
        fio_by_name = {"RND 4K Q1T1 read": 48.0, "SEQ 1M Q8T1 read": 2400.0}
        pairs, only_mapio, only_fio = m.match(mapio, fio_by_name)
        self.assertEqual(sorted(pairs), [("RND 4K Q1T1 read", 50.0, 48.0), ("SEQ 1M Q8T1 read", 2500.0, 2400.0)])
        self.assertEqual((only_mapio, only_fio), ([], []))

    def test_unmatched_rows_are_reported_on_both_sides(self):
        pairs, only_mapio, only_fio = m.match({"A": 1.0, "B": 2.0}, {"B": 2.0, "C": 3.0})
        self.assertEqual(pairs, [("B", 2.0, 2.0)])
        self.assertEqual(only_mapio, ["A"])
        self.assertEqual(only_fio, ["C"])

    def test_a_name_that_differs_only_in_case_or_spacing_does_not_match(self):
        pairs, only_mapio, _ = m.match({"SEQ 1M Q8T1 read": 1.0}, {"seq 1m q8t1 read": 1.0})
        self.assertEqual(pairs, [])
        self.assertEqual(only_mapio, ["SEQ 1M Q8T1 read"])


class FailedAttempts(unittest.TestCase):
    """A failed MapIO attempt fails the round with exit 1 and a message, never a traceback or a silent pass."""

    def _main(self, mapio_doc, fio_doc):
        import json
        import tempfile
        with tempfile.TemporaryDirectory() as d:
            mp = os.path.join(d, "mapio.json")
            fp = os.path.join(d, "fio.json")
            with open(mp, "w", encoding="utf-8") as f:
                json.dump(mapio_doc, f)
            with open(fp, "w", encoding="utf-8") as f:
                json.dump(fio_doc, f)
            import io
            from contextlib import redirect_stdout
            buf = io.StringIO()
            with redirect_stdout(buf):
                code = m.main(["match_rows.py", mp, fp])
            return code, buf.getvalue()

    def test_a_failed_mapio_attempt_fails_the_round_with_a_message(self):
        code, text = self._main({"status": "failed", "results": []}, {"jobs": []})
        self.assertEqual(code, 1)
        self.assertIn("FAILED", text)

    def test_a_clean_round_exits_zero(self):
        mapio = run([("A", 1e9)], total_oio=8, qd_device=8.0, flags=[])
        fio_doc = {"jobs": [fio_entry("A", 8, 1000, 8e6)]}
        code, _ = self._main(mapio, fio_doc)
        self.assertEqual(code, 0)


class Report(unittest.TestCase):
    def test_the_report_names_the_ratio_and_flags_unmatched_rows(self):
        text, ok = m.report([("RND 4K Q1T1 read", 50.0, 40.0)], ["A"], [])
        self.assertIn("RND 4K Q1T1 read", text)
        self.assertIn("1.25", text)
        self.assertIn("unmatched MapIO row: A", text)
        self.assertFalse(ok)

    def test_a_complete_match_is_ok(self):
        _, ok = m.report([("A", 1.0, 1.0)], [], [])
        self.assertTrue(ok)

    def test_an_unjudged_row_is_listed_and_not_ok(self):
        text, ok = m.report([("A", 1.0, 1.0)], [], [], ["unjudged fio row A: short"])
        self.assertIn("unjudged fio row A: short", text)
        self.assertFalse(ok)


if __name__ == "__main__":
    unittest.main()
