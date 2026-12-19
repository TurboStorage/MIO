# SPDX-License-Identifier: GPL-3.0-or-later
"""Helpers shared by the collector scripts (verify, proofs, overhead, arms): a socket client that behaves like the desktop,
read-only looks at the collector's BPF programs and maps through `sudo -n bpftool`, and the measurement helpers (fio and
ping-pong runs, CPU pinning, the desktop stand-ins). The only write to a BPF map is `set_mode`, which flips stats[5] of a
measurement object (src-tauri/ebpf/mapio_collector.bpf.c, -DMAPIO_MEASURE); a shipped object ignores it.
"""
import json, os, socket, struct, subprocess, sys, threading, time

SOCKET = "/run/mapio/collector.sock"
STATS_SLOT_LOST, STATS_SLOT_SKIPPED, STATS_SLOT_MODE = 1, 4, 5  # mapio_collector.bpf.c: stats map slots


def bpftool(*args):
    out = subprocess.run(["sudo", "-n", "bpftool", "-j", *args], capture_output=True, text=True, timeout=30, check=True).stdout
    return json.loads(out) if out.strip() else []


def mapio_progs():
    """The collector's loaded programs (every one is named tp_*: see mapio_collector.bpf.c)."""
    return [p for p in bpftool("prog", "show") if str(p.get("name", "")).startswith("tp_")]


def stats_map_id(min_entries=5):
    mine = [m for m in bpftool("map", "show") if m.get("name") == "stats" and m.get("type") == "array" and m.get("max_entries", 0) >= min_entries]
    return max(m["id"] for m in mine) if mine else None


def bpf_stat(slot):
    """One slot of the collector's `stats` array map, or None when no such map is loaded (no session, or an older object)."""
    mid = stats_map_id(slot + 1)
    if mid is None:
        return None
    for e in bpftool("map", "dump", "id", str(mid)):
        f = e.get("formatted", e)  # bpftool with BTF adds "formatted": {"key": 4, "value": 7}; raw bytes are hex strings
        if f.get("key") == slot:
            return f["value"]
    return None


def set_mode(mode):
    """Write the measurement mode into stats[5] (0 full, 1 probes return at entry, 2 no ring buffer, 3 consumer discards,
    4 consumer resolves but publishes nothing). Root, through bpftool; the map is recreated by every session, so call this
    after the desktop stand-in is attached."""
    mid = stats_map_id(STATS_SLOT_MODE + 1)
    if mid is None:
        raise RuntimeError("no collector stats map loaded")
    subprocess.run(["sudo", "-n", "bpftool", "map", "update", "id", str(mid), "key", str(STATS_SLOT_MODE), "0", "0", "0",
                    "value", str(mode), "0", "0", "0", "0", "0", "0", "0"], check=True, capture_output=True, timeout=30)
    if bpf_stat(STATS_SLOT_MODE) != mode:
        raise RuntimeError(f"stats[5] did not take the value {mode}")


def read_exact(sock, n):
    buf = b""
    while len(buf) < n:
        chunk = sock.recv(n - len(buf))
        if not chunk:
            raise EOFError
        buf += chunk
    return buf


