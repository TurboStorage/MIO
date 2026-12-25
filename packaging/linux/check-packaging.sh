#!/bin/sh
# Static checks of the Linux package. No root, no systemd, no installation.
#
#   check-packaging.sh            checks the sources in this directory and the tauri bundle config
#   check-packaging.sh FILE.deb   also checks the built package: control fields, maintainer scripts, file list
#
# Exit status 0 = every check passed, 1 = at least one failed (each failure is printed).
set -u
here=$(cd "$(dirname "$0")" && pwd)
conf="$here/../../src-tauri/tauri.linux.conf.json"
fail=0
bad() { echo "FAIL: $*"; fail=1; }
# Comment lines never count: a pattern must match real configuration or code.
code() { grep -v '^[[:space:]]*#' "$1" 2>/dev/null; }
need() { # need DESCRIPTION FILE PATTERN
  code "$2" | grep -Eq -- "$3" || bad "$1 ($2 lacks /$3/)"
}
lack() { # lack DESCRIPTION FILE PATTERN
  if code "$2" | grep -Eq -- "$3"; then bad "$1 ($2 matches /$3/)"; fi
}
needf() { # needf DESCRIPTION FILE FIXED-STRING  (for text with regex metacharacters)
  code "$2" | grep -Fq -- "$3" || bad "$1 ($2 lacks '$3')"
}
arm() { # arm FILE LABEL: the lines of the case arm "LABEL)" up to its ";;" (comments excluded)
  code "$1" | awk -v l="$2" 'BEGIN { p = "^[[:space:]]*" l "\\)" } $0 ~ p { on = 1 } on { print } on && /;;/ { on = 0 }'
}

check_scripts() { # check_scripts DIR PREFIX-EXT  (postinst, prerm in DIR as postinst$ext / prerm$ext)
  d=$1; ext=$2
  for s in postinst prerm; do
    f="$d/$s$ext"
    [ -f "$f" ] || { bad "missing $f"; continue; }
    head -n1 "$f" | grep -q '^#!/bin/sh' || bad "$f must start with #!/bin/sh"
    sh -n "$f" 2>/dev/null || bad "$f has a shell syntax error"
    need "$s must stop on errors" "$f" '^set -e'
  done
  # prerm: disable only on removal, never on upgrade
  need "prerm must branch on its action argument" "$d/prerm$ext" 'case "\$1" in'
  need "prerm must disable on remove" "$d/prerm$ext" 'remove'
  lack "prerm must not mention upgrade as a disabling case" "$d/prerm$ext" '^[[:space:]]*[A-Za-z|*-]*upgrade[A-Za-z|*-]*\)'
  # prerm: the removed marker is written only by remove (not deconfigure), and purge removes it
  pr="$d/prerm$ext"
  marker_writes=$(code "$pr" | grep -cF ': > /var/lib/mapio/removed')
  [ "$marker_writes" = 1 ] || bad "prerm must write the removed marker exactly once ($pr has $marker_writes)"
  arm "$pr" remove | grep -Fq ': > /var/lib/mapio/removed' || bad "prerm must write the removed marker in its remove arm ($pr)"
  arm "$pr" purge | grep -Fq 'rm -f /var/lib/mapio/removed' || bad "prerm must remove the removed marker on purge ($pr)"
  # postinst: restart on upgrade, enable on first install, create the group
  need "postinst must create the mapio group" "$d/postinst$ext" 'groupadd --system mapio'
  need "postinst must restart the service on upgrade" "$d/postinst$ext" 'try-restart|restart'
  need "postinst must enable the service on first install" "$d/postinst$ext" 'enable --now'
}

