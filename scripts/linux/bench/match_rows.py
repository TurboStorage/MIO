#!/usr/bin/env python3
"""Pair MapIO and fio rows by test name, the Linux side of the cdm_match rule (rows are matched by name, never by position).

Usage: match_rows.py MAPIO_RESULT.json FIO_RESULT.json
Prints one line per matched row (MB/s, decimal), a ratio MapIO / fio, and an "unjudged" line for every row whose
queue depth was not reached or not judged. Exit 0 only when every row on both sides matched and every matched row is
judged.

The fio job must be named exactly as the MapIO test (fio --name="<test name>"). Units: MapIO `mbps` is bytes per second;
fio `bw_bytes` is bytes per second. Both are reported as decimal MB/s.

Queue depth (Little's law): the achieved depth is in-flight requests = IOPS x mean latency, summed over the
directions and workers of a row. The requested depth is QD x workers. A row below 0.9 x requested is unjudged, the
same tolerance the engine uses for its host_limited flag (result.rs FLAG_HOST_LIMITED). fio runs without
--group_reporting, so each worker is its own entry in the JSON; a worker below its own QD is reported too.
"""
import json
import sys

# Same tolerance as the engine's host_limited flag: fewer than 90% of the requested requests in flight.
SHORT_FRACTION = 0.9

# MapIO validity flags that make a row unjudged, even at full queue depth: the result cannot be read as the drive's.
BLOCKING_MAPIO_FLAGS = (
    "host_limited",
    "worker_host_limited",
    "qd_not_evaluated",
    "existing_file_changed_during_run",
    "file_preconditioned",
    "too_few_ios",
    "engine_fallback",
    "buffers_leaked",
)


def mapio_detail(run):
    """MapIO BenchRun JSON -> {test name: row}. A row has mb (MB/s), requested (total_oio), achieved (qd_device),
    flags. Refuses a run that did not complete, a missing results list, or a repeated name."""
    if run.get("status") != "completed":
        raise ValueError(f"MapIO run status is {run.get('status')!r}, not 'completed'")
    results = run.get("results")
    if not isinstance(results, list):
        raise ValueError("MapIO run has no results list")
    rows = {}
    for r in results:
        name = r["name"]
        if name in rows:
            raise ValueError(f"duplicate MapIO row name {name!r}")
        requested = r.get("total_oio") or None
        achieved = r.get("qd_device")
        rows[name] = {
            "mb": float(r["mbps"]) / 1e6,
            "requested": int(requested) if requested is not None else None,
            "achieved": float(achieved) if achieved is not None else None,
            "flags": list(r.get("flags") or []),
            "worker_short": 0,
        }
    return rows


def mapio_rows(run):
    """MapIO BenchRun JSON -> {test name: MB/s}."""
    return {name: row["mb"] for name, row in mapio_detail(run).items()}


def _entry_in_flight(job):
    """Little's law for one fio worker entry: sum of IOPS x mean latency (seconds) over read and write.
    None when a direction does any I/O but has no latency, so the row cannot be judged."""
    total = 0.0
    for direction in ("read", "write"):
        d = job.get(direction) or {}
        iops = float(d.get("iops") or 0.0)
        if iops <= 0:
            continue
        mean_ns = (d.get("lat_ns") or {}).get("mean")
        if mean_ns is None:
            return None
        total += iops * float(mean_ns) / 1e9
    return total


def _entry_qd(job):
    """The queue depth a worker was asked for (job options iodepth), or None."""
    try:
        return int((job.get("job options") or {})["iodepth"])
    except (KeyError, TypeError, ValueError):
        return None


