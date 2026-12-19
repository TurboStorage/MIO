#!/usr/bin/env bash
# DEV-ONLY install of the collector outside the .deb. Use it on a development host, never on a host where the MapIO
# .deb is installed: the package owns these paths and dpkg would not know about the copies. The script refuses when
# dpkg reports mapio installed.
# The paths are the .deb's paths (src-tauri/tauri.linux.conf.json "files"). uninstall-collector.sh removes exactly
# the paths this script installs. check-packaging.sh fails if either list stops matching the package.
# Not installed here: /usr/bin/mapio-bench (the .deb ships it).
#
# Usage (run as root): install-collector.sh /path/to/mapio-collector /path/to/mapio_collector.bpf.o [user-to-add-to-mapio]
# Only members of the "mapio" group can read file activity; add only the people who run MapIO.
set -euo pipefail
[[ ${EUID} -eq 0 ]] || { echo "Run as root." >&2; exit 1; }
# Refuse on a host where the .deb is installed (status "install ok installed" or similar).
status=$(dpkg-query -W -f='${Status}' mapio 2>/dev/null || true)
case "$status" in
  *" installed"*) echo "The MapIO .deb is installed here (dpkg status: $status). Refusing to install beside it." >&2; exit 1 ;;
esac
bin=${1:?usage: install-collector.sh /path/to/mapio-collector /path/to/mapio_collector.bpf.o [user]}
obj=${2:?usage: install-collector.sh /path/to/mapio-collector /path/to/mapio_collector.bpf.o [user]}
user=${3:-}
unit="$(dirname "$0")/../../packaging/linux/mapio-collector.service"
etc_unit=/etc/systemd/system/mapio-collector.service
[[ -x "$bin" && -f "$obj" && -f "$unit" ]] || { echo "collector binary, BPF object or unit file missing" >&2; exit 1; }
# A unit copied to /etc by an older run of this script would shadow the packaged one. Only a copy identical to the
# packaged unit is ours to remove; anything else there would shadow the unit this script installs, so refuse before
# installing anything.
if [ -e "$etc_unit" ] && ! cmp -s "$etc_unit" "$unit"; then
  echo "$etc_unit differs from the packaged unit and would shadow it. Remove or rename it, then run again." >&2
  exit 1
fi
command -v bpftrace >/dev/null || { echo "bpftrace is not installed" >&2; exit 1; }
getent group mapio >/dev/null || groupadd --system mapio
[[ -z "$user" ]] || usermod -aG mapio "$user"
install -D -m 0755 -o root -g root "$bin" /usr/libexec/mapio/mapio-collector
install -D -m 0644 -o root -g root "$obj" /usr/lib/mapio/mapio_collector.bpf.o
install -D -m 0644 -o root -g root "$unit" /lib/systemd/system/mapio-collector.service
if [ -e "$etc_unit" ] && cmp -s "$etc_unit" "$unit"; then rm -f "$etc_unit"; fi
systemctl daemon-reload
systemctl enable --now mapio-collector.service
sleep 2
systemctl is-active mapio-collector.service
ls -l /run/mapio/collector.sock
echo "Installed. Log out and in again so ${user:-the user} picks up the mapio group."