check_postrm() { # check_postrm DIR PREFIX-EXT  (postrm in DIR as postrm$ext). A config-files package is purged with postrm only.
  f="$1/postrm$2"
  [ -f "$f" ] || { bad "missing $f"; return; }
  head -n1 "$f" | grep -q '^#!/bin/sh' || bad "$f must start with #!/bin/sh"
  sh -n "$f" 2>/dev/null || bad "$f has a shell syntax error"
  need "postrm must stop on errors" "$f" '^set -e'
  need "postrm must branch on its action argument" "$f" 'case "\$1" in'
  # Only purge acts: the case has a purge arm and an empty default arm, nothing else.
  labels=$(code "$f" | grep -E '^[[:space:]]*[A-Za-z|*-]+\)' | sed 's/[[:space:]]//g' | tr '\n' ' ')
  [ "$labels" = "remove) purge) *) " ] || bad "postrm must act only on remove and purge (case labels: '$labels' in $f)"
  need "postrm must remove the owner drop-in on remove and purge" "$f" 'rm -f /etc/systemd/system/mapio-collector.service.d/owner.conf'
  need "postrm must reload systemd after removing the owner drop-in" "$f" 'systemctl daemon-reload'
  arm "$f" purge | grep -Fq 'rm -f /var/lib/mapio/removed' || bad "postrm must remove the removed marker on purge ($f)"
  arm "$f" purge | grep -Eq '^[[:space:]]*rmdir --ignore-fail-on-non-empty /var/lib/mapio( \|\| true)?[[:space:]]*$' \
    || bad "postrm must rmdir /var/lib/mapio on purge, with --ignore-fail-on-non-empty ($f)"
  # Every rm, rmdir, unlink or find is one of those two lines, so nothing else is removed (no -r, no globs).
  bad_rm=$(code "$f" | grep -E '(^|[[:space:];|&])(rm|rmdir|unlink|find)([[:space:]]|$)' \
    | grep -vE '^[[:space:]]*(rm -f /etc/systemd/system/mapio-collector.service.d/owner.conf|rm -f /var/lib/mapio/removed|rmdir --ignore-fail-on-non-empty /var/lib/mapio( \|\| true)?)[[:space:]]*$')
  [ -z "$bad_rm" ] || bad "postrm may remove only the marker and the directory ($f: $bad_rm)"
  # Every absolute path in the script is the marker or the directory, never anything else.
  for p in $(code "$f" | grep -Eo '/[A-Za-z0-9_./-]+' | sort -u); do
    case $p in
      /var/lib/mapio|/var/lib/mapio/removed) ;;
      /etc/systemd/system/mapio-collector.service.d/owner.conf) ;;
      /dev/null) ;;
      *) bad "postrm names a path outside /var/lib/mapio: $p ($f)" ;;
    esac
  done
}

# 1. sources
check_scripts "$here" ".sh"
check_postrm "$here" ".sh"
# postinst writes the owner drop-in from the installing user's uid; root is refused.
need "postinst must take the owner uid from SUDO_UID or PKEXEC_UID" "$here/postinst.sh" 'SUDO_UID.*PKEXEC_UID'
need "postinst must write the owner drop-in with CAP_KILL and --owner-uid" "$here/postinst.sh" 'CAP_KILL'
need "postinst must refuse uid 0 for the owner drop-in" "$here/postinst.sh" '\|0\)'
need "postinst must record the owner name with --owner-name" "$here/postinst.sh" '--owner-name \$owner_name'
need "postinst must write the drop-in only for an admin group member (id -nG)" "$here/postinst.sh" 'id -nG'
need "postinst must name the admin groups sudo, wheel and admin" "$here/postinst.sh" 'sudo\|wheel\|admin'
need "postinst must not rewrite an existing owner drop-in" "$here/postinst.sh" 'if \[ -e "\$owner_dropin" \]'
# postrm is wired into the bundle the same way as postinst and prerm (Tauri DebConfig postRemoveScript).
need "bundle must wire postrm.sh as postRemoveScript" "$conf" '"postRemoveScript"[[:space:]]*:[[:space:]]*"\.\./packaging/linux/postrm\.sh"'
unit="$here/mapio-collector.service"
need "unit must bound capabilities" "$unit" '^CapabilityBoundingSet=CAP_BPF'
lack "unit must not grant CAP_SYS_ADMIN by default" "$unit" '^CapabilityBoundingSet=.*CAP_SYS_ADMIN'
need "unit must keep NoNewPrivileges" "$unit" '^NoNewPrivileges=yes'
need "unit must keep a read-only file system" "$unit" '^ProtectSystem=strict'
lack "postinst must not make /var/lib/mapio group- or world-writable (root reads it)" "$here/postinst.sh" '(chmod|install|mkdir).*(g\+w|o\+w|-m *[0-7]?[0-7][2367][0-7]|-m *[0-7]?[0-7][0-7][2367]).*/var/lib/mapio'
need "unit must make the spill folder writable" "$unit" '^StateDirectory=mapio/collector-spill$'
need "unit spill folder must be 0700" "$unit" '^StateDirectoryMode=0700$'
need "unit socket dir must be 0750" "$unit" '^RuntimeDirectoryMode=0750'
lack "unit socket dir must not be 0755" "$unit" '^RuntimeDirectoryMode=0755'
need "unit must run as the mapio group" "$unit" '^Group=mapio'
need "unit must not restart on a refused tracer" "$unit" '^RestartPreventExitStatus=78'
[ -f "$conf" ] || bad "missing $conf"
need "bundle must list mapio-bench" "$conf" '"/usr/bin/mapio-bench"'
need "bundle must list mapio-collector" "$conf" '"/usr/libexec/mapio/mapio-collector"'
need "bundle must list the unit" "$conf" 'mapio-collector.service'
need "bundle must depend on bpftrace" "$conf" '"bpftrace"'
need "bundle must depend on libbpf1 (the collector loads libbpf.so.1)" "$conf" '"libbpf1"'
# The CO-RE object lives where linux_collector_core::CORE_BPF_OBJ_ALLOWLIST looks first.
need "bundle must ship the CO-RE object" "$conf" '"/usr/lib/mapio/mapio_collector.bpf.o"'
need "the allowlist in linux_collector_core.rs must name the shipped object path" "$here/../../src-tauri/src/linux_collector_core.rs" '"/usr/lib/mapio/mapio_collector.bpf.o"'

