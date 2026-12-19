#!/usr/bin/env bash
# DEV-ONLY removal of what install-collector.sh installs, and nothing else. Run as root. Refuses when dpkg reports the
# MapIO .deb installed.
# Removes: /lib/systemd/system/mapio-collector.service, /usr/libexec/mapio/mapio-collector,
# /usr/lib/mapio/mapio_collector.bpf.o, and the /etc/systemd/system/mapio-collector.service copy an older run left,
# but only when that copy is identical to the packaged unit. A different file there is left in place with a warning.
# Leaves: the mapio group, /var/lib/mapio, /usr/bin/mapio-bench.
set -euo pipefail
[[ ${EUID} -eq 0 ]] || { echo "Run as root." >&2; exit 1; }
# Refuse on a host where the .deb is installed (status "install ok installed" or similar).
status=$(dpkg-query -W -f='${Status}' mapio 2>/dev/null || true)
case "$status" in
  *" installed"*) echo "The MapIO .deb is installed here (dpkg status: $status). Refusing to remove the dev copies." >&2; exit 1 ;;
esac
unit="$(dirname "$0")/../../packaging/linux/mapio-collector.service"
etc_unit=/etc/systemd/system/mapio-collector.service
systemctl disable --now mapio-collector.service 2>/dev/null || true
rm -f /lib/systemd/system/mapio-collector.service
rm -f /usr/libexec/mapio/mapio-collector
rm -f /usr/lib/mapio/mapio_collector.bpf.o
if [ -e "$etc_unit" ]; then
  if cmp -s "$etc_unit" "$unit"; then rm -f "$etc_unit"; else echo "Leaving $etc_unit: it differs from the packaged unit." >&2; fi
fi
rmdir /usr/libexec/mapio 2>/dev/null || true
rmdir /usr/lib/mapio 2>/dev/null || true
systemctl daemon-reload
echo "Removed."
