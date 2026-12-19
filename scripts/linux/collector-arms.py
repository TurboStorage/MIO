#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Where does the collector's cost lie? Runs one workload under seven arms, each adding one stage to the one before, mirrored
(A B C D E P F F P E D C B A, repeated) so drift cancels, with the workload and the collector pinned to separate cores:

  off           no desktop wants tracing, no program loaded
  entry         every probe returns at its first instruction      (stats[5] = 1)   cost of having a probe attached
  no_ring       maps and the descriptor walk run, no ring record   (stats[5] = 2)
  ring_discard  full probes and ring buffer, the consumer drops    (stats[5] = 3)
  resolve_only  consumer decodes and resolves the path, publishes nothing (4)
  full_py       everything, one socket client that only drains     (0)
  full_gui      everything, the installed desktop on a virtual display, no other client   (0)

Prints per arm the median IOPS, p99, fio context switches, fio user/system CPU and the collector's user/system CPU, then each
adjacent difference. `--bpf-stats` is a separate pass: the kernel's run_time_ns and run_cnt per program for entry, no_ring and
full (kernel.bpf_stats_enabled is set to 1 for the pass and put back to its old value; the timed runs never have it on).

The BPF side of `entry` and `no_ring` exists only in an object built with -DMAPIO_MEASURE (scripts/linux/build-measure-object.sh).
`--measure-obj` swaps it in for /usr/lib/mapio/mapio_collector.bpf.o (sudo, with a backup) and puts the shipped one back at the end.

  collector-arms.py --dir ~/mapio-overhead --workload randread --seconds 30 --rounds 3 --measure-obj build-out/mapio_collector.measure.bpf.o
  collector-arms.py --dir ~/mapio-overhead --workload pingpong --bpf-stats --seconds 30 --measure-obj ...