class Client:
    """A desktop stand-in. `parse_events` false only drains events (fast); status frames are always parsed."""

    def __init__(self, path=SOCKET, want=True, parse_events=False):
        self.sock = socket.socket(socket.AF_UNIX)
        self.sock.connect(path)
        self.parse_events = parse_events
        self.events = 0
        self.frames = []  # parsed event frames, kept only with parse_events
        self.statuses = []  # (time, status dict)
        self.error = None
        self.lock = threading.Lock()
        self.stop = threading.Event()
        if want:
            self.sock.sendall(b"R")
        self.sock.settimeout(30)
        magic = read_exact(self.sock, 4)
        if magic != b"MIO4":
            detail = ""
            try:
                detail = read_exact(self.sock, struct.unpack(">I", read_exact(self.sock, 4))[0]).decode(errors="replace")
            except Exception:  # noqa: BLE001
                pass
            raise RuntimeError(f"collector did not attach: {magic!r} {detail}")
        self.thread = threading.Thread(target=self._read, daemon=True)
        self.thread.start()

    def _read(self):
        self.sock.settimeout(1.0)
        buf = bytearray()
        try:
            while not self.stop.is_set():
                try:
                    chunk = self.sock.recv(1 << 20)
                except socket.timeout:
                    continue
                if not chunk:
                    self.error = "collector closed the connection"
                    return
                buf += chunk
                while True:
                    if buf[:4] == b"MIO4":
                        del buf[:4]
                        continue
                    if len(buf) < 4:
                        break
                    n = struct.unpack(">I", bytes(buf[:4]))[0]
                    if n == 0 or n > 16384:
                        raise ValueError(f"bad frame length {n}")
                    if len(buf) < 4 + n:
                        break
                    frame = bytes(buf[4:4 + n])
                    del buf[:4 + n]
                    if b'"kind":"status"' in frame[:40]:  # the protocol writes the kind right after the version
                        with self.lock:
                            self.statuses.append((time.time(), json.loads(frame)))
                    else:
                        self.events += 1
                        if self.parse_events:
                            self.frames.append(json.loads(frame))
        except Exception as e:  # noqa: BLE001 - reported to the caller, never silent
            self.error = repr(e)

    def last_status(self):
        with self.lock:
            return self.statuses[-1][1] if self.statuses else None

    def first_status(self):
        with self.lock:
            return self.statuses[0][1] if self.statuses else None

    def wait_status(self, pred, timeout=15):
        end = time.time() + timeout
        while time.time() < end:
            with self.lock:
                for _, s in self.statuses:
                    if pred(s):
                        return s
            if self.error:
                raise RuntimeError(self.error)
            time.sleep(0.02)
        raise TimeoutError("no matching status frame")

    def pause(self, nonce):
        """Ask for tracing to stop; returns the `stopped` status that echoes `nonce`."""
        self.sock.sendall(b"P" + struct.pack(">Q", nonce))
        return self.wait_status(lambda s: s["state"] == "stopped" and s.get("nonce") == nonce)

    def resume(self):
        self.sock.sendall(b"R")

    def close(self):
        self.stop.set()
        try:
            self.sock.shutdown(socket.SHUT_RDWR)
        except OSError:
            pass
        self.sock.close()
        self.thread.join(3)


def wait_for(pred, timeout=15, what="condition"):
    end = time.time() + timeout
    while time.time() < end:
        if pred():
            return
        time.sleep(0.05)
    raise TimeoutError(what)


def collector_pid():
    out = subprocess.run(["pgrep", "-f", "^/usr/libexec/mapio/mapio-collector"], capture_output=True, text=True).stdout.split()
    return int(out[0]) if out else None


def cpu_times(pid):
    """(utime, stime) of a process in clock ticks (/proc/PID/stat fields 14 and 15)."""
    with open(f"/proc/{pid}/stat") as f:
        rest = f.read().rsplit(")", 1)[1].split()
    return int(rest[11]), int(rest[12])


def cpu_ticks(pid):
    """utime + stime of a process in clock ticks."""
    return sum(cpu_times(pid))


CLK_TCK = os.sysconf("SC_CLK_TCK")


# --- measurement helpers -------------------------------------------------------------------------------------------

FIO = {
    "randread": ["--rw=randread", "--direct=1", "--size=2G"],
    "randwrite_fsync": ["--rw=randwrite", "--direct=0", "--fsync=1", "--size=1G"],
    "randread_cached": ["--rw=randread", "--direct=0", "--size=256M"],
    # a steady 20 000 reads per second from the page cache: the collector's CPU gate
    "randread_20k": ["--rw=randread", "--direct=0", "--size=256M", "--rate_iops=20000"],
}


def run_fio(name, path, seconds, cpu=None):
    """One 4 KiB QD1 psync fio run on a regular file (never a device). `cpu` pins fio. Returns IOPS, p99 and the job's
    context-switch count and CPU split, as fio reports them."""
    cmd = ["fio", f"--name={name}", f"--filename={path}", "--bs=4k", "--iodepth=1", "--ioengine=psync", "--time_based",
           f"--runtime={seconds}", "--ramp_time=5", "--output-format=json", *FIO[name]]
    if cpu is not None:
        cmd = ["taskset", "-c", str(cpu), *cmd]
    j = json.loads(subprocess.run(cmd, capture_output=True, text=True, check=True).stdout)["jobs"][0]
    side = "read" if "read" in name else "write"
    out = {"iops": j[side]["iops"], "p99_ns": j[side]["clat_ns"]["percentile"]["99.000000"],
           "fio_ctx": j.get("ctx"), "fio_usr_cpu": j.get("usr_cpu"), "fio_sys_cpu": j.get("sys_cpu")}
    sync = j.get("sync", {}).get("lat_ns", {}).get("percentile", {}).get("99.000000")
    if sync is not None:
        out["fsync_p99_ns"] = sync
    return out


