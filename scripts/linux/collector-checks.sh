#!/bin/sh
# SPDX-License-Identifier: GPL-3.0-or-later
# The correctness checks of one installed build of the collector, output under ~/dev/mapio/collector-b2/LABEL/checks/:
# collector-verify.py six times (every phase must be ok every time), the 20-session loss proof, the pause proof, the overflow
# proof, the burst measurement and the descriptor-lifetime measurement. Exit status 1 if any pass/fail check failed.
#   scripts/linux/collector-checks.sh LABEL [verify|proofs|all]
# The workload binary and its libraries are read once first: a process whose binary is cold takes page faults while it loads,
# and those are (correctly) reported as mmap_read before its first phase, which the verifier counts as strays.
# Needs the installed collector service, clang + liburing for the workload, fio and `sudo -n bpftool`. Files only; no device node.
set -u
here=$(cd "$(dirname "$0")" && pwd)
label=${1:?label}
which=${2:-all}
out=$HOME/dev/mapio/collector-b2/$label/checks
mkdir -p "$out"
cd "$here"
clang -O2 -o "$out/collector-workload" collector-workload.c -luring || exit 2
bad=0
cat "$out/collector-workload" /usr/lib/x86_64-linux-gnu/liburing.so.2* /usr/lib/x86_64-linux-gnu/libc.so.6 > /dev/null 2>&1
"$out/collector-workload" > /dev/null 2>&1 # a binary's first run after the build maps its pages once: strays before phase 1
[ "$which" = proofs ] || for i in 1 2 3 4 5 6; do
  echo "== verify run $i $(date +%H:%M:%S)"
  python3 collector-verify.py --workload "$out/collector-workload" --bpf-stats --out "$out/verify-$i.json" > "$out/verify-$i.log" 2>&1 || { bad=1; echo "verify run $i FAILED"; }
  grep -c " ok" "$out/verify-$i.log" | sed 's/^/phases ok: /'
  grep -E "FAIL|lost_events_this_run" "$out/verify-$i.log" | head -5
done
[ "$which" = verify ] || for p in "sessions --count 20" pause overflow "burst" "lifetime"; do
  name=$(echo "$p" | tr ' ' '-')
  echo "== proofs $p $(date +%H:%M:%S)"
  python3 collector-proofs.py $p > "$out/proofs-$name.log" 2>&1
  rc=$?
  tail -n 4 "$out/proofs-$name.log"
  case $p in burst|lifetime) ;; *) [ $rc -eq 0 ] || { bad=1; echo "proofs $p FAILED"; } ;; esac
done
echo "== done checks, failures: $bad"
exit $bad