# Licence and notices. Tauri replaces an array in a platform config instead of merging it (RFC 7396), so the Linux
# resources list must name both files itself, and an emptied list is a failure.
win="$here/../../src-tauri/tauri.windows.conf.json"
need "linux bundle must ship LICENSE in resources" "$conf" '"\.\./LICENSE"'
need "linux bundle must ship THIRD_PARTY_NOTICES.md in resources" "$conf" '"\.\./THIRD_PARTY_NOTICES\.md"'
need "linux bundle must ship the LGPL-2.1 text in resources" "$conf" '"\.\./LICENSE-LGPL-2\.1\.txt"'
lack "linux bundle resources must not be emptied (an array replaces the base list)" "$conf" '"resources"[[:space:]]*:[[:space:]]*\[[[:space:]]*\]'
need "windows bundle must re-list LICENSE (its resources array replaces the base list)" "$win" '"\.\./LICENSE"'
need "windows bundle must re-list THIRD_PARTY_NOTICES.md" "$win" '"\.\./THIRD_PARTY_NOTICES\.md"'
need "windows bundle must re-list the LGPL-2.1 text" "$win" '"\.\./LICENSE-LGPL-2\.1\.txt"'

# Linux host display mode: a user unit and an autostart entry, both shipped and both off by default.
svc="$here/mapio-display.service"
desk="$here/mapio-display.desktop"
[ -f "$svc" ] || bad "missing $svc"
[ -f "$desk" ] || bad "missing $desk"
need "display unit must set MAPIO_DISPLAY_MODE=1" "$svc" '^Environment=MAPIO_DISPLAY_MODE=1$'
need "display unit must start /usr/bin/mapio" "$svc" '^ExecStart=/usr/bin/mapio$'
need "display unit must be wanted by the graphical session, not boot" "$svc" '^WantedBy=graphical-session.target$'
lack "display unit must not be wanted by multi-user.target" "$svc" '^WantedBy=multi-user'
need "autostart entry must ship disabled (Hidden=true)" "$desk" '^Hidden=true$'
need "autostart entry must set MAPIO_DISPLAY_MODE=1" "$desk" '^Exec=env MAPIO_DISPLAY_MODE=1 /usr/bin/mapio$'
need "bundle must ship the display unit (user unit dir)" "$conf" '"/usr/lib/systemd/user/mapio-display.service"'
need "bundle must ship the autostart entry" "$conf" '"/usr/share/mapio/autostart/mapio-display.desktop"'
lack "postinst must not enable the display unit" "$here/postinst.sh" 'mapio-display'
lack "prerm must not touch the display unit" "$here/prerm.sh" 'mapio-display'
need "the app must read MAPIO_DISPLAY_MODE (the name the unit sets)" "$here/../../src-tauri/src/linux_gui.rs" 'MAPIO_DISPLAY_MODE'

