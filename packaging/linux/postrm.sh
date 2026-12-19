#!/bin/sh
# dpkg calls this as `postrm remove`, `postrm purge`, `postrm upgrade`, `postrm failed-upgrade` or `postrm abort-*`.
# remove and purge delete the owner drop-in that postinst wrote (and nothing else of that kind) and reload systemd.
# A package that was removed but kept its config sits in config-files state; purging it runs `postrm purge` only,
# never `prerm purge`. The removed marker that prerm writes on `remove` would survive that purge, so purge deletes it
# too. The directory /var/lib/mapio goes only if it is empty.
set -e
case "$1" in
  remove)
    rm -f /etc/systemd/system/mapio-collector.service.d/owner.conf
    if command -v systemctl >/dev/null 2>&1; then systemctl daemon-reload || true; fi
    ;;
  purge)
    rm -f /etc/systemd/system/mapio-collector.service.d/owner.conf
    if command -v systemctl >/dev/null 2>&1; then systemctl daemon-reload || true; fi
    rm -f /var/lib/mapio/removed
    rmdir --ignore-fail-on-non-empty /var/lib/mapio || true
    ;;
  *)
    ;;
esac
exit 0
