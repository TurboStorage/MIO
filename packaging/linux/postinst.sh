#!/bin/sh
# dpkg calls this as `postinst configure [OLDVERSION]`; OLDVERSION is empty on a first install and set on an upgrade.
set -e
owner_dropin=/etc/systemd/system/mapio-collector.service.d/owner.conf
case "$1" in
  configure)
    getent group mapio >/dev/null || groupadd --system mapio
    # The owner drop-in lets one desktop user end other users' processes through the collector, which is a
    # root-equivalent grant, so it is written only for a user who is already in an admin group (sudo, wheel or admin).
    # The uid comes from sudo or pkexec. Root (0), an empty or non-numeric value, an unknown uid, or a user outside
    # those groups means no drop-in: the collector then refuses every cross-user kill. An existing owner.conf is never
    # rewritten (an upgrade keeps the owner it was installed for), and the collector re-checks the name and the group
    # at every start.
    owner_uid=""
    for candidate in "${SUDO_UID:-}" "${PKEXEC_UID:-}"; do
      case "$candidate" in
        ''|*[!0-9]*|0) ;;
        *) owner_uid=$candidate; break ;;
      esac
    done
    owner_name=""
    if [ -n "$owner_uid" ]; then
      owner_name=$(getent passwd "$owner_uid" | cut -d: -f1 || true)
    fi
    admin_member=no
    if [ -n "$owner_name" ]; then
      for group in $(id -nG "$owner_name" 2>/dev/null || true); do
        case "$group" in
          sudo|wheel|admin) admin_member=yes ;;
        esac
      done
    fi
    if [ -e "$owner_dropin" ]; then
      : # Keep the existing owner; never rewrite it on upgrade.
    elif [ "$admin_member" = yes ]; then
      mkdir -p /etc/systemd/system/mapio-collector.service.d
      printf '%s\n' \
        '# Written by the MapIO package for the admin user who installed it. postrm removes this file.' \
        '[Service]' \
        'ExecStart=' \
        "ExecStart=/usr/libexec/mapio/mapio-collector --socket /run/mapio/collector.sock --group mapio --owner-uid $owner_uid --owner-name $owner_name" \
        'CapabilityBoundingSet=CAP_BPF CAP_PERFMON CAP_SYS_RESOURCE CAP_SYS_PTRACE CAP_DAC_READ_SEARCH CAP_KILL' \
        > "$owner_dropin"
    fi
    if command -v systemctl >/dev/null 2>&1 && [ -d /run/systemd/system ]; then
      systemctl daemon-reload || true
      if [ -z "$2" ] || [ -e /var/lib/mapio/removed ]; then
        # First install, or a reinstall after `remove` (prerm disabled the service and left a marker): enable and start.
        systemctl enable --now mapio-collector.service || true
        rm -f /var/lib/mapio/removed
      else
        # Upgrade: the new binary and unit take effect now; try-restart leaves a service that was stopped or
        # disabled on purpose alone.
        systemctl try-restart mapio-collector.service || true
      fi
    fi
    echo "MapIO: add each person who runs it to the mapio group (usermod -aG mapio NAME), then log out and in."
    ;;
  *)
    ;;
esac
exit 0
