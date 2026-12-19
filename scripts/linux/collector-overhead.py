#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""What does the collector cost the machine it watches? Runs fio (4 KiB random read QD1 with O_DIRECT, 4 KiB random write +
fsync, 4 KiB random read from the page cache, the same at a steady 20 000 reads/s) and a one-byte pipe ping-pong with the
collector off (no desktop wants tracing, no program loaded) and on (a desktop is connected, programs attached), interleaved
ABBA so drift cancels. Prints per workload: median IOPS and p99 latency off and on, the change, the spread of the runs, the
collector's CPU (user and system), fio's context switches, and with --bpf-stats the kernel's own run_time_ns/run_cnt per
program (a separate pass: bpf stats add cost of their own).

  collector-overhead.py --dir ~/mapio-overhead --pairs 5 --seconds 60 [--workloads randread,randwrite_fsync,randread_cached,randread_20k,pingpong]
  collector-overhead.py --dir ~/mapio-overhead --client gui --fio-cpu 1 --pp-cpus 1,8 --collector-cpus 3 --gui-cpus 6   (pinned, real desktop)
  collector-overhead.py --dir ~/mapio-overhead --bpf-stats --seconds 30

--client py (default) is a socket client that drains the stream, as before; --client gui is the installed desktop on a virtual
display (collector-gui-strip.sh). Without the pin options nothing is pinned (the first baseline was measured that way).
Files go under --dir only (never a device node). --bpf-stats flips kernel.bpf_stats_enabled with `sudo -n sysctl` and puts the
old value back.
"""
import argparse, json, os, statistics, subprocess, sys, time

from collector_common import (CLK_TCK, FIO, STATS_SLOT_LOST, Standin, bpf_stat, collector_affinity, collector_pid, cpu_times,
                              mapio_progs, run_fio, run_pingpong, timed_run, wait_for)


def measure(workload, state, args, path, pp, standin):
    return timed_run(standin, "off" if state == "off" else args.client, workload, path, pp, args.seconds, args.fio_cpu, args.pp_cpus)


def spread(xs):
    m = statistics.median(xs)
    return (max(xs) - min(xs)) / m * 100 if m else 0.0


def med(rs, key):
    xs = [r[key] for r in rs if r.get(key) is not None]
    return statistics.median(xs) if xs else None


def report(workload, runs):
    off, on = [r for s, r in runs if s == "off"], [r for s, r in runs if s == "on"]
    mo, mn = statistics.median(r["iops"] for r in off), statistics.median(r["iops"] for r in on)
    po, pn = statistics.median(r["p99_ns"] for r in off), statistics.median(r["p99_ns"] for r in on)
    row = {"workload": workload, "runs_per_state": len(off), "median_iops_off": mo, "median_iops_on": mn,
           "iops_change_pct": (mn - mo) / mo * 100, "p99_ns_off": po, "p99_ns_on": pn, "p99_change_pct": (pn - po) / po * 100,
           "iops_spread_off_pct": spread([r["iops"] for r in off]), "iops_spread_on_pct": spread([r["iops"] for r in on]),
           "collector_cpu_pct_median": med(on, "collector_cpu_pct"), "collector_user_pct_median": med(on, "collector_user_pct"),
           "collector_sys_pct_median": med(on, "collector_sys_pct"),
           "fio_ctx_median_off": med(off, "fio_ctx"), "fio_ctx_median_on": med(on, "fio_ctx"),
           "events_received_median": med(on, "events_received"),
           "dropped_events_total": sum(r.get("dropped_events", 0) for r in on), "lost_events_total": sum(r.get("lost_events", 0) for r in on),
           "kernel_lost_events_total": sum(r.get("kernel_lost_events", 0) for r in on),
           "all_iops_off": [round(r["iops"], 1) for r in off], "all_iops_on": [round(r["iops"], 1) for r in on]}
    print(json.dumps(row, indent=1))
    return row


def abba(pairs):
    """off,on then on,off, alternating: A B B A A B B A ..."""
    seq = []
    for i in range(pairs):
        seq += ["off", "on"] if i % 2 == 0 else ["on", "off"]
    return seq


def bpf_stats_pass(args, path, pp, standin):
    prev = subprocess.run(["sysctl", "-n", "kernel.bpf_stats_enabled"], capture_output=True, text=True, check=True).stdout.strip()
    subprocess.run(["sudo", "-n", "sysctl", "-w", "kernel.bpf_stats_enabled=1"], check=True, capture_output=True)
    try:
        for w in args.workloads:
            standin.ensure(args.client)
            before = {p["id"]: p for p in mapio_progs()}
            run_pingpong(pp, args.seconds, args.pp_cpus) if w == "pingpong" else run_fio(w, path, args.seconds, args.fio_cpu)
            after = {p["id"]: p for p in mapio_progs()}
            rows = []
            for i, p in after.items():
                b = before.get(i, {})
                cnt, ns = p.get("run_cnt", 0) - b.get("run_cnt", 0), p.get("run_time_ns", 0) - b.get("run_time_ns", 0)
                if cnt:
                    rows.append({"prog": p["name"], "run_cnt": cnt, "run_time_ns": ns, "avg_ns": round(ns / cnt, 1)})
            rows.sort(key=lambda r: -r["run_time_ns"])
            total = sum(r["run_time_ns"] for r in rows)
            print(json.dumps({"workload": w, "seconds_incl_ramp": args.seconds + (0 if w == "pingpong" else 5), "total_bpf_ns": total,
                              "total_run_cnt": sum(r["run_cnt"] for r in rows), "programs": rows}, indent=1))
            standin.ensure("off")
    finally:
        subprocess.run(["sudo", "-n", "sysctl", "-w", f"kernel.bpf_stats_enabled={prev}"], check=True, capture_output=True)
        print("kernel.bpf_stats_enabled restored to", prev)


def cpu_list(text):
    return [int(x) for x in text.split(",")] if text else None


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--dir", required=True)
    ap.add_argument("--pairs", type=int, default=5)
    ap.add_argument("--seconds", type=int, default=60)
    ap.add_argument("--workloads", default="randread,randwrite_fsync,randread_cached,pingpong")
    ap.add_argument("--bpf-stats", action="store_true")
    ap.add_argument("--client", choices=["py", "gui"], default="py")
    ap.add_argument("--fio-cpu", type=int, default=None)
    ap.add_argument("--pp-cpus", type=cpu_list, default=None, help="two CPUs, comma separated, for the ping-pong pair")
    ap.add_argument("--collector-cpus", type=cpu_list, default=None)
    ap.add_argument("--gui-cpus", type=cpu_list, default=None)
    ap.add_argument("--client-cpu", type=int, default=None)
    ap.add_argument("--out", default=None)
    args = ap.parse_args()
    args.workloads = args.workloads.split(",")
    os.makedirs(args.dir, exist_ok=True)
    here = os.path.dirname(os.path.abspath(__file__))
    pp = os.path.join(args.dir, "collector-pingpong")
    subprocess.run(["clang", "-O2", "-o", pp, os.path.join(here, "collector-pingpong.c")], check=True)
    standin = Standin(args.collector_cpus, args.gui_cpus, os.path.join(args.dir, "gui"), args.client_cpu)
    try:
        if args.bpf_stats:
            bpf_stats_pass(args, os.path.join(args.dir, "fio.dat"), pp, standin)
            return 0
        print("load average before:", os.getloadavg())
        results = []
        for w in args.workloads:
            path = os.path.join(args.dir, f"{w}.dat")
            if w in FIO:  # lay the file out once, outside the timed runs
                subprocess.run(["fio", "--name=prep", f"--filename={path}", "--rw=write", "--bs=1M", "--ioengine=psync", "--output=/dev/null",
                                *[a for a in FIO[w] if a.startswith("--size")]], check=True)
            runs = []
            for state in abba(args.pairs):
                r = measure(w, state, args, path, pp, standin)
                runs.append((state, r))
                print(f"{w} {state}: {r}", flush=True)
            results.append(report(w, runs))
            if w in FIO:
                os.remove(path)
        print("load average after:", os.getloadavg())
        if args.collector_cpus:
            print("collector affinity at the end:", collector_affinity())
        if args.out:
            with open(args.out, "w") as f:
                json.dump(results, f, indent=1)
    finally:
        standin.close()
    return 0


if __name__ == "__main__":
    sys.exit(main())
