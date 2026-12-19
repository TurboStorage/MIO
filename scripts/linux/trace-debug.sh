#!/usr/bin/env bash
# Diagnostic: show the raw bpftrace lines for a tmpfs write+read workload (5 s). Root, tmpfs only.
set -uo pipefail
[[ ${EUID} -eq 0 ]] || { echo "Run as root after approval." >&2; exit 1; }
[[ $(findmnt -n -o FSTYPE -T /dev/shm) == tmpfs && ! -L /dev/shm ]] || { echo "/dev/shm not tmpfs" >&2; exit 1; }
d=$(mktemp -d /dev/shm/mapio-dbg-XXXXXXXX) || exit 1   # mode 0700: nothing inside can be pre-created by another user
trap 'rm -rf -- "$d"' EXIT
f="$d/test"; : > "$f"
cp "$(dirname "$0")/mapio-collector.bt" "$d/script.bt"
timeout 8 bpftrace -B line -f text "$d/script.bt" > "$d/out" 2> "$d/err" &
sleep 3
python3 - "$f" <<'PY'
import sys, os
open(sys.argv[1] + ".pid", "w").write(str(os.getpid()))
with open(sys.argv[1], "w+b", buffering=0) as f:
    for _ in range(5):
        f.seek(0); f.write(b"M" * 65536); f.seek(0); f.read(65536)
PY
wait
echo "--- stderr"; cat "$d/err"
echo "--- output (first 40 lines)"; head -40 "$d/out"
pid=$(cat "$f.pid"); echo "--- lines for workload pid $pid:"; grep -E "^W $pid " "$d/out" | head -30; echo "W for pid: $(grep -cE "^W $pid " "$d/out")  R for pid: $(grep -cE "^R $pid " "$d/out")"
echo "--- W lines: $(grep -c '^W' "$d/out")  R lines: $(grep -c '^R' "$d/out")"
exit 0