# Dev install scripts must use the .deb's paths. install lines name what is installed, rm -f lines what is removed.
inst="$here/../../scripts/linux/install-collector.sh"
uninst="$here/../../scripts/linux/uninstall-collector.sh"
pkg_paths() { # absolute destination paths of the Linux bundle's deb files
  code "$conf" | grep -Eo '"/[^"]+"[[:space:]]*:[[:space:]]*"\.\./' | grep -Eo '^"/[^"]+"' | tr -d '"' | sort -u
}
pkg_collector=$(pkg_paths | grep -E 'mapio-collector|mapio_collector' | sort -u)
inst_paths=$(code "$inst" | grep -E '^[[:space:]]*install ' | grep -Eo '/[A-Za-z0-9_./-]+' | sort -u)
rm_paths=$(code "$uninst" | grep -E '^[[:space:]]*rm -f ' | grep -Eo '/[A-Za-z0-9_./-]+' | grep -v '^/etc/systemd/system/mapio-collector.service$' | sort -u)
[ -n "$pkg_collector" ] || bad "the bundle lists no collector files"
[ "$inst_paths" = "$pkg_collector" ] || bad "install-collector.sh installs paths that differ from the .deb's collector files"
[ "$rm_paths" = "$pkg_collector" ] || bad "uninstall-collector.sh removes paths that differ from the .deb's collector files"
lack "install-collector.sh must not install under /etc" "$inst" '^[[:space:]]*install .*/etc/'
grep -q 'DEV-ONLY' "$inst" || bad "install-collector.sh must say DEV-ONLY in its header"
grep -q 'DEV-ONLY' "$uninst" || bad "uninstall-collector.sh must say DEV-ONLY in its header"
for s in "$inst" "$uninst"; do
  n=$(basename "$s")
  # Refuse when the .deb is installed, before anything is changed.
  needf "$n must read the dpkg status of mapio" "$s" "dpkg-query -W -f='\${Status}' mapio"
  needf "$n must refuse when dpkg reports mapio installed" "$s" '*" installed"*)'
  refuse_at=$(code "$s" | grep -nF 'dpkg-query -W' | head -n1 | cut -d: -f1)
  first_change=$(code "$s" | grep -nE '^[[:space:]]*(install |rm |systemctl |usermod |groupadd |cmp )' | head -n1 | cut -d: -f1)
  if [ -z "$refuse_at" ] || [ -z "$first_change" ] || [ "$refuse_at" -ge "$first_change" ]; then
    bad "$n must run its dpkg refusal before it changes anything"
  fi
  # The /etc copy is removed only when it is identical to the packaged unit.
  needf "$n must compare the /etc unit with the packaged unit" "$s" 'cmp -s "$etc_unit" "$unit"'
  lack "$n must not remove the /etc unit unconditionally" "$s" '^[[:space:]]*rm -f /etc/systemd/system/mapio-collector.service'
done

# Release scripts: the newest match across all roots, the version in the name, quoted file names.
rel="$here/../../scripts/release.sh"
ps="$here/../../scripts/release.ps1"
[ -f "$rel" ] || bad "missing $rel"
[ -f "$ps" ] || bad "missing $ps"
need "release.sh must refuse a file name that lacks the tauri.conf version" "$rel" '\*"\$version"\*\)'
need "release.ps1 must refuse a file name that lacks the tauri.conf version" "$ps" '-notlike "\*\$version\*"'
need "release.sh must sort the matches of all roots together" "$rel" 'ls -t -- "\$@"'
need "release.ps1 must sort the matches of all roots together" "$ps" 'Sort-Object LastWriteTime -Descending \| Select-Object -First 1'
lack "release.sh must not return the first root's match" "$rel" 'done \| head -n1'
lack "release.ps1 must not sort each root's listing on its own" "$ps" 'Get-ChildItem.*Sort-Object'
lack "release.sh must not expand \$names unquoted" "$rel" '\$names'

