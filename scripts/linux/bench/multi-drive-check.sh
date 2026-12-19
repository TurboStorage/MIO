#!/bin/bash
# Two targets (tmpfs folder + root NVMe folder), both multi-drive modes, small files. Writes only under two private folders.
B=$HOME/dev/mapio/target/release/mapio-bench
OUT=$HOME/mapio-cmp-out
A=/dev/shm/mapio-mg1
N=$HOME/mapio-mg2
install -d -m 700 "$OUT" "$A" "$N" || exit 1
trap 'rm -rf "$A" "$N"' EXIT
cat > $OUT/multi_cfg.json <<EOF
{"drive":"x","size_mb":1024,"secs":3,"label":"multi","unbuffered":true,"write_through":false,"no_retest":true,"repeat":1,"gap_ms":500,
 "tests":[
 {"name":"SEQ 1M Q8 read","bs":1048576,"qd":8,"threads":1,"seq":true,"read_pct":100},
 {"name":"RND 4K Q32T4 read","bs":4096,"qd":32,"threads":4,"seq":false,"read_pct":100},
 {"name":"SEQ 1M Q8 write","bs":1048576,"qd":8,"threads":1,"seq":true,"read_pct":0}]}
EOF
for mode in seq par; do
  extra=""; [ $mode = par ] && extra="--parallel"
  for i in $(seq 1 20); do
    $B --config $OUT/multi_cfg.json --drives "$A,$N" $extra --out $OUT/multi_$mode.json 2> $OUT/multi_$mode.log
    rc=$?
    python3 -c "import json,sys;r=json.load(open('$OUT/multi_$mode.json'));sys.exit(0 if len(r)==2 and all(x['status']=='completed' for x in r) else 1)" 2>/dev/null && break
    sleep 5
  done
  echo "$mode: exit=$rc attempts=$i"
done
echo done > $OUT/multi_done
