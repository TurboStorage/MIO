#!/bin/bash
# Gentle-protocol MapIO vs fio WRITE comparison (consumer SSD: bursts, not steady state). Protocol as written in
# docs/BENCH-PARITY-LINUX-SHM.md, "Real-drive WRITES, gentle protocol (final)": a 4 GiB file, 4 s tests, NO delete and
# NO per-run trim (fio overwrites its own file in place; MapIO's own prepare writes its 4 GiB file), 60 s rest before
# each run, MapIO no_retest, order alternated, 2 rounds.
# Writes about 8 GiB plus about 4 GiB per MapIO run to $DIR. $DIR must not be on the root drive (see below).
# Rules (the Linux side of the Windows cdm_match harness): every fio job is named exactly as its MapIO test, so the
# report pairs rows by name (scripts/linux/bench/match_rows.py), never by position; fio's batch submit and complete
# limits equal the queue depth; no --refill_buffers; the file size per job is --size; the settings of every test are
# printed to $OUT/settings.txt before the run. fio's --io_size is not used: in a time-based run it ends the job early.
CPUS=${MAPIO_BENCH_CPU_LIST:-}
[[ "$CPUS" =~ ^[0-9]+(,[0-9]+)*$ ]] || { echo "refusing: launch through shield.sh to provide the validated CPU list" >&2; exit 2; }
REST=${REST:-60}
B=$HOME/dev/mapio/target/release/mapio-bench
EXPECTED_SERIAL=FIXTURE-SERIAL-02
TEST_ROOT=${MAPIO_TEST_ROOT:-$HOME/mapio-cmp}
RUN_ID=$(date -u +%Y%m%dT%H%M%SZ)
OUT=$HOME/mapio-cmp-out/$RUN_ID
DIR=$TEST_ROOT/$RUN_ID
SIZE_MB=4096
RUNTIME=4
# Require an existing test-root on the configured test target. Resolve the mounted filesystem before creating any test or
# output files, and refuse the root disk unconditionally. There is no environment-variable bypass.
[ -d "$TEST_ROOT" ] || { echo "refusing: create MAPIO_TEST_ROOT on the configured test target first" >&2; exit 2; }
root_src=$(findmnt -n -o SOURCE /); tgt_src=$(findmnt -n -o SOURCE -T "$TEST_ROOT")
# The guard compares the physical disks under both folders (partitions and btrfs subvolumes resolved), not mount strings.
[ -n "$root_src" ] && [ -n "$tgt_src" ] || { echo "refusing: could not resolve root and target filesystems" >&2; exit 2; }
lsblk -nrpo NAME,PKNAME | python3 -B "$(dirname "$0")/disk_guard.py" "$root_src" "$tgt_src" || { echo "refusing: $TEST_ROOT is on the root disk (root $root_src)" >&2; exit 2; }
# SMART device: the whole disk behind the folder's filesystem (never a hard-coded device name; device names move).
smart_dev=$(lsblk -no PKNAME "$tgt_src" 2>/dev/null | head -1)
if [ -n "$smart_dev" ]; then smart_dev=/dev/$smart_dev; else smart_dev=$tgt_src; fi
target_serial=$(lsblk -ndo SERIAL "$smart_dev" 2>/dev/null | xargs)
[ "$target_serial" = "$EXPECTED_SERIAL" ] || { echo "refusing: target serial '$target_serial' is not the configured test target ($EXPECTED_SERIAL)" >&2; exit 2; }
install -d -m 700 "$HOME/mapio-cmp-out" || exit 1
mkdir -m 700 "$OUT" || { echo "refusing: output session already exists: $OUT" >&2; exit 2; }
avail=$(df --output=avail -BG "$TEST_ROOT" | tail -1 | tr -dc 0-9)
[ "$avail" -gt 20 ] || { echo "less than 20 GiB free; not starting" > "$OUT/aborted"; exit 1; }
mkdir -m 700 "$DIR" || { echo "refusing: run target already exists: $DIR" >&2; exit 2; }
cd "$DIR" || exit 1
echo "source=$tgt_src smart_device=$smart_dev serial=$target_serial" > "$OUT/target.txt"

# key: MapIO and fio test name (the row name both tools print), block size, fio block size, queue depth, threads, fio
# rw, MapIO seq, MapIO flush, MapIO write_through, fio extra arguments.
declare -A NAME=( [seq]="SEQ 1M Q8T1 write" [r32]="RND 4K Q32T4 write" [r1]="RND 4K Q1T1 write" [dsync]="RND 4K Q1T1 write O_DSYNC" [fsync]="RND 4K Q1T1 write fdatasync" )
declare -A BS=( [seq]=1048576 [r32]=4096 [r1]=4096 [dsync]=4096 [fsync]=4096 )
declare -A FIOBS=( [seq]=1M [r32]=4k [r1]=4k [dsync]=4k [fsync]=4k )
declare -A QD=( [seq]=8 [r32]=32 [r1]=1 [dsync]=1 [fsync]=1 )
declare -A THR=( [seq]=1 [r32]=4 [r1]=1 [dsync]=1 [fsync]=1 )
declare -A RW=( [seq]=write [r32]=randwrite [r1]=randwrite [dsync]=randwrite [fsync]=randwrite )
declare -A SEQ=( [seq]=true [r32]=false [r1]=false [dsync]=false [fsync]=false )
declare -A FLUSH=( [seq]=false [r32]=false [r1]=false [dsync]=false [fsync]=true )
declare -A WT=( [seq]=false [r32]=false [r1]=false [dsync]=true [fsync]=false )
declare -A FIOEXTRA=( [seq]="" [r32]="" [r1]="" [dsync]="--sync=dsync" [fsync]="--fdatasync=1" )
KEYS="seq r32 r1 dsync fsync"
FIO_VERSION=$(fio --version)
# One settings line per run, written before the run starts. settings_line.py refuses a line with a missing or unknown field.
settings() { python3 -B "$(dirname "$0")/settings_line.py" "$@" >> "$OUT/settings.txt" || { echo "settings line refused: $*" >&2; exit 1; }; }