def run_pingpong(exe, seconds, cpus=None):
    """The one-byte pipe ping-pong (collector-pingpong.c); `cpus` is the pair of CPUs the two processes pin to."""
    a, b = cpus if cpus else (None, None)
    args = [exe, str(seconds)] + ([str(a), str(b)] if cpus else [])
    j = json.loads(subprocess.run(args, capture_output=True, text=True, check=True).stdout)
    return {"iops": j["per_second"], "p99_ns": j["p99_ns"]}


def timed_run(standin, state, workload, path, pp, seconds, fio_cpu=None, pp_cpus=None):
    """One measured run: put the desktop stand-in in `state` ("off", "py" or "gui"), run the workload, and return its numbers
    plus the collector's user and system CPU over the run and what the kernel and the desktop saw of loss."""
    standin.ensure(state)
    pid = collector_pid()
    t0, w0 = cpu_times(pid), time.time()
    lost0 = (bpf_stat(STATS_SLOT_LOST) or 0) if state != "off" else 0
    first = standin.client.last_status() if standin.client else None
    ev0 = standin.client.events if standin.client else 0
    r = run_pingpong(pp, seconds, pp_cpus) if workload == "pingpong" else run_fio(workload, path, seconds, fio_cpu)
    t1, wall = cpu_times(pid), time.time() - w0
    r["collector_cpu_pct"] = round(((t1[0] - t0[0]) + (t1[1] - t0[1])) / CLK_TCK / wall * 100, 1)
    r["collector_user_pct"] = round((t1[0] - t0[0]) / CLK_TCK / wall * 100, 1)
    r["collector_sys_pct"] = round((t1[1] - t0[1]) / CLK_TCK / wall * 100, 1)
    if state != "off":
        r["kernel_lost_events"] = (bpf_stat(STATS_SLOT_LOST) or 0) - lost0
        if standin.client:
            time.sleep(1.2)  # one housekeeping status frame after the load
            st = standin.client.last_status()
            r["events_received"] = standin.client.events - ev0
            r["dropped_events"] = st["dropped_events"] - first["dropped_events"]
            r["lost_events"] = st["lost_events"] - first["lost_events"]
    return r


def pin_collector(cpus):
    """Pin every thread of the collector service to `cpus` (a list). A restart (dpkg -i, systemctl) resets this."""
    pid = collector_pid()
    if pid is None:
        raise RuntimeError("collector is not running")
    subprocess.run(["sudo", "-n", "taskset", "-apc", ",".join(map(str, cpus)), str(pid)], check=True, capture_output=True)


def collector_affinity():
    pid = collector_pid()
    return subprocess.run(["taskset", "-cp", str(pid)], capture_output=True, text=True).stdout.strip().rsplit(":", 1)[-1].strip()


GUI_STRIP = os.path.join(os.path.dirname(os.path.abspath(__file__)), "collector-gui-strip.sh")


class Standin:
    """The desktop stand-in of one measured run: nothing ("off", programs detached), a socket client that drains
    ("py"), or the real desktop on a virtual display ("gui", collector-gui-strip.sh, pinned to `gui_cpus`)."""

    def __init__(self, collector_cpus=None, gui_cpus=None, gui_dir="/tmp/mapio-arms-gui", client_cpu=None):
        self.state, self.client, self.collector_cpus, self.gui_cpus, self.gui_dir = "off", None, collector_cpus, gui_cpus, gui_dir
        self.client_cpu = client_cpu

    def _release(self):
        if self.client:
            self.client.close()
            self.client = None
        if self.state == "gui":
            subprocess.run(["sh", GUI_STRIP, "stop", self.gui_dir], check=False)
        self.state = "off"

    def ensure(self, state):
        if state == self.state:
            return
        self._release()
        if state == "off":
            wait_for(lambda: not mapio_progs(), 20, "programs detached in the off state")
        elif state == "py":
            if self.client_cpu is not None:
                os.sched_setaffinity(0, {self.client_cpu})  # this process is the stand-in: its reader thread drains
            self.client = Client()
            self.client.wait_status(lambda s: s["state"] == "attached")
            self.state = "py"
        elif state == "gui":
            cmd = ["sh", GUI_STRIP, "start", self.gui_dir]
            if self.gui_cpus:
                cmd = ["taskset", "-c", ",".join(map(str, self.gui_cpus))] + cmd
            subprocess.run(cmd, check=True, capture_output=True, timeout=120)
            self.state = "gui"
            wait_for(lambda: bool(mapio_progs()), 30, "the desktop did not start tracing")
        else:
            raise ValueError(state)
        if state != "off":
            time.sleep(1.5)  # several consumer polls, so a mode written next is in force
            assert mapio_progs(), "collector is not tracing in the on state"
            if self.collector_cpus:
                pin_collector(self.collector_cpus)

    def close(self):
        self._release()
