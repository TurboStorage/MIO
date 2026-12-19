#!/bin/bash
# trim-recovery.sh: Read-only capability and state collection. Implemented: N0
# (--experiment nvme-only), a READ-ONLY capability and state read of the selected test drive found by serial. The other
# experiment names parse and print "not implemented yet".
#
# Dry run by default: without --execute it prints the plan and the commands, reads only /sys/class/nvme/*/serial to show
# which controller matches, and exits. --execute runs the reads. --fixture DIR runs the same collection against a
# recorded tree (DIR/sys, DIR/proc, DIR/cmd/<name>) and never runs a command; it cannot be combined with --execute.
#
# N0 reads (nothing is written to any drive):
#   sudo -n /usr/sbin/nvme id-ctrl / id-ns (every namespace) / smart-log / get-feature -f 0x0c   (JSON and raw binary)
#   lsblk, findmnt, /proc/swaps, /sys/block/<ns>/queue/*, /sys/block/<ns>/stat, holders, systemctl is-enabled
#   fstrim.timer, sudo -n -l (recorded; a failure is not fatal), uname -r, nvme version.
# The controller is found by /sys/class/nvme/nvme*/serial == --serial (exactly one), never by device name.
# Output: ~/mapio-recovery-output/<stamp>-N0/ (mode 700): raw/ (every command's stdout, stderr, exit code), capability.json
# (raw bytes as base64 next to decoded fields), run.log. Long runs belong under nohup (closing an ssh tab kills a
# foreground run); N0 takes seconds:
#   nohup bash scripts/linux/bench/trim-recovery.sh --serial FIXTURE-SERIAL-02 --experiment nvme-only --execute \
#     > ~/mapio-recovery-output/n0-nohup.out 2>&1 &
# Never from this script: blkdiscard, nvme dsm, nvme format, mkfs, mount, wipefs, fstrim (N1+ will add fstrim behind
# its own gate).
set -u
ALLOWED_SERIAL=FIXTURE-SERIAL-02
NVME=/usr/sbin/nvme
IMPLEMENTED="nvme-only"
KNOWN="nvme-only Capability MarkerTrim CacheProfile ResetCheck RecoveryCurve PartialTrim DirtyAB"

usage() {
  cat <<'EOF'
usage: trim-recovery.sh --serial FIXTURE-SERIAL-02 --experiment nvme-only [--execute | --fixture DIR --out DIR]
       [--mount M] [--arm T|N] [--idle-min LIST] [--trim-pct P] [--shape stripe|prefix] [--cache-gb C]
       [--max-write-gb N] [--start-temp-max-c 40] [--stop-temp-c 75] [--reset-min M] [--run-name NAME]
EOF
}

SERIAL=""; EXPERIMENT=""; EXECUTE=0; FIXTURE=""; OUTARG=""; RUN_NAME=""; START_TEMP_MAX_C=40; STOP_TEMP_C=75
# Accepted for the later experiments; N0 does not use them.
MOUNT=""; ARM=""; IDLE_MIN=""; TRIM_PCT=""; SHAPE=""; CACHE_GB=""; MAX_WRITE_GB=""; RESET_MIN=""
while [ $# -gt 0 ]; do
  case "$1" in
    --serial) SERIAL=${2-}; shift 2 ;;
    --experiment) EXPERIMENT=${2-}; shift 2 ;;
    --mount) MOUNT=${2-}; shift 2 ;;
    --arm) ARM=${2-}; shift 2 ;;
    --idle-min) IDLE_MIN=${2-}; shift 2 ;;
    --trim-pct) TRIM_PCT=${2-}; shift 2 ;;
    --shape) SHAPE=${2-}; shift 2 ;;
    --cache-gb) CACHE_GB=${2-}; shift 2 ;;
    --max-write-gb) MAX_WRITE_GB=${2-}; shift 2 ;;
    --start-temp-max-c) START_TEMP_MAX_C=${2-}; shift 2 ;;
    --stop-temp-c) STOP_TEMP_C=${2-}; shift 2 ;;
    --reset-min) RESET_MIN=${2-}; shift 2 ;;
    --run-name) RUN_NAME=${2-}; shift 2 ;;
    --execute) EXECUTE=1; shift ;;
    --fixture) FIXTURE=${2-}; shift 2 ;;
    --out) OUTARG=${2-}; shift 2 ;;
    -h|--help) usage; exit 0 ;;
    *) echo "unknown argument: $1" >&2; usage >&2; exit 64 ;;
  esac
