#!/usr/bin/env bash
# Read-only tracing spike: one temporary tmpfs workload, no block-device access.
# Run only after explicit authorization for privileged BPF attachment.
set -euo pipefail

if [[ ${EUID} -ne 0 ]]; then
  echo "Run this diagnostic as root only after explicit approval." >&2
  exit 1
fi
if [[ $(findmnt -n -o FSTYPE -T /dev/shm) != tmpfs || -L /dev/shm ]]; then
  echo "/dev/shm is not a verified tmpfs directory; nothing was started." >&2
  exit 1
fi
script_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
work=$(mktemp -d /dev/shm/mapio-trace-spike-XXXXXXXX)
workload_pid=""
cleanup() {
  if [[ -n "$workload_pid" ]]; then
    if jobs -pr | grep -Fxq -- "$workload_pid"; then kill "$workload_pid" 2>/dev/null || true; fi
    wait "$workload_pid" 2>/dev/null || true
  fi
  rm -f -- "$work/data"
  rmdir -- "$work" 2>/dev/null || true
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

# A single 64 KiB file; at most ten reads and writes per second for 20 seconds.
python3 - "$work/data" <<'PY' &
import sys, time
path = sys.argv[1]
data = b"M" * 65536
with open(path, "w+b", buffering=0) as f:
    deadline = time.monotonic() + 20
    while time.monotonic() < deadline:
        f.seek(0)
        f.write(data)
        f.seek(0)
        f.read(len(data))
        time.sleep(0.1)
PY
workload_pid=$!
echo "Tracing only workload PID $workload_pid for 10 seconds; data stays in tmpfs."
timeout 15 bpftrace "$script_dir/read-write-count.bt" "$workload_pid"
