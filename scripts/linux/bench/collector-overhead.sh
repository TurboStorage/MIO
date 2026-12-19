#!/bin/bash
# How much does the file-activity collector (bpftrace) slow a benchmark that runs while it is tracing?
# Alternates "no tracing" and "tracing active" (a client connected to the collector socket), 6 rounds, on tmpfs.
CPUS=1,3,6,8
B=$HOME/dev/mapio/target/release/mapio-bench
OUT=$HOME/mapio-cmp-out
DIR=/dev/shm/mapio-ovh
install -d -m 700 "$OUT" && rm -rf "$OUT"/ovh_* && mkdir -p "$DIR" || exit 1
trap 'rm -rf "$DIR"; sudo -n pkill -f ovh_client.py' EXIT
cfg() { # key sync_q1 qd threads
  printf '{"drive":"%s","size_mb":1024,"secs":4,"label":"ovh","unbuffered":true,"write_through":false,"sync_q1":%s,"no_retest":true,"repeat":1,"gap_ms":500,"tests":[{"name":"r","bs":4096,"qd":%s,"threads":%s,"seq":false,"read_pct":100}]}' "$DIR" "$2" "$3" "$4" > $OUT/ovh_c_$1.json
}
cfg sync true 1 1
cfg ring1 false 1 1
cfg ring32 false 32 4
cat > $OUT/ovh_client.py <<'PY'
import socket, sys, time
s = socket.socket(socket.AF_UNIX); s.connect("/run/mapio/collector.sock")
s.recv(4)
while True:
    if not s.recv(65536): break
PY
run() { # key round cond
  for i in $(seq 1 30); do
    taskset -c $CPUS $B --config $OUT/ovh_c_$1.json --out $OUT/ovh_$1_$2_$3.json >/dev/null 2>&1
    python3 -c "import json,sys;sys.exit(0 if json.load(open('$OUT/ovh_$1_$2_$3.json'))['status']=='completed' else 1)" && return
    sleep 3
  done
}
for r in 1 2 3 4 5 6; do
  if [ $((r % 2)) -eq 1 ]; then order="off on"; else order="on off"; fi
  for cond in $order; do
    if [ $cond = on ]; then
      sudo -n python3 $OUT/ovh_client.py > /dev/null 2>&1 &
      cpid=$!
      sleep 6   # bpftrace attaches
    fi
    for k in sync ring1 ring32; do run $k $r $cond; done
    if [ $cond = on ]; then sudo -n pkill -f ovh_client.py; sleep 5; fi
  done
done
echo done > $OUT/ovh_finished
