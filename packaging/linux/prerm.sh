#!/bin/sh
# dpkg calls this as `prerm remove` (package removal), `prerm purge`, `prerm deconfigure`, `prerm upgrade NEWVERSION`
# (the old package's prerm during an upgrade), or `prerm failed-upgrade`. Only a real removal, purge or deconfigure may
# disable the service: on upgrade the unit must stay enabled, and postinst of the new version restarts it.
# The removed marker is written only by `remove`; `purge` deletes it.
set -e
stop_service() {
  if command -v systemctl >/dev/null 2>&1 && [ -d /run/systemd/system ]; then
    systemctl disable --now mapio-collector.service || true
  fi
}
case "$1" in
  remove)
    stop_service
    # Remember that removal (not an administrator) turned the service off, so a reinstall turns it back on.
    if mkdir -p /var/lib/mapio 2>/dev/null; then : > /var/lib/mapio/removed || true
    fi
    ;;
  purge)
    stop_service
    rm -f /var/lib/mapio/removed
    ;;
  deconfigure)
    stop_service
    ;;
  *)
    ;;
esac
exit 0