Files go under --dir only (never a device node).
"""
import argparse, json, os, shutil, statistics, subprocess, sys, time

from collector_common import (FIO, Standin, collector_affinity, collector_pid, mapio_progs, run_fio, run_pingpong, set_mode,
                              timed_run)

OBJ = "/usr/lib/mapio/mapio_collector.bpf.o"
# letter: (name, stand-in, stats[5])
ARMS = {"A": ("off", "off", None), "B": ("entry", "py", 1), "C": ("no_ring", "py", 2), "D": ("ring_discard", "py", 3),
        "E": ("resolve_only", "py", 4), "P": ("full_py", "py", 0), "F": ("full_gui", "gui", 0)}


def sequence(letters, rounds):
    one = list(letters) + list(reversed(letters))
    return one * rounds


def swap_in(path):
    """Install the measurement object; returns the backup path."""
    if subprocess.run(["sudo", "-n", "grep", "-c", "MAPIO_MEASURE_BUILD", path], capture_output=True, text=True).stdout.strip() in ("", "0"):
        raise SystemExit(f"{path} is not a -DMAPIO_MEASURE object")
    backup = OBJ + ".shipped"
    subprocess.run(["sudo", "-n", "cp", "-p", OBJ, backup], check=True)
    subprocess.run(["sudo", "-n", "install", "-m", "0644", "-o", "root", "-g", "root", path, OBJ], check=True)
    return backup


def swap_out(backup):
    subprocess.run(["sudo", "-n", "mv", backup, OBJ], check=True)


def run_arm(letter, standin, args, path, pp):
    name, env, mode = ARMS[letter]
    standin.ensure(env)
    if mode is not None:
        set_mode(mode)
        time.sleep(0.5)  # more than one consumer poll
    r = timed_run(standin, env, args.workload, path, pp, args.seconds, args.fio_cpu, args.pp_cpus)
    r["arm"] = name
    return r


def med(rs, key):
    xs = [r[key] for r in rs if r.get(key) is not None]
    return statistics.median(xs) if xs else None


def pct(a, b):
    return None if not a or b is None else (b - a) / a * 100


def summarize(letters, runs):
    rows = []
    for l in letters:
        rs = [r for k, r in runs if k == l]
        rows.append({"arm": ARMS[l][0], "runs": len(rs), "iops": med(rs, "iops"), "p99_ns": med(rs, "p99_ns"), "fio_ctx": med(rs, "fio_ctx"),
                     "fio_usr_cpu": med(rs, "fio_usr_cpu"), "fio_sys_cpu": med(rs, "fio_sys_cpu"),
                     "collector_user_pct": med(rs, "collector_user_pct"), "collector_sys_pct": med(rs, "collector_sys_pct"),
                     "events_received": med(rs, "events_received"), "kernel_lost_events": sum(r.get("kernel_lost_events", 0) for r in rs),
                     "all_iops": [round(r["iops"], 1) for r in rs]})
    diffs = [{"from": a["arm"], "to": b["arm"], "iops_pct": pct(a["iops"], b["iops"]), "p99_pct": pct(a["p99_ns"], b["p99_ns"]),
              "ctx_pct": pct(a["fio_ctx"], b["fio_ctx"])} for a, b in zip(rows, rows[1:])]
    return rows, diffs


def bpf_stats_pass(args, standin, path, pp):
    prev = subprocess.run(["sysctl", "-n", "kernel.bpf_stats_enabled"], capture_output=True, text=True, check=True).stdout.strip()
    subprocess.run(["sudo", "-n", "sysctl", "-w", "kernel.bpf_stats_enabled=1"], check=True, capture_output=True)
    out = []
    try:
        for letter in "BCP":
            name, env, mode = ARMS[letter]
            standin.ensure(env)
            set_mode(mode)
            time.sleep(0.5)
            before = {p["id"]: p for p in mapio_progs()}
            run_pingpong(pp, args.seconds, args.pp_cpus) if args.workload == "pingpong" else run_fio(args.workload, path, args.seconds, args.fio_cpu)
            progs = []
            for i, p in {p["id"]: p for p in mapio_progs()}.items():
                b = before.get(i, {})
                cnt, ns = p.get("run_cnt", 0) - b.get("run_cnt", 0), p.get("run_time_ns", 0) - b.get("run_time_ns", 0)
                if cnt:
                    progs.append({"prog": p["name"], "run_cnt": cnt, "run_time_ns": ns, "avg_ns": round(ns / cnt, 1)})
            progs.sort(key=lambda r: -r["run_time_ns"])
            row = {"arm": name, "workload": args.workload, "total_bpf_ns": sum(p["run_time_ns"] for p in progs),
                   "total_run_cnt": sum(p["run_cnt"] for p in progs), "programs": progs}
            print(json.dumps(row, indent=1), flush=True)
            out.append(row)
        standin.ensure("off")
    finally:
        subprocess.run(["sudo", "-n", "sysctl", "-w", f"kernel.bpf_stats_enabled={prev}"], check=True, capture_output=True)
        print("kernel.bpf_stats_enabled restored to", subprocess.run(["sysctl", "-n", "kernel.bpf_stats_enabled"], capture_output=True, text=True).stdout.strip())
    return out


def cpu_list(text):
    return [int(x) for x in text.split(",")] if text else None


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--dir", required=True)
    ap.add_argument("--workload", default="randread", choices=list(FIO) + ["pingpong"])
    ap.add_argument("--arms", default="ABCDEPF")
    ap.add_argument("--rounds", type=int, default=3)
    ap.add_argument("--seconds", type=int, default=30)
    ap.add_argument("--bpf-stats", action="store_true")
    ap.add_argument("--measure-obj", default=None)
    ap.add_argument("--fio-cpu", type=int, default=1)
    ap.add_argument("--pp-cpus", type=cpu_list, default=[1, 8])
    ap.add_argument("--collector-cpus", type=cpu_list, default=[3])
    ap.add_argument("--gui-cpus", type=cpu_list, default=[6])
    ap.add_argument("--client-cpu", type=int, default=6)
    ap.add_argument("--out", default=None)
    args = ap.parse_args()
    os.makedirs(args.dir, exist_ok=True)
    here = os.path.dirname(os.path.abspath(__file__))
    pp = os.path.join(args.dir, "collector-pingpong")
    subprocess.run(["clang", "-O2", "-o", pp, os.path.join(here, "collector-pingpong.c")], check=True)
    path = os.path.join(args.dir, f"arms-{args.workload}.dat")
    if args.workload in FIO:
        subprocess.run(["fio", "--name=prep", f"--filename={path}", "--rw=write", "--bs=1M", "--ioengine=psync", "--output=/dev/null",
                        *[a for a in FIO[args.workload] if a.startswith("--size")]], check=True)
    standin = Standin(args.collector_cpus, args.gui_cpus, os.path.join(args.dir, "gui-arms"), args.client_cpu)
    backup = swap_in(args.measure_obj) if args.measure_obj else None
    try:
        print("kernel", os.uname().release, "load average before:", os.getloadavg(), "collector affinity:", collector_affinity(), flush=True)
        if args.bpf_stats:
            rows = bpf_stats_pass(args, standin, path, pp)
            result = {"bpf_stats": rows}
        else:
            runs = []
            for letter in sequence(args.arms, args.rounds):
                r = run_arm(letter, standin, args, path, pp)
                runs.append((letter, r))
                print(letter, r["arm"], {k: v for k, v in r.items() if k != "arm"}, flush=True)
            standin.ensure("off")
            rows, diffs = summarize(args.arms, runs)
            print(json.dumps({"workload": args.workload, "arms": rows, "adjacent_differences": diffs}, indent=1))
            result = {"workload": args.workload, "arms": rows, "adjacent_differences": diffs}
        print("load average after:", os.getloadavg())
        if args.out:
            with open(args.out, "w") as f:
                json.dump(result, f, indent=1)
    finally:
        standin.close()
        if backup:
            swap_out(backup)
        if os.path.exists(path):
            os.remove(path)
    return 0


if __name__ == "__main__":
    sys.exit(main())
