#!/usr/bin/env bash
# Privileged smoke test of mapio-collector: attaches the real bpftrace probes for ~8 seconds,
# drives one tmpfs workload, and checks the events that reach a socket client.
# Run only after explicit approval for privileged BPF attachment. Touches /dev/shm only; no block devices.
set -euo pipefail
[[ ${EUID} -eq 0 ]] || { echo "Run as root (sudo) after approval." >&2; exit 1; }
bin=${1:?usage: collector-smoke.sh /path/to/mapio-collector}
[[ $(findmnt -n -o FSTYPE -T /dev/shm) == tmpfs && ! -L /dev/shm ]] || { echo "/dev/shm is not tmpfs; nothing started." >&2; exit 1; }
work=$(mktemp -d /dev/shm/mapio-collector-smoke-XXXXXXXX)
sock="$work/c.sock"
cpid=""
cleanup() { [[ -n "$cpid" ]] && kill "$cpid" 2>/dev/null || true; wait 2>/dev/null || true; rm -rf -- "$work"; }
trap cleanup EXIT
"$bin" --socket "$sock" --group root & cpid=$!
for _ in $(seq 50); do [[ -S "$sock" ]] && break; sleep 0.1; done
[[ -S "$sock" ]] || { echo "FAIL: collector socket did not appear" >&2; exit 1; }
sleep 3   # let bpftrace attach
python3 - "$sock" "$work/data.bin" <<'PY' || { echo "FAIL: no read and write events arrived for the test file" >&2; exit 1; }
import socket, struct, json, sys, time, threading
sock_path, data = sys.argv[1], sys.argv[2]
s = socket.socket(socket.AF_UNIX); s.connect(sock_path)
s.sendall(b"R")  # a connection wants nothing until it asks for tracing
s.settimeout(30)
hs = b""
while len(hs) < 4:
    c = s.recv(4 - len(hs))
    if not c: raise SystemExit("collector closed before the handshake")
    hs += c
assert hs == b"MIO4", "bad handshake"
def work():
    time.sleep(4)  # bpftrace starts when the first client connects
    with open(data, "w+b", buffering=0) as f:
        for _ in range(20):
            f.seek(0); f.write(b"M" * 65536); f.seek(0); f.read(65536); time.sleep(0.05)
threading.Thread(target=work).start()
s.settimeout(5); got = {"read": 0, "write": 0}; paths = set(); end = time.time() + 10
def rd(n):
    b = b""
    while len(b) < n:
        c = s.recv(n - len(b))
        if not c: raise EOFError
        b += c
    return b
try:
    while time.time() < end:
        ln = struct.unpack(">I", rd(4))[0]; e = json.loads(rd(ln))
        if e.get("kind") == "status": continue  # loss counters and state notices
        if e.get("path") == data: got[e["operation"]] += 1; paths.add(e["path"])
except (socket.timeout, EOFError): pass
print("events for the test file:", got)
sys.exit(0 if got["read"] > 0 and got["write"] > 0 else 1)
PY
echo "PASS: collector delivered read and write events with resolved paths"
