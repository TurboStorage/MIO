#!/bin/sh
# SPDX-License-Identifier: GPL-3.0-or-later
# The measurement runs of one build of the collector, with fio and the collector on separate cores, written under
# ~/dev/mapio/collector-b2/LABEL/ (JSON and a log per step). Run it with nohup; it prints what it is about to run.
#
#   collector-suite.sh gate  LABEL     off vs the installed desktop (collector-gui-strip.sh), 5 pairs x 60 s: randread, pingpong, randread_20k
#   collector-suite.sh arms  LABEL [ROUNDS]   the seven arms (collector-arms.py) for randread and pingpong, 30 s runs, mirrored ROUNDS times (default 3)
#   collector-suite.sh stats LABEL     kernel run_time per program for entry / no_ring / full (kernel.bpf_stats_enabled on only for this)
#   collector-suite.sh prior LABEL     the unpinned run the first baseline used: py client, randread, 5 pairs x 60 s
#
# `arms` and `stats` need build-out/mapio_collector.measure.bpf.o from the same source as the installed build
# (scripts/linux/build-measure-object.sh). Files go under ~/mapio-overhead; no device node is opened.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
mode=${1:?gate|arms|stats|prior}
label=${2:?label}
out=$HOME/dev/mapio/collector-b2/$label
mkdir -p "$out"
D=$HOME/mapio-overhead
OBJ=$here/../../build-out/mapio_collector.measure.bpf.o
PIN="--fio-cpu 1 --pp-cpus 1,8 --collector-cpus 3 --gui-cpus 6"
cd "$here"
say() { echo "== $(date +%H:%M:%S) $*"; }
case $mode in
  gate)
    for w in randread pingpong randread_20k; do
      say "gate $w: 5 pairs x 60 s, pinned, desktop client"
      python3 collector-overhead.py --dir $D --pairs 5 --seconds 60 --workloads $w --client gui $PIN --out "$out/gate-$w.json" > "$out/gate-$w.log" 2>&1
      tail -n 32 "$out/gate-$w.log" | grep -E '"(iops_change_pct|p99_change_pct|collector_cpu_pct_median|collector_user_pct_median|collector_sys_pct_median|events_received_median|kernel_lost_events_total|dropped_events_total|fio_ctx_median_off|fio_ctx_median_on)"' || true
    done ;;
  arms)
    rounds=${3:-3}
    for w in randread pingpong; do
      say "arms $w: $rounds mirrored rounds x 30 s"
      python3 collector-arms.py --dir $D --workload $w --rounds "$rounds" --seconds 30 --measure-obj "$OBJ" --out "$out/arms-$w.json" > "$out/arms-$w.log" 2>&1
    done ;;
  stats)
    for w in randread pingpong; do
      say "stats $w"
      python3 collector-arms.py --dir $D --workload $w --bpf-stats --seconds 30 --measure-obj "$OBJ" --out "$out/stats-$w.json" > "$out/stats-$w.log" 2>&1
    done ;;
  prior)
    say "prior method: unpinned, py client, randread"
    python3 collector-overhead.py --dir $D --pairs 5 --seconds 60 --workloads randread --out "$out/prior-randread.json" > "$out/prior-randread.log" 2>&1 ;;
  *) echo "unknown mode $mode" >&2; exit 2 ;;
esac
say "done $mode"
