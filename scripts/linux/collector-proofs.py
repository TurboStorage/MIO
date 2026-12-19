#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Checks of the installed collector's loss accounting and pause behaviour. Each prints observed numbers and exits 1 when its
claim does not hold. Uses `sudo -n bpftool` (read only) and, for `overflow`, `sudo -n kill -STOP/-CONT` on the collector.
Load comes from fio on a file under /dev/shm only; nothing here opens a device node.

  collector-proofs.py sessions [--count 20]   N consecutive tracing sessions, each under a steady load (--rate-iops per fio
                                              job, two jobs): lost must stay 0
  collector-proofs.py burst [--jobs 2]        the same, flat out for 5 s: how much does the ring lose (a measurement, no pass/fail)
  collector-proofs.py pause                   after a pause ack no MapIO program is loaded, and `sent` stays flat for 10 s
  collector-proofs.py overflow                stop the collector, overflow the kernel ring, resume: the desktop's lost_events
                                              delta must equal the kernel counter
  collector-proofs.py lifetime                how long must a file stay open after its read to be named? Reads a file and closes
                                              it after 0..100 ms, counts the events that came back with the path (a measurement)
"""
import argparse, shutil, subprocess, sys, tempfile, time

from collector_common import STATS_SLOT_LOST, Client, bpf_stat, collector_pid, mapio_progs, wait_for


def fio_load(seconds, directory, jobs=2, rw="randread", rate_iops=0, extra=()):
    """Start fio on a file in `directory` (tmpfs): a steady stream of 4 KiB reads or writes. Returns the Popen."""
    cmd = ["fio", "--name=load", f"--directory={directory}", "--size=64M", f"--rw={rw}", "--bs=4k", "--ioengine=psync",
           f"--numjobs={jobs}", "--time_based", f"--runtime={seconds}", "--group_reporting", "--output=/dev/null",
           *([f"--rate_iops={rate_iops}"] if rate_iops else []), *extra]
    return subprocess.Popen(cmd, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)


def tmpdir():
    return tempfile.mkdtemp(prefix="mapio-proof-", dir="/dev/shm")


def attached(c):
    c.wait_status(lambda s: s["state"] == "attached")


def sessions(args):
    d, ok = tmpdir(), True
    try:
        for i in range(1, args.count + 1):
            c = Client()
            attached(c)
            first = c.first_status()
            load = fio_load(3, d, rate_iops=args.rate_iops)
            time.sleep(3.5)
            load.wait()
            time.sleep(1.2)  # one housekeeping broadcast after the load
            kernel = bpf_stat(STATS_SLOT_LOST)
            last = c.last_status()
            lost = last["lost_events"] - first["lost_events"]
            dropped = last["dropped_events"] - first["dropped_events"]
            row_ok = lost == 0 and kernel == 0 and dropped == 0 and not c.error
            ok &= row_ok
            print(f"session {i:2d}: events_received={c.events:>8} sent={last['sent']:>9} lost_events_delta={lost} kernel_lost={kernel} dropped_events_delta={dropped} {'ok' if row_ok else 'FAIL'}")
            c.close()
            wait_for(lambda: not mapio_progs(), 15, "programs detached after the desktop left")
    finally:
        shutil.rmtree(d, ignore_errors=True)
    print("all sessions lost 0" if ok else "LOSS OR ERROR SEEN")
    return 0 if ok else 1


def burst(args):
    d = tmpdir()
    try:
        c = Client()
        attached(c)
        first = c.first_status()
        load = fio_load(5, d, jobs=args.jobs)
        time.sleep(5.5)
        load.wait()
        time.sleep(1.2)
        kernel = bpf_stat(STATS_SLOT_LOST)
        last = c.last_status()
        print(f"burst, {args.jobs} fio jobs flat out for 5 s: events_received={c.events} sent={last['sent'] - first['sent']} kernel_lost={kernel} "
              f"lost_events_delta={last['lost_events'] - first['lost_events']} dropped_events_delta={last['dropped_events'] - first['dropped_events']}")
        c.close()
    finally:
        shutil.rmtree(d, ignore_errors=True)
    return 0


def pause(args):
    d = tmpdir()
    try:
        c = Client()
        attached(c)
        before = len(mapio_progs())
        print(f"before the pause: {before} MapIO programs loaded")
        ack1 = c.pause(1001)
        # the ack is sent after the tracer is gone: the programs must already be detached
        progs = mapio_progs()
        print(f"after the pause ack: {len(progs)} MapIO programs loaded; ack state={ack1['state']} nonce={ack1['nonce']} sent={ack1['sent']}")
        events1 = c.events
        load = fio_load(10, d, jobs=4)
        time.sleep(10.5)
        load.wait()
        progs_after = mapio_progs()
        ack2 = c.pause(1002)  # idle and nobody else wants tracing: answered at once, with the current counters
        print(f"after 10 s of load: {len(progs_after)} MapIO programs loaded; sent {ack1['sent']} -> {ack2['sent']}; events the desktop received {events1} -> {c.events}")
        ok = before > 0 and not progs and not progs_after and ack2["sent"] == ack1["sent"] and c.events == events1
        c.close()
    finally:
        shutil.rmtree(d, ignore_errors=True)
    print("pause holds" if ok else "PAUSE CLAIM DOES NOT HOLD")
    return 0 if ok else 1


def overflow(args):
    pid = collector_pid()
    if pid is None:
        print("collector is not running", file=sys.stderr)
        return 2
    d, ok = tmpdir(), False
    c = Client()
    attached(c)
    first = c.first_status()
    base_kernel = bpf_stat(STATS_SLOT_LOST) or 0
    stopped = False
    try:
        subprocess.run(["sudo", "-n", "kill", "-STOP", str(pid)], check=True)
        stopped = True
        load = fio_load(4, d, jobs=4)  # fills the 4 MiB ring while nothing reads it
        load.wait()
        kernel_stopped = bpf_stat(STATS_SLOT_LOST)
        print(f"collector stopped for 4 s under load: kernel ring-full counter {base_kernel} -> {kernel_stopped}")
    finally:
        if stopped:
            subprocess.run(["sudo", "-n", "kill", "-CONT", str(pid)], check=True)
    time.sleep(3.0)  # the collector reads the counter at its next poll and the next status frame carries it
    kernel_end = bpf_stat(STATS_SLOT_LOST)
    last = c.last_status()
    reported = last["lost_events"] - first["lost_events"]
    delta_kernel = kernel_end - base_kernel
    print(f"desktop status: lost_events delta {reported}; kernel counter delta {delta_kernel}; dropped_events delta {last['dropped_events'] - first['dropped_events']}")
    ok = delta_kernel > 0 and reported == delta_kernel
    c.close()
    shutil.rmtree(d, ignore_errors=True)
    print("overflow is reported exactly" if ok else "OVERFLOW COUNT DOES NOT MATCH")
    return 0 if ok else 1


def lifetime(args):
    """The collector names a file by reading /proc/PID/fd/N after the kernel event, so a descriptor that is closed first is
    counted as filtered. This measures that window: N reads of one file, each followed by `hold` ms before the close."""
    import os
    d = tmpdir()
    path = os.path.join(d, "life.bin")
    try:
        with open(path, "wb") as f:
            f.write(b"L" * 65536)
        c = Client(parse_events=True)
        attached(c)
        time.sleep(0.5)
        n, rows = args.count, []
        for hold_ms in (0, 1, 3, 10, 30, 100):
            before = len([m for m in c.frames if m.get("pid") == os.getpid() and m.get("path") == path])
            for _ in range(n):
                fd = os.open(path, os.O_RDONLY)
                os.pread(fd, 4096, 0)
                if hold_ms:
                    time.sleep(hold_ms / 1000)
                os.close(fd)
            time.sleep(1.0)
            got = len([m for m in c.frames if m.get("pid") == os.getpid() and m.get("path") == path]) - before
            rows.append((hold_ms, got))
            print(f"descriptor closed {hold_ms:>3} ms after the read: {got:>4} of {n} reads named ({got / n * 100:.0f}%)")
        c.close()
    finally:
        shutil.rmtree(d, ignore_errors=True)
    return 0


def main():
    ap = argparse.ArgumentParser()
    sub = ap.add_subparsers(dest="cmd", required=True)
    s = sub.add_parser("sessions")
    s.add_argument("--count", type=int, default=20)
    s.add_argument("--rate-iops", type=int, default=30000)
    b = sub.add_parser("burst")
    b.add_argument("--jobs", type=int, default=2)
    sub.add_parser("pause")
    sub.add_parser("overflow")
    l = sub.add_parser("lifetime")
    l.add_argument("--count", type=int, default=200)
    args = ap.parse_args()
    return {"sessions": sessions, "burst": burst, "pause": pause, "overflow": overflow, "lifetime": lifetime}[args.cmd](args)


if __name__ == "__main__":
    sys.exit(main())
