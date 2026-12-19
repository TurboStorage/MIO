#!/bin/bash
# Shielded MapIO vs fio READ comparison. Runs inside its own slice pinned to P-cores 0-11; the rest of the system is
# moved to the E-cores for the duration by the launcher (shield.sh).
# The script WRITES once: fio writes one 4 GiB test file ($DIR/f) at the start. MapIO then reads that file as an
# existing-file target (--existing-file, read-only: MapIO never creates, fills, writes or deletes it), so MapIO does
# not write its own 4 GiB file on every call. Before the change MapIO prepared 4 GiB per call (21 calls, more on
# retries), which is the earlier comparison.
# Rules (the Linux side of the Windows cdm_match harness): every fio job is named exactly as its MapIO test, so the
# report pairs rows by name (scripts/linux/bench/match_rows.py), never by position; fio's batch submit and complete
# limits equal the queue depth; no --refill_buffers; the file size per job is --size (fio's per-job region); and the
# settings of every test are printed to $OUT/settings.txt before the run starts.
# Note: fio's --io_size is not used. In a time-based run an io_size limit ends the job early, so the run would not
# last the printed runtime.
CPUS=${MAPIO_BENCH_CPU_LIST:-}
[[ "$CPUS" =~ ^[0-9]+(,[0-9]+)*$ ]] || { echo "refusing: launch through shield.sh to provide the validated CPU list" >&2; exit 2; }
B=$HOME/dev/mapio/target/release/mapio-bench
EXPECTED_SERIAL=FIXTURE-SERIAL-02
TEST_ROOT=${MAPIO_TEST_ROOT:-$HOME/mapio-cmp}
RUN_ID=$(date -u +%Y%m%dT%H%M%SZ)
OUT=$HOME/mapio-cmp-out/$RUN_ID
DIR=$TEST_ROOT/$RUN_ID
SIZE_MB=4096
RUNTIME=6
[ -d "$TEST_ROOT" ] || { echo "refusing: create MAPIO_TEST_ROOT on the configured test target first" >&2; exit 2; }
# Resolve the target filesystem before creating output or test files. There is no root-disk bypass.
root_src=$(findmnt -n -o SOURCE /); tgt_src=$(findmnt -n -o SOURCE -T "$TEST_ROOT")
# The guard compares the physical disks under both folders (partitions and btrfs subvolumes resolved), not mount strings.
[ -n "$root_src" ] && [ -n "$tgt_src" ] || { echo "refusing: could not resolve root and target filesystems" >&2; exit 2; }
lsblk -nrpo NAME,PKNAME | python3 -B "$(dirname "$0")/disk_guard.py" "$root_src" "$tgt_src" || { echo "refusing: $TEST_ROOT is on the root disk (root $root_src)" >&2; exit 2; }
smart_dev=$(lsblk -no PKNAME "$tgt_src" 2>/dev/null | head -1)
if [ -n "$smart_dev" ]; then smart_dev=/dev/$smart_dev; else smart_dev=$tgt_src; fi
target_serial=$(lsblk -ndo SERIAL "$smart_dev" 2>/dev/null | xargs)
[ "$target_serial" = "$EXPECTED_SERIAL" ] || { echo "refusing: target serial '$target_serial' is not the configured test target ($EXPECTED_SERIAL)" >&2; exit 2; }
install -d -m 700 "$HOME/mapio-cmp-out" || exit 1
mkdir -m 700 "$OUT" || { echo "refusing: output session already exists: $OUT" >&2; exit 2; }
avail=$(df --output=avail -BG "$TEST_ROOT" | tail -1 | tr -dc 0-9)
[ "$avail" -gt 6 ] || { echo "less than 6 GiB free; not starting" > "$OUT/aborted"; exit 1; }
mkdir -m 700 "$DIR" || { echo "refusing: run target already exists: $DIR" >&2; exit 2; }
cd "$DIR" || exit 1
echo "source=$tgt_src smart_device=$smart_dev serial=$target_serial" > "$OUT/target.txt"
# The one write: fio lays out the test file. Every later run only reads it.
fio --name=mk --filename=f --size=4G --bs=1M --rw=write --direct=1 --ioengine=io_uring --output-format=terse >/dev/null 2>&1 \
  || { echo "fio could not write the test file $DIR/f" >&2; exit 1; }
[ "$(stat -c %s f)" -ge $((SIZE_MB * 1024 * 1024)) ] || { echo "$DIR/f is smaller than ${SIZE_MB} MiB" >&2; exit 1; }
TESTFILE="$DIR/f"

