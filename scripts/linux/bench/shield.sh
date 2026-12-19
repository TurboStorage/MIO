#!/bin/bash
# Launcher (root). Moves system.slice, user.slice and init.scope to the E-cores, runs the selected script as the
# bench user (the account that ran sudo, or MAPIO_BENCH_USER) on the P-cores, and restores the previous CPU masks and governors on exit (also on failure).
set -u

P_CPUS=${MAPIO_BENCH_P_CPUS:-}
E_CPUS=${MAPIO_BENCH_E_CPUS:-}
if [ -z "$P_CPUS" ] || [ -z "$E_CPUS" ]; then
  echo "usage: MAPIO_BENCH_P_CPUS=<online cpu list> MAPIO_BENCH_E_CPUS=<online cpu list> shield.sh /path/to/script" >&2
  exit 2
fi

# Accept comma-separated CPU IDs and check against this process's online/allowed CPU set before changing host state.
python3 - "$P_CPUS" "$E_CPUS" <<'PY'
import os, re, sys
sets = []
online = os.sched_getaffinity(0)
for label, value in zip(("P", "E"), sys.argv[1:]):
    if not re.fullmatch(r"[0-9]+(?:,[0-9]+)*", value):
        raise SystemExit(f"refusing: {label}-core CPU list must be comma-separated numeric IDs")
    cpus = [int(part) for part in value.split(",")]
    if len(cpus) != len(set(cpus)) or not set(cpus) <= online:
        raise SystemExit(f"refusing: {label}-core list contains duplicate or offline/unavailable CPUs")
    sets.append(set(cpus))
if not sets[0] or not sets[1] or sets[0] & sets[1]:
    raise SystemExit("refusing: P-core and E-core CPU lists must be non-empty and disjoint")
PY
if [ "$?" -ne 0 ]; then exit 2; fi

# The bench user: MAPIO_BENCH_USER if set, else the account that ran sudo (SUDO_USER), else the current user.
# Root is refused, because the benchmark script must not run as root.
BENCH_USER=${MAPIO_BENCH_USER:-${SUDO_USER:-$(id -un)}}
BENCH_HOME=$(getent passwd "$BENCH_USER" | cut -d: -f6)
if [ "$BENCH_USER" = root ] || [ -z "$BENCH_HOME" ]; then
  echo "refusing: run this through sudo as the bench user, or set MAPIO_BENCH_USER to a non-root account" >&2; exit 2
fi
BENCH_GROUP=$(id -gn "$BENCH_USER") || exit 2

# Validate the script before touching CPU policy. The root launcher never runs a replaceable or shared-temp file.
script=$(realpath "${1:?usage: shield.sh /path/to/script}") || exit 2
case "$script" in /tmp/*|/var/tmp/*|/dev/shm/*) echo "refusing a script under a shared temp path" >&2; exit 2;; esac
owner=$(stat -c %U "$script") || exit 2
{ [ "$owner" = "$BENCH_USER" ] || [ "$owner" = root ]; } && [[ $(( 0$(stat -c %a "$script") & 022 )) -eq 0 ]] || { echo "script must be owned by $BENCH_USER/root and not group/world writable" >&2; exit 2; }

declare -A PREVIOUS_GOVERNOR=()
declare -A PREVIOUS_ALLOWED_CPUS=()
for c in ${P_CPUS//,/ }; do
  governor=/sys/devices/system/cpu/cpu$c/cpufreq/scaling_governor
  [ -r "$governor" ] && [ -w "$governor" ] || { echo "refusing: cannot read and restore governor for CPU $c" >&2; exit 2; }
  PREVIOUS_GOVERNOR[$c]=$(cat "$governor")
done
for u in system.slice user.slice init.scope; do
  PREVIOUS_ALLOWED_CPUS[$u]=$(systemctl show -p AllowedCPUs --value "$u") || { echo "refusing: cannot read AllowedCPUs for $u" >&2; exit 2; }
done

restore() {
  for c in "${!PREVIOUS_GOVERNOR[@]}"; do
    governor=/sys/devices/system/cpu/cpu$c/cpufreq/scaling_governor
    printf '%s\n' "${PREVIOUS_GOVERNOR[$c]}" > "$governor" || echo "could not restore CPU $c governor" >&2
  done
  for u in system.slice user.slice init.scope; do
    systemctl set-property --runtime "$u" "AllowedCPUs=${PREVIOUS_ALLOWED_CPUS[$u]}" || echo "could not restore $u AllowedCPUs" >&2
  done
}
trap restore EXIT

for c in ${P_CPUS//,/ }; do echo performance > "/sys/devices/system/cpu/cpu$c/cpufreq/scaling_governor" || exit 1; done
for u in system.slice user.slice init.scope; do systemctl set-property --runtime "$u" "AllowedCPUs=$E_CPUS" || exit 1; done
sleep 3
systemd-run --quiet --wait --collect --uid="$BENCH_USER" --gid="$BENCH_GROUP" --slice=bench.slice -p "AllowedCPUs=$P_CPUS" -E HOME="$BENCH_HOME" -E "MAPIO_BENCH_CPU_LIST=$P_CPUS" "$script"