done
: "$MOUNT$ARM$IDLE_MIN$TRIM_PCT$SHAPE$CACHE_GB$MAX_WRITE_GB$RESET_MIN"

case " $KNOWN " in *" $EXPERIMENT "*) ;; *) echo "STOP: --experiment must be one of: $KNOWN" >&2; exit 64 ;; esac
case " $IMPLEMENTED " in *" $EXPERIMENT "*) ;; *) echo "$EXPERIMENT: not implemented yet"; exit 0 ;; esac
[ "$SERIAL" = "$ALLOWED_SERIAL" ] || { echo "STOP: --serial '$SERIAL' is not the allowlisted test drive ($ALLOWED_SERIAL)" >&2; exit 2; }
if [ "$EXECUTE" = 1 ] && [ -n "$FIXTURE" ]; then echo "STOP: --fixture and --execute cannot be combined" >&2; exit 64; fi
if [ -n "$FIXTURE" ] && [ ! -d "$FIXTURE/sys/class/nvme" ]; then echo "STOP: fixture $FIXTURE has no sys/class/nvme" >&2; exit 64; fi
if [ -n "$OUTARG" ] && [ -z "$FIXTURE" ]; then echo "STOP: --out is for --fixture runs only (real runs write ~/mapio-recovery-output/<stamp>-N0)" >&2; exit 64; fi
for v in "$START_TEMP_MAX_C" "$STOP_TEMP_C"; do case "$v" in ''|*[!0-9.]*) echo "STOP: temperature limits must be numbers" >&2; exit 64 ;; esac; done
command -v python3 >/dev/null 2>&1 || { echo "STOP: python3 is needed to write capability.json" >&2; exit 1; }

ROOT=${FIXTURE:-}
SYS="$ROOT/sys"; PROC="$ROOT/proc"

# Controller(s) whose sysfs serial (blanks trimmed) equals the serial. Prints one name per line.
find_controllers() {
  local d s
  for d in "$SYS"/class/nvme/nvme*; do
    [ -r "$d/serial" ] || continue
    s=$(tr -d '[:space:]' < "$d/serial")
    if [ "$s" = "$1" ]; then basename "$d"; fi
  done
  return 0
}

# Namespace block devices of a controller: nvmeXnY directly, or nvmeScCnY (native multipath: the block device is the
# head nvmeSnY, S = subsystem instance). Prints one block-device name per line.
controller_namespaces() {
  local c=$1 e n
  for e in "$SYS/class/nvme/$c"/nvme*; do
    [ -d "$e" ] || continue
    n=$(basename "$e")
    case "$n" in
      nvme*c*n*) printf '%s\n' "$n" | sed -E 's/^nvme([0-9]+)c[0-9]+n([0-9]+)$/nvme\1n\2/' ;;
      nvme*n*) printf '%s\n' "$n" ;;
    esac
  done | sort -u
}

mapfile -t CTRLS < <(find_controllers "$SERIAL")