# 2. a built package
if [ $# -ge 1 ]; then
  deb=$1
  command -v dpkg-deb >/dev/null 2>&1 || { bad "dpkg-deb not found; cannot inspect $deb"; exit 1; }
  tmp=$(mktemp -d) || exit 1
  trap 'rm -rf "$tmp"' EXIT
  dpkg-deb -e "$deb" "$tmp/ctl" || bad "cannot read control data of $deb"
  need "package must depend on bpftrace" "$tmp/ctl/control" '^Depends:.*bpftrace'
  need "package must name a maintainer with an address" "$tmp/ctl/control" '^Maintainer: .+ <[^<> ]+@[^<> ]+>$'
  lack "package must have a long description" "$tmp/ctl/control" '^ \(none\)$'
  need "package description must name the benchmark" "$tmp/ctl/control" '^Description: .*benchmark'
  check_scripts "$tmp/ctl" ""
  check_postrm "$tmp/ctl" ""
  dpkg-deb -c "$deb" > "$tmp/files" || bad "cannot list $deb"
  need "package must depend on libbpf1" "$tmp/ctl/control" '^Depends:.*libbpf1'
  for p in usr/libexec/mapio/mapio-collector usr/lib/mapio/mapio_collector.bpf.o usr/bin/mapio-bench lib/systemd/system/mapio-collector.service; do
    grep -q "[ .]/*$p\$" "$tmp/files" || bad "package lacks $p"
  done
  dpkg-deb --fsys-tarfile "$deb" | tar -xO ./lib/systemd/system/mapio-collector.service > "$tmp/unit" 2>/dev/null || \
    dpkg-deb --fsys-tarfile "$deb" | tar -xO lib/systemd/system/mapio-collector.service > "$tmp/unit" 2>/dev/null || bad "cannot extract the unit from $deb"
  # The shipped object must be a BPF ELF (class 64, little endian, machine 247 = EM_BPF), not an empty placeholder.
  dpkg-deb --fsys-tarfile "$deb" | tar -xO ./usr/lib/mapio/mapio_collector.bpf.o > "$tmp/bpf.o" 2>/dev/null ||     dpkg-deb --fsys-tarfile "$deb" | tar -xO usr/lib/mapio/mapio_collector.bpf.o > "$tmp/bpf.o" 2>/dev/null || bad "cannot extract the CO-RE object from $deb"
  [ "$(head -c4 "$tmp/bpf.o" | od -An -c | tr -d ' ')" = '177ELF' ] || bad "the CO-RE object in $deb is not an ELF file"
  [ "$(od -An -tu2 -j18 -N2 "$tmp/bpf.o" | tr -d ' ')" = '247' ] || bad "the CO-RE object in $deb is not a BPF program (e_machine != 247)"
  cmp -s "$tmp/unit" "$unit" || bad "the unit inside $deb differs from $unit"
  # Licence, notices and the Linux host display files.
  grep -q 'LICENSE$' "$tmp/files" || bad "package lacks LICENSE"
  grep -q 'THIRD_PARTY_NOTICES\.md$' "$tmp/files" || bad "package lacks THIRD_PARTY_NOTICES.md"
  grep -q 'LICENSE-LGPL-2\.1\.txt$' "$tmp/files" || bad "package lacks LICENSE-LGPL-2.1.txt"
  for p in usr/lib/systemd/user/mapio-display.service usr/share/mapio/autostart/mapio-display.desktop; do
    grep -q "[ .]/*$p\$" "$tmp/files" || bad "package lacks $p"
  done
  for src in "$here/mapio-display.service:usr/lib/systemd/user/mapio-display.service" \
             "$here/mapio-display.desktop:usr/share/mapio/autostart/mapio-display.desktop"; do
    f=${src%%:*}; member=${src#*:}
    dpkg-deb --fsys-tarfile "$deb" | tar -xO "./$member" > "$tmp/member" 2>/dev/null || \
      dpkg-deb --fsys-tarfile "$deb" | tar -xO "$member" > "$tmp/member" 2>/dev/null || bad "cannot extract $member from $deb"
    cmp -s "$tmp/member" "$f" || bad "$member inside $deb differs from $f"
  done
  # The display unit and autostart entry are installed, not enabled: the maintainer scripts never mention them.
  for s in postinst prerm; do
    if [ -f "$tmp/ctl/$s" ] && grep -q 'mapio-display' "$tmp/ctl/$s"; then bad "$s in $deb mentions the display unit"; fi
  done
fi

[ $fail -eq 0 ] && echo "packaging checks passed"
exit $fail