# key | MapIO and fio test name (also the row name both tools print) | bs bytes | fio bs | queue depth | threads | fio rw | seq
declare -A NAME=( [seq]="SEQ 1M Q8T1 read" [r32]="RND 4K Q32T4 read" [r1]="RND 4K Q1T1 read" )
declare -A BS=( [seq]=1048576 [r32]=4096 [r1]=4096 )
declare -A FIOBS=( [seq]=1M [r32]=4k [r1]=4k )
declare -A QD=( [seq]=8 [r32]=32 [r1]=1 )
declare -A THR=( [seq]=1 [r32]=4 [r1]=1 )
declare -A RW=( [seq]=read [r32]=randread [r1]=randread )
declare -A SEQ=( [seq]=true [r32]=false [r1]=false )
KEYS="seq r32 r1"
FIO_VERSION=$(fio --version)
# One settings line per run, written before the run starts. settings_line.py refuses a line with a missing or unknown field.
settings() { python3 -B "$(dirname "$0")/settings_line.py" "$@" >> "$OUT/settings.txt" || { echo "settings line refused: $*" >&2; exit 1; }; }

cfg() { # key: MapIO config for one test (drive is the existing file's folder; the file is given on the command line)
  printf '{"drive":"%s","size_mb":%s,"secs":%s,"label":"rep","unbuffered":true,"write_through":false,"repeat":1,"gap_ms":500,"no_retest":true,"tests":[{"name":"%s","bs":%s,"qd":%s,"threads":%s,"seq":%s,"read_pct":100}]}' \
    "$DIR" "$SIZE_MB" "$RUNTIME" "${NAME[$1]}" "${BS[$1]}" "${QD[$1]}" "${THR[$1]}" "${SEQ[$1]}" > "$OUT/c_$1.json"
}

# fio: the job is named as the MapIO test; the batch limits equal the queue depth; --size is the per-job region.
runfio() { # key round
  local k=$1 r=$2
  settings fio name="${NAME[$k]}" fio_version="$FIO_VERSION" ioengine=io_uring direct=1 time_based=1 runtime=$RUNTIME \
    cpus="$CPUS" bs="${FIOBS[$k]}" iodepth=${QD[$k]} batch_submit=${QD[$k]} batch_complete_max=${QD[$k]} \
    numjobs=${THR[$k]} rw=${RW[$k]} size=${SIZE_MB}M extra=
  taskset -c "$CPUS" fio --name="${NAME[$k]}" --filename="$TESTFILE" --size=${SIZE_MB}M --bs=${FIOBS[$k]} --iodepth=${QD[$k]} --iodepth_batch_submit=${QD[$k]} --iodepth_batch_complete_max=${QD[$k]} --numjobs=${THR[$k]} --rw=${RW[$k]} --norandommap --randrepeat=0 --direct=1 --ioengine=io_uring --runtime=$RUNTIME --time_based --output-format=json > "$OUT/fio_${k}_$r.json" 2>/dev/null \
    && echo "ok fio $k $r" >> "$OUT/attempts.txt" || echo "FAILED fio $k $r" >> "$OUT/attempts.txt"
}

# MapIO: reads the existing file (read-only). One try per round, the same as fio: no retry, so a stalled or failed
# attempt is kept as it is and recorded in attempts.txt, and the run fails at the end.
runmapio() { # key round
  local k=$1 r=$2
  settings mapio name="${NAME[$k]}" cpus="$CPUS" binary="$B" config="$(cat "$OUT/c_$k.json")" out="$OUT/mapio_${k}_$r.json" existing_file="$TESTFILE"
  taskset -c "$CPUS" $B --config "$OUT/c_$k.json" --existing-file "$TESTFILE" --out "$OUT/mapio_${k}_$r.json" >/dev/null 2>&1
  if python3 -c "import json,sys;sys.exit(0 if json.load(open('$OUT/mapio_${k}_$r.json'))['status']=='completed' else 1)" 2>/dev/null; then
    echo "ok mapio $k $r" >> "$OUT/attempts.txt"
  else
    echo "FAILED mapio $k $r" >> "$OUT/attempts.txt"
  fi
}

for k in $KEYS; do cfg "$k"; done
for r in 1 2 3 4 5 6 7; do
  for k in $KEYS; do
    if [ $((r % 2)) -eq 1 ]; then runfio "$k" "$r"; runmapio "$k" "$r"; else runmapio "$k" "$r"; runfio "$k" "$r"; fi
  done
done
# Report: each round's rows matched by name, one file per round.
for r in 1 2 3 4 5 6 7; do
  for k in $KEYS; do
    python3 "$(dirname "$0")/match_rows.py" "$OUT/mapio_${k}_$r.json" "$OUT/fio_${k}_$r.json" >> "$OUT/match.txt" 2>&1
  done
done
mpstat -P "$CPUS" 1 1 > "$OUT/mpstat_end.txt" 2>/dev/null
echo done > $OUT/finished
# Any failed attempt fails the run; every attempt file and the read-only test fixture are preserved.
if grep -q FAILED "$OUT/attempts.txt"; then echo "one or more attempts failed; see $OUT/attempts.txt" >&2; exit 1; fi
