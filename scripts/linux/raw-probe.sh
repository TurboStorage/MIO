#!/usr/bin/env bash
# Diagnostic: raw enter/exit write+read events of one python3 tmpfs workload (8 s). Root, tmpfs only.
set -uo pipefail
[[ ${EUID} -eq 0 ]] || { echo "Run as root after approval." >&2; exit 1; }
[[ $(findmnt -n -o FSTYPE -T /dev/shm) == tmpfs && ! -L /dev/shm ]] || { echo "/dev/shm not tmpfs" >&2; exit 1; }
d=$(mktemp -d /dev/shm/mapio-raw-XXXXXXXX) || exit 1
trap 'rm -rf -- "$d"' EXIT
cp "$(dirname "$0")/raw-write-probe.bt" "$d/s.bt"
timeout 8 bpftrace -B line -f text "$d/s.bt" > "$d/out" 2> "$d/err" &
sleep 3
python3 - "$d/test" <<'PY'
import sys, os
print("workload pid", os.getpid())
with open(sys.argv[1], "w+b", buffering=0) as f:
    for _ in range(3):
        f.seek(0); f.write(b"M" * 65536); f.seek(0); f.read(65536)
PY
wait
echo "--- stderr"; head -5 "$d/err"
echo "--- 65536 lines"; grep -E "count=65536|ret=65536" "$d/out" | head -20
echo "--- totals: $(grep -c enter_write "$d/out") enter_write, $(grep -c exit_write "$d/out") exit_write"
exit 0