print_plan() {
  echo "== trim-recovery N0 (nvme-only), read-only =="
  echo "Target: selected test drive, serial $SERIAL, found through /sys/class/nvme/*/serial (never by device name)"
  echo "Reads (nothing is written to any drive; no trim, no format, no mkfs, no mount):"
  echo "  sudo -n $NVME id-ctrl /dev/<ctrl> -o json ; sudo -n $NVME id-ctrl /dev/<ctrl> -b"
  echo "  sudo -n $NVME id-ns /dev/<ns> -o json ; -b   (every namespace of the controller)"
  echo "  sudo -n $NVME smart-log /dev/<ctrl> -o json ; -b"
  echo "  sudo -n $NVME get-feature /dev/<ctrl> -f 0x0c (APST) ; -b"
  echo "  lsblk -J -b -o NAME,KNAME,PATH,SERIAL,SIZE,FSTYPE,MOUNTPOINTS,TYPE,PKNAME ; findmnt -J ; /proc/swaps"
  echo "  /sys/block/<ns>/queue/{logical,physical}_block_size discard_* write_zeroes_max_bytes ; /sys/block/<ns>/stat ; holders"
  echo "  systemctl is-enabled fstrim.timer ; sudo -n -l ; uname -r ; $NVME version"
  echo "Writes: none to any drive; capability.json and raw/ under ~/mapio-recovery-output/<stamp>-N0/ (mode 700) in the home directory"
  echo "Duration: under 1 min"
  if [ ${#CTRLS[@]} -eq 1 ]; then
    echo "Now: controller ${CTRLS[0]} matches; namespaces: $(controller_namespaces "${CTRLS[0]}" | tr '\n' ' ')"
  else
    echo "Now: ${#CTRLS[@]} controllers have serial $SERIAL (a run refuses unless exactly one)"
  fi
}

print_plan
if [ "$EXECUTE" != 1 ] && [ -z "$FIXTURE" ]; then
  echo "Dry run only. Add --execute to run the reads (they need no gate, but not while another session uses the drive)."
  exit 0
fi
if [ ${#CTRLS[@]} -ne 1 ]; then echo "STOP: expected exactly one controller with serial $SERIAL, found ${#CTRLS[@]}" >&2; exit 2; fi
CTRL=${CTRLS[0]}
mapfile -t NSS < <(controller_namespaces "$CTRL")

STAMP=$(date -u +%Y%m%d-%H%M%S)
umask 077
if [ -n "$FIXTURE" ]; then
  BASE=${OUTARG:-$(mktemp -d)}
  OUT=$BASE/FIXTURE-$STAMP-N0
else
  mkdir -p "$HOME/mapio-recovery-output" && chmod 700 "$HOME/mapio-recovery-output" || exit 1
  OUT=$HOME/mapio-recovery-output/$STAMP-N0
fi
mkdir -m 700 "$OUT" || { echo "STOP: cannot create $OUT" >&2; exit 1; }
RAW=$OUT/raw
mkdir -m 700 "$RAW" || exit 1
exec > >(tee -a "$OUT/run.log") 2>&1
trap 'echo "interrupted; partial output in $OUT (N0 created no file on any drive)"; exit 130' INT TERM
echo "Output: $OUT"
: > "$RAW/commands.tsv"

# Runs one read and saves stdout, stderr and the exit code under raw/<name>. In fixture mode the recorded
# DIR/cmd/<name> is copied instead and nothing is run.
cap() {
  local name=$1 rc
  shift
  if [ -n "$FIXTURE" ]; then
    if [ -f "$FIXTURE/cmd/$name" ]; then cp "$FIXTURE/cmd/$name" "$RAW/$name"; else : > "$RAW/$name"; fi
    if [ -f "$FIXTURE/cmd/$name.rc" ]; then rc=$(cat "$FIXTURE/cmd/$name.rc"); elif [ -f "$FIXTURE/cmd/$name" ]; then rc=0; else rc=127; fi
    : > "$RAW/$name.err"
  else
    timeout 30 "$@" > "$RAW/$name" 2> "$RAW/$name.err"; rc=$?
  fi
  echo "$rc" > "$RAW/$name.rc"
  printf '%s\t%s\t%s\n' "$name" "$rc" "$*" >> "$RAW/commands.tsv"
  return 0
}

# sysfs values, one "scope<TAB>name<TAB>key<TAB>value" line each (python builds the JSON).
SYSF=$RAW/sysfs.tsv
: > "$SYSF"
put() { printf '%s\t%s\t%s\t%s\n' "$1" "$2" "$3" "$4" >> "$SYSF"; }
rd() { if [ -r "$1" ]; then tr '\n\t' '  ' < "$1" | sed 's/[[:space:]]*$//'; else printf '%s' '<unreadable>'; fi; }
lsdir() { if [ -d "$1" ]; then find "$1" -mindepth 1 -maxdepth 1 -printf '%f ' | sed 's/ $//'; fi; }
put ctrl "$CTRL" sysfs_path "/sys/class/nvme/$CTRL"
for k in serial model firmware_rev transport address subsysnqn state; do put ctrl "$CTRL" "$k" "$(rd "$SYS/class/nvme/$CTRL/$k")"; done
for ns in "${NSS[@]}"; do
  b="$SYS/block/$ns"
  if [ -d "$b" ]; then put ns "$ns" present yes; else put ns "$ns" present no; fi
  put ns "$ns" size_512 "$(rd "$b/size")"
  for k in logical_block_size physical_block_size discard_granularity discard_max_bytes discard_max_hw_bytes write_zeroes_max_bytes rotational; do
    put ns "$ns" "queue.$k" "$(rd "$b/queue/$k")"
  done
  put ns "$ns" stat "$(rd "$b/stat")"
  put ns "$ns" holders "$(lsdir "$b/holders")"
  for p in "$b/$ns"p*; do
    [ -d "$p" ] || continue
    pn=$(basename "$p")
    put part "$pn" parent "$ns"
    put part "$pn" holders "$(lsdir "$p/holders")"
    put part "$pn" stat "$(rd "$p/stat")"
  done
done
if [ -r "$PROC/swaps" ]; then cp "$PROC/swaps" "$RAW/proc-swaps"; else : > "$RAW/proc-swaps"; fi

S=(sudo -n "$NVME")
cap id-ctrl.json "${S[@]}" id-ctrl "/dev/$CTRL" -o json
cap id-ctrl.bin  "${S[@]}" id-ctrl "/dev/$CTRL" -b
for ns in "${NSS[@]}"; do
  cap "id-ns-$ns.json" "${S[@]}" id-ns "/dev/$ns" -o json
  cap "id-ns-$ns.bin"  "${S[@]}" id-ns "/dev/$ns" -b
done
cap smart-log.json "${S[@]}" smart-log "/dev/$CTRL" -o json
cap smart-log.bin  "${S[@]}" smart-log "/dev/$CTRL" -b
cap apst.txt "${S[@]}" get-feature "/dev/$CTRL" -f 0x0c
cap apst.bin "${S[@]}" get-feature "/dev/$CTRL" -f 0x0c -b
cap lsblk.json lsblk -J -b -o NAME,KNAME,PATH,SERIAL,SIZE,FSTYPE,MOUNTPOINTS,TYPE,PKNAME
cap findmnt.json findmnt -J
cap fstrim-timer.txt systemctl is-enabled fstrim.timer
cap sudo-l.txt sudo -n -l
cap uname.txt uname -r
cap nvme-version.txt "$NVME" version

FIXFLAG=0; [ -n "$FIXTURE" ] && FIXFLAG=1
python3 -I - "$OUT" "$SERIAL" "$CTRL" "$FIXFLAG" "$STAMP" "$RUN_NAME" "$START_TEMP_MAX_C" "$STOP_TEMP_C" <<'PY'
import base64, json, os, re, struct, sys, socket, datetime
out, serial, ctrl, fixture, stamp, run_name, start_max, stop_c = sys.argv[1:9]
raw = os.path.join(out, 'raw')

def rd(name, binary=False):
    try:
        with open(os.path.join(raw, name), 'rb') as f: b = f.read()
    except OSError: return None
    return b if binary else b.decode('utf-8', 'replace')
def rc(name):
    try: return int((rd(name + '.rc') or '').strip())
    except ValueError: return None
def jload(name):
    t = rd(name)
    if not t or rc(name) != 0: return None
    try: return json.loads(t)
    except ValueError: return None
def known(v): return {'value': v, 'reason': None}
def unknown(why): return {'value': None, 'reason': why}
def u16(b, o): return struct.unpack_from('<H', b, o)[0]
def u32(b, o): return struct.unpack_from('<I', b, o)[0]
def u64(b, o): return struct.unpack_from('<Q', b, o)[0]
def u128(b, o):
    lo, hi = struct.unpack_from('<QQ', b, o)
    return {'value': lo if hi == 0 else None, 'hex': b[o:o + 16][::-1].hex().upper()}
def kc(k): return None if not k else k - 273
def asc(b, o, n): return b[o:o + n].decode('ascii', 'replace').strip(' \x00')

# Every response is hostile: length checked, unknown kept raw, no exception escapes a decoder.
# Offsets: NVMe Base 1.4 Figures 247 (Identify Controller), 245 (Identify Namespace), 194 (log 02h).
def dec_ctrl(b):
    if not b: return {'error': 'no data'}
    if len(b) < 4096: return {'error': 'short buffer: %d bytes, Identify Controller is 4096' % len(b)}
    try:
        ver = u32(b, 80); vt = '%d.%d.%d' % (ver >> 16, (ver >> 8) & 0xFF, ver & 0xFF); oncs = u16(b, 520)
        why = 'defined in Identify CNS 06h (NVM Command Set specific, NVMe 2.0); this drive reports NVMe %s and N0 does not send CNS 06h' % vt
        return {'vid': u16(b, 0), 'sn': asc(b, 4, 20), 'mn': asc(b, 24, 40), 'fr': asc(b, 64, 8), 'ver_raw': ver, 'ver': vt,
                'oacs': u16(b, 256), 'apsta': b[265], 'wctemp_k': u16(b, 266), 'wctemp_c': kc(u16(b, 266)),
                'cctemp_k': u16(b, 268), 'cctemp_c': kc(u16(b, 268)), 'sanicap': u32(b, 328), 'nn': u32(b, 516),
                'oncs': oncs, 'dsm_supported': bool(oncs & 4), 'fna': b[524],
                'dmrl': unknown(why), 'dmrsl': unknown(why), 'dmsl': unknown(why)}
    except Exception as e: return {'error': 'decode failed: %s' % e}
def dec_ns(b):
    if not b: return {'error': 'no data'}
    if len(b) < 4096: return {'error': 'short buffer: %d bytes, Identify Namespace is 4096' % len(b)}
    try:
        nsfeat, nlbaf, flbas, dl = b[24], b[25], b[26], b[33]
        drb = dl & 7; idx = flbas & 0x0F; optperf = bool(nsfeat & 0x10)
        lba = None
        if idx <= nlbaf:
            lbads = b[128 + 4 * idx + 2]
            if 9 <= lbads < 32: lba = 1 << lbads
        npwhy = 'NSFEAT bit 4 (OPTPERF) is 0: NPDG/NPDA not reported'
        return {'nsze': u64(b, 0), 'ncap': u64(b, 8), 'nuse': u64(b, 16), 'nsfeat': nsfeat, 'thinp': bool(nsfeat & 1), 'optperf': optperf,
                'nlbaf': nlbaf, 'flbas': flbas, 'flbas_index': idx, 'lba_bytes': lba, 'dlfeat_raw': dl, 'dlfeat_drb': drb,
                'dlfeat_drb_text': {0: 'not reported (000b: zeros or FFh are both legal; check "not the pattern")', 1: 'zeros', 2: 'FFh'}.get(drb, 'reserved (%d)' % drb),
                'dlfeat_wzds': bool(dl & 8), 'dlfeat_guard_crc': bool(dl & 16),
                'npdg': known(u16(b, 68) + 1) if optperf else unknown(npwhy), 'npda': known(u16(b, 70) + 1) if optperf else unknown(npwhy),
                'nguid': b[104:120].hex().upper(), 'eui64': b[120:128].hex().upper()}
    except Exception as e: return {'error': 'decode failed: %s' % e}
def dec_smart(b):
    if not b: return {'error': 'no data'}
    if len(b) < 512: return {'error': 'short buffer: %d bytes, log 02h is 512' % len(b)}
    try:
        duw = u128(b, 48); me = u128(b, 160)
        return {'critical_warning': b[0], 'temp_k': u16(b, 1), 'temp_c': kc(u16(b, 1)), 'available_spare': b[3], 'spare_threshold': b[4],
                'percentage_used': b[5], 'duw': duw['value'], 'duw_hex': duw['hex'], 'duw_bytes': None if duw['value'] is None else duw['value'] * 512000,
                'dur': u128(b, 32)['value'], 'power_on_hours': u128(b, 128)['value'], 'unsafe_shutdowns': u128(b, 144)['value'],
                'media_errors': me['value'], 'media_errors_hex': me['hex'], 'error_log_entries': u128(b, 176)['value'],
                'wctt_min': u32(b, 192), 'cctt_min': u32(b, 196), 'sensor_c': [kc(u16(b, 200 + 2 * i)) for i in range(8)],
                'tmt1_count': u32(b, 216), 'tmt2_count': u32(b, 220), 'tmt1_time_s': u32(b, 224), 'tmt2_time_s': u32(b, 228)}
    except Exception as e: return {'error': 'decode failed: %s' % e}
def rec(name_json, name_bin, decoder):
    b = rd(name_bin, True) if rc(name_bin) == 0 else None
    return {'rc_json': rc(name_json), 'rc_bin': rc(name_bin), 'raw_b64': base64.b64encode(b).decode() if b else None,
            'stderr': (rd(name_bin + '.err') or '').strip() or None, 'nvme_cli_json': jload(name_json), 'decoded': decoder(b)}

sysf = {}
for line in (rd('sysfs.tsv') or '').splitlines():
    p = line.split('\t')
    if len(p) == 4: sysf.setdefault(p[0], {}).setdefault(p[1], {})[p[2]] = p[3]
ctrl_sys = sysf.get('ctrl', {}).get(ctrl, {})
ns_sys = sysf.get('ns', {}); part_sys = sysf.get('part', {})

lsblk = jload('lsblk.json'); findmnt = jload('findmnt.json')
def lsblk_find(name):
    def walk(nodes):
        for n in nodes or []:
            if n.get('name') == name or n.get('kname') == name: return n
            r = walk(n.get('children'))
            if r: return r
        return None
    return walk((lsblk or {}).get('blockdevices'))
def mounts_of(node):
    m = []
    def walk(n):
        for x in (n.get('mountpoints') or []):
            if x: m.append((n.get('name'), x))
        for c in n.get('children') or []: walk(c)
    if node: walk(node)
    return m
def fm_source(target):
    def walk(nodes):
        for n in nodes or []:
            if n.get('target') == target: return n.get('source')
            r = walk(n.get('children'))
            if r: return r
        return None
    return walk((findmnt or {}).get('filesystems'))
root_src = fm_source('/'); boot_src = fm_source('/boot'); efi_src = fm_source('/boot/efi')
swaps = [l.split()[0] for l in (rd('proc-swaps') or '').splitlines()[1:] if l.strip()]

STAT_NAMES = ['reads_completed', 'reads_merged', 'sectors_read', 'ms_reading', 'writes_completed', 'writes_merged', 'sectors_written',
              'ms_writing', 'ios_in_progress', 'ms_doing_io', 'weighted_ms', 'discards_completed', 'discards_merged', 'sectors_discarded',
              'ms_discarding', 'flush_completed', 'ms_flushing']
def stat(text):
    f = (text or '').split()
    d = {'raw': text, 'field_count': len(f)}
    for i, n in enumerate(STAT_NAMES):
        if i < len(f) and f[i].isdigit(): d[n] = int(f[i])
    if len(f) < 15: d['discard_fields'] = 'absent (fewer than 15 fields: no L2 discard counters on this kernel)'
    return d

ctrl_rec = rec('id-ctrl.json', 'id-ctrl.bin', dec_ctrl)
namespaces = []
for ns in sorted(ns_sys):
    s = ns_sys[ns]
    node = lsblk_find(ns)
    parts = sorted(p for p, v in part_sys.items() if v.get('parent') == ns)
    devs = ['/dev/' + ns] + ['/dev/' + p for p in parts]
    mts = mounts_of(node)
    refuse = []
    if root_src in devs: refuse.append('backs / (%s)' % root_src)
    if boot_src in devs: refuse.append('backs /boot (%s)' % boot_src)
    if efi_src in devs: refuse.append('backs /boot/efi (%s)' % efi_src)
    for sw in swaps:
        if sw in devs: refuse.append('swap on %s' % sw)
    if s.get('holders'): refuse.append('holders on %s: %s (LVM/LUKS/md/dm)' % (ns, s['holders']))
    for p in parts:
        if part_sys[p].get('holders'): refuse.append('holders on %s: %s (LVM/LUKS/md/dm)' % (p, part_sys[p]['holders']))
    if mts: refuse.append('mounted: ' + ', '.join('%s at %s' % m for m in mts) + ' (a write experiment needs the operator to choose this filesystem, method 4.5 a)')
    if node is None: refuse.append('not in lsblk output (cannot check mounts)')
    lsblk_serial = (node or {}).get('serial')
    namespaces.append({
        'name': ns, 'device': '/dev/' + ns, 'sysfs': {k: v for k, v in s.items() if k != 'stat'}, 'stat': stat(s.get('stat')),
        'lsblk_serial': lsblk_serial, 'lsblk_serial_matches': None if lsblk_serial is None else (lsblk_serial.strip() == serial),
        'lsblk': node, 'partitions': [{'name': p, 'holders': part_sys[p].get('holders'), 'stat': stat(part_sys[p].get('stat'))} for p in parts],
        'mounts': [{'device': a, 'target': b} for a, b in mts],
        'would_refuse_write_experiments': refuse,
        'identify_namespace': rec('id-ns-%s.json' % ns, 'id-ns-%s.bin' % ns, dec_ns)})

# nvme-cli prints "get-feature:0x0c (...), Current value:0x00000001": take the value after "Current value" only.
apst_txt = rd('apst.txt') or ''
m = re.search(r'Current value:\s*(0x[0-9a-fA-F]+)', apst_txt) if rc('apst.txt') == 0 else None
apst_dw0 = int(m.group(1), 16) if m else None
apst_bin = rd('apst.bin', True) if rc('apst.bin') == 0 else None

sudo_l = rd('sudo-l.txt') or ''
cap = {
    'fixture': fixture == '1', 'run_id': ('FIXTURE-' if fixture == '1' else '') + stamp + '-N0', 'run_name': run_name,
    'created_utc': datetime.datetime.now(datetime.timezone.utc).isoformat(), 'host': socket.gethostname(),
    'serial': serial, 'controller': {'name': ctrl, 'device': '/dev/' + ctrl, 'sysfs': ctrl_sys,
                                     'serial_matches': ctrl_sys.get('serial', '').strip() == serial},
    'nvme': {'identify_controller': ctrl_rec, 'smart_log_02h': rec('smart-log.json', 'smart-log.bin', dec_smart),
             'feature_0Ch_apst': {'rc': rc('apst.txt'), 'text': apst_txt.strip(), 'dw0': apst_dw0,
                                  'enabled': None if apst_dw0 is None else bool(apst_dw0 & 1),
                                  'raw_b64': base64.b64encode(apst_bin).decode() if apst_bin else None}},
    'namespaces': namespaces,
    'system': {'kernel': (rd('uname.txt') or '').strip(), 'nvme_cli': (rd('nvme-version.txt') or '').strip(),
               'fstrim_timer': {'rc': rc('fstrim-timer.txt'), 'text': (rd('fstrim-timer.txt') or '').strip()},
               'sudo_n_l': {'rc': rc('sudo-l.txt'), 'text': sudo_l, 'nvme_rule_seen': '/usr/sbin/nvme' in sudo_l,
                            'fstrim_rule_seen': 'fstrim' in sudo_l},
               'root_source': root_src, 'boot_source': boot_src, 'swaps': swaps,
               'limits_given': {'start_temp_max_c': start_max, 'stop_temp_c': stop_c}},
    'notes': ['NUSE counts as evidence only if it moves after a known fill or trim (N1); with THINP = 0 it may always equal NCAP (method 1.3)',
              'device names are not stable: N1+ must find the controller by serial again',
              'raw/commands.tsv lists every command with its exit code; raw/<name>.err holds stderr'],
}
d = ctrl_rec['decoded']
if 'error' not in d and d.get('sn') != serial:
    cap['identity_error'] = 'Identify Controller serial %r is not %s' % (d.get('sn'), serial)
with open(os.path.join(out, 'capability.json'), 'w') as f: json.dump(cap, f, indent=1)
print('capability.json written: controller %s, %d namespace(s), Identify sn %s, ver %s, ONCS DSM %s, SANICAP %s, FNA %s' % (
    ctrl, len(namespaces), d.get('sn'), d.get('ver'), d.get('dsm_supported'), d.get('sanicap'), d.get('fna')))
for n in namespaces:
    dn = n['identify_namespace']['decoded']
    print('  %s: NSZE %s NUSE %s THINP %s DLFEAT %s (%s) LBA %s; would refuse writes: %s' % (
        n['name'], dn.get('nsze'), dn.get('nuse'), dn.get('thinp'), dn.get('dlfeat_raw'), dn.get('dlfeat_drb_text'), dn.get('lba_bytes'),
        '; '.join(n['would_refuse_write_experiments']) or 'no'))
sys.exit(3 if 'identity_error' in cap else 0)
PY
st=$?
if [ $st -eq 3 ]; then echo "STOP: Identify Controller serial does not match $SERIAL (see capability.json identity_error)"; exit 2; fi
[ $st -eq 0 ] || { echo "capability.json not written (python exit $st)"; exit 1; }
echo "N0 done: $OUT"