def fio_detail(doc):
    """fio --output-format=json (without group_reporting) -> {job name: row}. Workers that share a name form one row:
    mb is their summed bandwidth, requested is the sum of their queue depths, achieved the sum of their in-flight
    counts, worker_short the number of workers below their own depth. A missing direction counts as zero."""
    jobs = doc.get("jobs")
    if not isinstance(jobs, list):
        raise ValueError("fio output has no jobs list")
    groups = {}
    for j in jobs:
        groups.setdefault(j["jobname"], []).append(j)
    rows = {}
    for name, entries in groups.items():
        mb = sum(
            float((j.get(direction) or {}).get("bw_bytes", 0))
            for j in entries
            for direction in ("read", "write")
        ) / 1e6
        qds = [_entry_qd(j) for j in entries]
        in_flight = [_entry_in_flight(j) for j in entries]
        requested = None if any(q is None for q in qds) else sum(qds)
        achieved = None if any(a is None for a in in_flight) else sum(in_flight)
        worker_short = sum(
            1
            for q, a in zip(qds, in_flight)
            if q is None or a is None or a < SHORT_FRACTION * q
        )
        rows[name] = {
            "mb": mb,
            "requested": requested,
            "achieved": achieved,
            "flags": [],
            "worker_short": worker_short,
        }
    return rows


def fio_rows(doc):
    """fio --output-format=json -> {job name: MB/s}, reads plus writes, summed over the workers of the name."""
    return {name: row["mb"] for name, row in fio_detail(doc).items()}


def judge(row):
    """Reasons a row cannot be read as a judged queue depth. An empty list means the row is judged."""
    reasons = []
    requested = row.get("requested")
    achieved = row.get("achieved")
    if requested is None:
        reasons.append("requested queue depth unknown")
    if achieved is None:
        reasons.append("achieved queue depth not judged")
    elif requested is not None and achieved < SHORT_FRACTION * requested:
        reasons.append(f"short: {achieved:.1f} of {requested} requested in flight")
    if row.get("worker_short"):
        reasons.append(f"worker below its own queue depth ({row['worker_short']})")
    for flag in row.get("flags") or []:
        if flag in BLOCKING_MAPIO_FLAGS:
            reasons.append(f"flag {flag}")
    return reasons


def match(mapio, fio):
    """Pair rows by exact name. Returns (pairs, only_mapio, only_fio); pairs are (name, mapio MB/s, fio MB/s)."""
    pairs = [(n, mapio[n], fio[n]) for n in mapio if n in fio]
    only_mapio = [n for n in mapio if n not in fio]
    only_fio = [n for n in fio if n not in mapio]
    return pairs, only_mapio, only_fio


def report(pairs, only_mapio, only_fio, unjudged=()):
    """Text table, unmatched and unjudged lines, and an ok flag (True only when nothing is unmatched or unjudged and
    there is at least one pair)."""
    lines = [f"{'row':<28} {'MapIO MB/s':>12} {'fio MB/s':>12} {'MapIO/fio':>10}"]
    for name, mb, fb in sorted(pairs):
        ratio = f"{mb / fb:.2f}" if fb > 0 else "-"
        lines.append(f"{name:<28} {mb:>12.1f} {fb:>12.1f} {ratio:>10}")
    for name in sorted(only_mapio):
        lines.append(f"unmatched MapIO row: {name}")
    for name in sorted(only_fio):
        lines.append(f"unmatched fio row: {name}")
    for line in unjudged:
        lines.append(line)
    ok = bool(pairs) and not only_mapio and not only_fio and not unjudged
    return "\n".join(lines), ok


def main(argv):
    if len(argv) != 3:
        print("usage: match_rows.py MAPIO_RESULT.json FIO_RESULT.json", file=sys.stderr)
        return 2
    try:
        with open(argv[1], encoding="utf-8") as f:
            mapio = mapio_detail(json.load(f))
        with open(argv[2], encoding="utf-8") as f:
            fio = fio_detail(json.load(f))
    except (ValueError, KeyError, OSError) as e:
        print(f"FAILED: this attempt cannot be judged: {e}")
        return 1
    pairs, only_mapio, only_fio = match(
        {k: v["mb"] for k, v in mapio.items()}, {k: v["mb"] for k, v in fio.items()}
    )
    unjudged = []
    for name in sorted(n for n in mapio if n in fio):
        for side, rows in (("MapIO", mapio), ("fio", fio)):
            reasons = judge(rows[name])
            if reasons:
                unjudged.append(f"unjudged {side} row {name}: " + "; ".join(reasons))
    text, ok = report(pairs, only_mapio, only_fio, unjudged)
    print(text)
    return 0 if ok else 1


if __name__ == "__main__":
    sys.exit(main(sys.argv))