cfg() { # key: MapIO config for one test (the MapIO run prepares its own file in $DIR; rest and no trim, as the protocol says)
  printf '{"drive":"%s","size_mb":%s,"secs":%s,"label":"w","unbuffered":true,"write_through":%s,"repeat":1,"gap_ms":2000,"no_retest":true,"tests":[{"name":"%s","bs":%s,"qd":%s,"threads":%s,"seq":%s,"read_pct":0,"flush":%s}]}' \
    "$DIR" "$SIZE_MB" "$RUNTIME" "${WT[$1]}" "${NAME[$1]}" "${BS[$1]}" "${QD[$1]}" "${THR[$1]}" "${SEQ[$1]}" "${FLUSH[$1]}" > "$OUT/c_$1.json"
}
# Rest only: no delete of fio's file and no trim. Leftover MapIO folders from a failed run are removed.
rest_drive() {
  rm -rf "$DIR"/mapio-bench-* 2>/dev/null; sync
  sleep $REST
}
# fio's file is written once and then overwritten in place by every fio run.
fio --name=mk --filename=f --size=${SIZE_MB}M --bs=1M --rw=write --direct=1 --ioengine=io_uring --output-format=terse >/dev/null 2>&1 \
  || { echo "fio could not write its test file" >&2; exit 1; }

runfio() { # key round
  local k=$1 r=$2
  rest_drive
  settings fio name="${NAME[$k]}" fio_version="$FIO_VERSION" ioengine=io_uring direct=1 time_based=1 runtime=$RUNTIME \
    cpus="$CPUS" bs="${FIOBS[$k]}" iodepth=${QD[$k]} batch_submit=${QD[$k]} batch_complete_max=${QD[$k]} \
    numjobs=${THR[$k]} rw=${RW[$k]} size=${SIZE_MB}M extra="${FIOEXTRA[$k]}"
  taskset -c $CPUS fio --name="${NAME[$k]}" --filename=f --size=${SIZE_MB}M --bs=${FIOBS[$k]} --iodepth=${QD[$k]} --iodepth_batch_submit=${QD[$k]} --iodepth_batch_complete_max=${QD[$k]} --numjobs=${THR[$k]} --rw=${RW[$k]} ${FIOEXTRA[$k]} --direct=1 --ioengine=io_uring --runtime=$RUNTIME --time_based --output-format=json > "$OUT/fio_${k}_$r.json" 2>/dev/null \
    && echo "ok fio $k $r" >> "$OUT/attempts.txt" || echo "FAILED fio $k $r" >> "$OUT/attempts.txt"
}
# One try per round, the same as fio: no retry. A failed attempt is kept and recorded in attempts.txt.
runmapio() { # key round
  local k=$1 r=$2
  rest_drive
  settings mapio name="${NAME[$k]}" cpus="$CPUS" binary="$B" config="$(cat "$OUT/c_$k.json")" out="$OUT/mapio_${k}_$r.json"
  taskset -c $CPUS $B --config "$OUT/c_$k.json" --out "$OUT/mapio_${k}_$r.json" >/dev/null 2>&1
  if python3 -c "import json,sys;sys.exit(0 if json.load(open('$OUT/mapio_${k}_$r.json'))['status']=='completed' else 1)" 2>/dev/null; then
    echo "ok mapio $k $r" >> "$OUT/attempts.txt"
  else
    echo "FAILED mapio $k $r" >> "$OUT/attempts.txt"
  fi
}
smart() { sudo -n /usr/sbin/nvme smart-log "$smart_dev" 2>/dev/null | grep -E "temperature|data_units_written|percentage_used" ; }
smart > $OUT/smart_before.txt
for k in $KEYS; do cfg "$k"; done
for r in 1 2; do
  for k in $KEYS; do
    if [ $((r % 2)) -eq 1 ]; then runfio "$k" "$r"; runmapio "$k" "$r"; else runmapio "$k" "$r"; runfio "$k" "$r"; fi
  done
  smart | grep -i temperature >> $OUT/temps.txt
done
# Report: each round's rows matched by name, one line block per test.
for r in 1 2; do
  for k in $KEYS; do
    python3 "$(dirname "$0")/match_rows.py" "$OUT/mapio_${k}_$r.json" "$OUT/fio_${k}_$r.json" >> "$OUT/match.txt" 2>&1
  done
done
smart > $OUT/smart_after.txt
echo done > $OUT/finished
# Any failed attempt fails the run; every attempt and target file is retained for post-run inspection.
if grep -q FAILED "$OUT/attempts.txt"; then echo "one or more attempts failed; see $OUT/attempts.txt" >&2; exit 1; fi
