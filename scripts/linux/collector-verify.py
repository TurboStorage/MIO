#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Run scripts/linux/collector-workload (built from collector-workload.c) while a socket client reads the collector,
then print a per-category table: expected count, received count, and how many of those had the right pid, byte count
and path. Needs no root: the client only needs the mapio group. The workload touches /dev/shm and $HOME only.

  collector-verify.py --workload ./collector-workload [--socket /run/mapio/collector.sock] [--out result.json]

Exit status 0 when every phase that expects events got its full count with the right pid, bytes and path, and the
collector reported no lost events; 1 otherwise (the table says which phase).
"""
import argparse, json, socket, struct, subprocess, sys, threading, time

from collector_common import STATS_SLOT_SKIPPED, bpf_stat


def bpf_skips():
    """The kernel-side skip counter (needs `sudo -n bpftool`); None when it cannot be read."""
    try:
        return bpf_stat(STATS_SLOT_SKIPPED)
    except Exception as e:  # noqa: BLE001 - the caller reports None as a failed check
        print("bpftool:", repr(e), file=sys.stderr)
        return None


PATH_PATTERN = {  # phases whose events carry a path the workload makes up per file
    "create": "/new-", "rename": "/renamed-", "renameat2": "/renamed2-", "renameat": "/renamed3-", "unlink": "/renamed3-", "unlinkat": "/renamed3-",
    "cache_rename": "/cache-b.bin", "cache_dir_rename": "/cache-dir-b",
}


def read_exact(sock, n):
    buf = b""
    while len(buf) < n:
        chunk = sock.recv(n - len(buf))
        if not chunk:
            raise EOFError
        buf += chunk
    return buf


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--workload", required=True)
    ap.add_argument("--socket", default="/run/mapio/collector.sock")
    ap.add_argument("--out", default=None)
    ap.add_argument("--bpf-stats", action="store_true", help="also check the kernel skip counter (needs sudo -n bpftool)")
    args = ap.parse_args()

    s = socket.socket(socket.AF_UNIX)
    s.connect(args.socket)
    s.sendall(b"R")  # a connection wants nothing until it asks for tracing
    s.settimeout(30)
    magic = read_exact(s, 4)
    if magic != b"MIO4":
        print("collector did not attach:", magic, file=sys.stderr)
        try:
            n = struct.unpack(">I", read_exact(s, 4))[0]
            print(read_exact(s, n).decode(errors="replace"), file=sys.stderr)
        except Exception:
            pass
        return 2
    frames, statuses, lock = [], [], threading.Lock()
    stop = threading.Event()

    reader_error = []

    def reader():
        # Frames are parsed from one growing buffer, so a receive timeout never drops half a frame.
        s.settimeout(1.0)
        buf = bytearray()
        try:
            while not stop.is_set():
                try:
                    chunk = s.recv(65536)
                except socket.timeout:
                    continue
                if not chunk:
                    reader_error.append("collector closed the connection")
                    return
                buf += chunk
                while True:
                    if buf[:4] == b"MIO4":  # handshake again after a pause and resume
                        del buf[:4]
                        continue
                    if len(buf) < 4:
                        break
                    n = struct.unpack(">I", bytes(buf[:4]))[0]
                    if n == 0 or n > 16384:
                        raise ValueError(f"bad frame length {n}")
                    if len(buf) < 4 + n:
                        break
                    msg = json.loads(bytes(buf[4:4 + n]))
                    del buf[:4 + n]
                    with lock:
                        (statuses if msg.get("kind") == "status" else frames).append((time.time() * 1000, msg))
        except Exception as e:  # noqa: BLE001 - reported at the end, never silent
            reader_error.append(repr(e))

    t = threading.Thread(target=reader, daemon=True)
    t.start()  # read at once: the collector drops a client that does not keep up
    time.sleep(1.0)  # let the probes settle

    phases, wl_pid = [], None
    proc = subprocess.Popen([args.workload], stdout=subprocess.PIPE, text=True)
    skips = {}
    for line in proc.stdout:
        rec = json.loads(line)
        rec["t_start"] = time.time() * 1000
        if args.bpf_stats and phases and phases[-1]["phase"] == "nonreg":
            skips["after"] = bpf_skips()
        if args.bpf_stats and rec["phase"] == "nonreg":
            skips["before"] = bpf_skips()
        if rec["phase"] == "done":
            rec["t_end"] = rec["t_start"]
            wl_pid = rec["pid"]
            phases.append(rec)
            break
        phases.append(rec)
    proc.wait()
    time.sleep(3.0)  # drain
    stop.set()
    t.join(3)
    if wl_pid is None:
        print("workload did not finish", file=sys.stderr)
        return 2

    rows, ok_all = [], True
    for i, ph in enumerate(phases[:-1]):
        # Workload and collector stamp with the same CLOCK_REALTIME; the collector's stamp is taken at decode, after the call.
        t0, t1 = ph["t_ms"], phases[i + 1]["t_ms"]
        in_window = [m for ts, m in frames if t0 <= m["time_ms"] < t1 and m["pid"] == wl_pid]
        want_cat, want_n = ph["category"], ph["count"]
        pat = PATH_PATTERN.get(ph["phase"])
        want_path = ph["path"]
        right_cat = [m for m in in_window if m["category"] == want_cat]
        if pat:
            path_ok = lambda m: bool(m.get("path")) and m["path"].startswith(want_path) and pat in m["path"]
        elif want_path:
            path_ok = lambda m: m.get("path") == want_path
        else:
            path_ok = lambda m: m.get("path") is None  # io_uring completions and page-cache inserts carry no fd
        n_bytes = sum(1 for m in right_cat if m.get("bytes") == ph["bytes_each"])
        n_path = sum(1 for m in right_cat if path_ok(m))
        other = {}
        for m in in_window:
            if m not in right_cat:
                key = m["category"] + (":" + m["path"].rsplit("/", 1)[-1] if m.get("path") else "")
                other[key] = other.get(key, 0) + 1
        total_bytes = sum(m.get("bytes") or 0 for m in right_cat)
        mismatches = [{"path": m.get("path"), "bytes": m.get("bytes"), "ms_after_phase_start": m["time_ms"] - ph["t_ms"]}
                      for m in right_cat
                      if not path_ok(m) or (ph["phase"] != "mmap_read" and m.get("bytes") != ph["bytes_each"])][:5]
        row = {"phase": ph["phase"], "total_bytes": total_bytes, "syscall": ph["syscall"], "category": want_cat, "expected": want_n,
               "received": len(right_cat), "pid_ok": len(right_cat), "bytes_ok": n_bytes, "path_ok": n_path,
               "bytes_each": ph["bytes_each"], "other_events_same_pid": other, "mismatch_samples": mismatches}
        if not want_cat:
            continue  # the cleanup phase only closes the previous phase's window
        if want_cat == "none":
            # Non-regular files: the desktop must see nothing from them, and the kernel side must have counted the skips.
            row["pass"] = len(in_window) == 0
            row["received"] = len(in_window)
            if args.bpf_stats:
                b, a = skips.get("before"), skips.get("after")
                row["bpf_skips"] = None if b is None or a is None else a - b
                row["pass"] = row["pass"] and row["bpf_skips"] is not None and row["bpf_skips"] >= want_n
            ok_all &= row["pass"]
            rows.append(row)
            continue
        if want_n == 0:
            row["pass"] = len(right_cat) == 0  # an untraced syscall: nothing may arrive
        elif ph["phase"] == "mmap_read":
            # One event per folio (4096 << order bytes), so the count is lower than the page count: check the sum.
            want_total = want_n * ph["bytes_each"]
            row["expected_total_bytes"] = want_total
            row["pass"] = want_total <= total_bytes <= want_total * 1.05 and n_path == len(right_cat)
        else:
            row["pass"] = len(right_cat) >= want_n and n_bytes == len(right_cat) and n_path == len(right_cat)
        ok_all &= row["pass"]
        rows.append(row)

    last = statuses[-1][1] if statuses else {}
    summary = {"workload_pid": wl_pid, "rows": rows, "final_status": last,
               "total_events_all_pids": len(frames),
               "events_by_workload_pid": sum(1 for _, m in frames if m["pid"] == wl_pid),
               # every event of the workload with a path-less or metadata category, for diagnosing a failed phase
               "metadata_events": [{"t": int(ts), "category": m["category"], "path": m.get("path")} for ts, m in frames
                                   if m["pid"] == wl_pid and m["category"] in ("create", "delete", "rename")]}
    # The hub's loss counter is cumulative since the service started: this run's loss is the change over the run.
    first = statuses[0][1] if statuses else {}
    lost_this_run = last.get("lost_events", 0) - first.get("lost_events", 0)
    summary["lost_events_this_run"] = lost_this_run
    ok_all &= lost_this_run == 0
    # mmap_read may only come from the mmap phase: a buffered write or a cache-missing read must not show up as one.
    mmap_phase = next((i for i, ph in enumerate(phases[:-1]) if ph["phase"] == "mmap_read"), None)
    stray_mmap = [m for _, m in frames if m["pid"] == wl_pid and m["category"] == "mmap_read"
                  and not (mmap_phase is not None and phases[mmap_phase]["t_ms"] <= m["time_ms"] < phases[mmap_phase + 1]["t_ms"])]
    summary["mmap_read_outside_mmap_phase"] = len(stray_mmap)
    def phase_of(ms):  # which workload phase a stamp falls in, for the stray list
        name = "before the first phase"
        for ph in phases[:-1]:
            if ph["t_ms"] <= ms:
                name = ph["phase"]
        return name
    def phase_start(name):  # a stamp before the first phase belongs to the workload's setup, which has no start of its own
        return next((p["t_ms"] for p in phases if p["phase"] == name), phases[0]["t_ms"])
    summary["mmap_read_strays"] = [{"phase": phase_of(m["time_ms"]), "ms_after_phase_start": m["time_ms"] - phase_start(phase_of(m["time_ms"])),
                                    "bytes": m.get("bytes")} for m in stray_mmap[:10]] if stray_mmap else []
    ok_all &= not stray_mmap

    hdr = f"{'phase':<12}{'syscall':<26}{'category':<16}{'expect':>7}{'recv':>6}{'pid':>5}{'bytes':>6}{'path':>6}  result"
    print(hdr)
    for r in rows:
        print(f"{r['phase']:<12}{r['syscall']:<26}{r['category']:<16}{r['expected']:>7}{r['received']:>6}"
              f"{r['pid_ok']:>5}{r['bytes_ok']:>6}{r['path_ok']:>6}  {'ok' if r['pass'] else 'FAIL'}"
              + (f"  bytes_total={r['total_bytes']}/{r['expected_total_bytes']}" if "expected_total_bytes" in r else "")
              + (f"  bpf_skips={r['bpf_skips']}" if "bpf_skips" in r else "")
              + (f"  other={r['other_events_same_pid']}" if r["other_events_same_pid"] else "")
              + (f"  MISMATCH(ms after phase start)={r['mismatch_samples']}" if r["mismatch_samples"] and not r["pass"] else ""))
    print(f"mmap_read events outside the mmap phase: {len(stray_mmap)}" + (f" {summary['mmap_read_strays']}" if stray_mmap else ""))
    print(f"collector status at the end: state={last.get('state')} sent={last.get('sent')} "
          f"filtered(unresolved)={last.get('filtered')} lost_events_this_run={lost_this_run} (since service start {last.get('lost_events')}) "
          f"dropped_events={last.get('dropped_events')} dropped_clients={last.get('dropped_clients')}")
    if reader_error:
        print("READER ERROR:", reader_error)
        ok_all = False
    print(f"events from other pids during the run: {len(frames) - summary['events_by_workload_pid']}")
    if args.out:
        with open(args.out, "w") as f:
            json.dump(summary, f, indent=1)
    return 0 if ok_all else 1


if __name__ == "__main__":
    sys.exit(main())
