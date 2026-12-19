# MapIO Linux collector: packaging notes

The collector (`mapio-collector`) is a small root helper that traces read and write syscalls and streams file activity to
the MapIO desktop over a unix socket. This directory holds its systemd unit, the package maintainer scripts, and
`check-packaging.sh`, which checks them without installing anything.

## Sources and `--source auto`

`--source auto` (the unit's default) tries, in order:

1. `core`: CO-RE eBPF with byte counts (needs the packaged BPF object and `libbpf.so.1`).
2. `bpftrace`: only from `/usr/bin/bpftrace` or `/usr/sbin/bpftrace`, owned by root and not group- or world-writable.
   The binary must also attach: the collector starts it once at startup and waits for its own read and write to show.
   A trusted binary that does not attach is refused and the next source is tried.
3. `fanotify`: file activity without byte counts. Needs `CAP_SYS_ADMIN` and kernel support.

The CO-RE object is shipped as `/usr/lib/mapio/mapio_collector.bpf.o` and the package depends on `libbpf1`. The helper
loads the object as root, so it refuses one that is not owned by root, is writable by group or others, or sits in such
a directory (`/tmp` is not searched). `scripts/linux/build-collector-package.sh` builds the object, the binaries and the
`.deb` on a Linux host with clang and bpftool. `scripts/linux/collector-verify.py` drives a known workload on tmpfs and
`$HOME` and prints, per event category, what the collector delivered.

The collector logs one line naming the source it runs and the refusals before it, for example
`mapio-collector: source fanotify (no byte counts); refused core: ...; bpftrace: ...`. Read it with
`journalctl -u mapio-collector`. When every source is refused the helper exits with status 78, which the unit lists in
`RestartPreventExitStatus`, so systemd does not restart it in a loop.

An explicit `--source core|bpftrace|fanotify` never falls back; it refuses and exits if that source is unavailable.

## Who can use the collector

The socket is `root:mapio` with mode 0660. Members of the `mapio` group can see the file paths from every user's I/O on
this host, because the collector reports activity system-wide. Add only trusted users to `mapio`.

## Optional: fanotify on hosts without working eBPF or bpftrace

Use this only on a host where the `core` and `bpftrace` sources cannot run, for example a kernel older than 5.8 with no
usable bpftrace setup. It widens the helper's privileges: `CAP_SYS_ADMIN` lets it do far more than the default unit
allows. The default unit does not grant it, and `check-packaging.sh` keeps it out of the packaged unit.

It also changes what is reported: fanotify sends no byte counts, so the MapIO view loses byte totals on this host.
Pick `--source fanotify` only when you want that trade.

Create `/etc/systemd/system/mapio-collector.service.d/fanotify.conf`:

```ini
# Optional drop-in. Widens the collector's privileges: CAP_SYS_ADMIN is needed by fanotify (and by eBPF on kernels
# older than 5.8). Only for hosts without working eBPF/bpftrace. Remove this file to return to the packaged unit.
[Service]
# An empty ExecStart= clears the packaged command line before the new one is set.
ExecStart=
ExecStart=/usr/libexec/mapio/mapio-collector --socket /run/mapio/collector.sock --group mapio --source fanotify
# Lists the whole packaged set plus CAP_SYS_ADMIN. Assigning the list again keeps this file independent of how the
# packaged list is combined by systemd. AmbientCapabilities is not needed: the unit runs as User=root.
CapabilityBoundingSet=CAP_SYS_ADMIN CAP_BPF CAP_PERFMON CAP_SYS_RESOURCE CAP_SYS_PTRACE CAP_DAC_READ_SEARCH
```

Apply and check:

```sh
sudo systemctl daemon-reload
sudo systemctl restart mapio-collector
journalctl -u mapio-collector -n 20    # expect: source fanotify (no byte counts)
```

To return to the packaged behaviour, delete the drop-in, run `daemon-reload`, and restart the service.

## Ending another user's process (optional)

By default the collector ends no process for any user, and the desktop ends only its own user's processes. To let the desktop user end processes of other users through the collector, add a drop-in that names that user's numeric uid (`id -u`) and login name, and adds `CAP_KILL`, which signaling another user's process needs. The package writes this file when it is installed through sudo or pkexec, but only for a user who is already in an admin group (`sudo`, `wheel` or `admin`), and it never rewrites an existing file on upgrade. postrm removes it on remove or purge. Otherwise, or for another user, create it by hand. The collector checks at every start that the uid still has that name and is still in an admin group; if not, it refuses every kill and logs the reason. It also refuses targets owned by root or by system accounts (uid below `UID_MIN` in `/etc/login.defs`, default 1000) and systemd service processes, whatever the drop-in says. It widens what the root helper can do, so add it only on a host where that desktop user may end any process.

Create `/etc/systemd/system/mapio-collector.service.d/owner.conf` (replace `1000` with the uid and `alice` with the login name):

```ini
# Optional drop-in. Lets uid 1000 (alice) end processes of other users through the collector. Without it every kill request is refused.
[Service]
ExecStart=
ExecStart=/usr/libexec/mapio/mapio-collector --socket /run/mapio/collector.sock --group mapio --owner-uid 1000 --owner-name alice
CapabilityBoundingSet=CAP_BPF CAP_PERFMON CAP_SYS_RESOURCE CAP_SYS_PTRACE CAP_DAC_READ_SEARCH CAP_KILL
```

Apply it with `sudo systemctl daemon-reload` and `sudo systemctl restart mapio-collector`. Delete the file and repeat to return to the packaged behaviour.

## Maintainer scripts

The `.deb` wires three scripts through `src-tauri/tauri.linux.conf.json` (`postInstallScript`, `preRemoveScript`,
`postRemoveScript`). `prerm.sh` disables the service on `remove`, `purge` and `deconfigure` and writes
`/var/lib/mapio/removed` on `remove` only. `postrm.sh` deletes that marker on `purge` and removes `/var/lib/mapio` if it
is empty. A removed package keeps its config, so `apt purge` after `apt remove` runs `postrm purge` alone: that is why the
marker is removed there and not in `prerm`. `check-packaging.sh` checks all three.

## Dev install (not the package)

`scripts/linux/install-collector.sh` and `uninstall-collector.sh` are for a development host only. They install the
collector, its BPF object and the unit to the same paths the `.deb` uses (`/usr/libexec/mapio/mapio-collector`,
`/usr/lib/mapio/mapio_collector.bpf.o`, `/lib/systemd/system/mapio-collector.service`). Do not run them on a host where
the `.deb` is installed. `check-packaging.sh` fails if their paths stop matching the package.

## Licence and notices

Tauri replaces an array in a platform config file instead of merging it. `src-tauri/tauri.linux.conf.json` therefore
lists `../LICENSE` and `../THIRD_PARTY_NOTICES.md` in `bundle.resources` itself, and so does
`tauri.windows.conf.json`. An empty list there would drop both files from the package. The checker enforces this.

## Linux host display mode (off by default)

The `.deb` installs two files that start MapIO in view-only rotation mode (`MAPIO_DISPLAY_MODE=1`). The package enables
neither of them.

- `/usr/lib/systemd/user/mapio-display.service` (user unit, starts with the graphical session).
- `/usr/share/mapio/autostart/mapio-display.desktop` (autostart entry, shipped with `Hidden=true`).

To enable the systemd user unit for your user:

```sh
systemctl --user enable --now mapio-display.service
systemctl --user disable --now mapio-display.service    # to turn it off again
```

To enable the autostart entry instead, copy it and delete the `Hidden` line:

```sh
mkdir -p ~/.config/autostart
cp /usr/share/mapio/autostart/mapio-display.desktop ~/.config/autostart/
sed -i '/^Hidden=true/d' ~/.config/autostart/mapio-display.desktop
rm ~/.config/autostart/mapio-display.desktop    # to turn it off again
```

Use one of the two, not both. The rotation interval is `MAPIO_ROTATE_SECONDS` (5 to 3600, default 30); set it with a
drop-in `Environment=` line. Confirm the mode works in your desktop session before relying on it.

## Release files

`scripts/release.sh` (Linux) and `scripts/release.ps1` (Windows) gather the built `.deb` and NSIS installer, write
`SHA256SUMS`, and print the `gh release create` command. They build nothing and do not run `gh`. The builds are unsigned.

## Checks

```sh
bash packaging/linux/check-packaging.sh          # sources and tauri bundle config
bash packaging/linux/check-packaging.sh FILE.deb # also the built package
```

The checker fails if the packaged unit grants `CAP_SYS_ADMIN`. Keep it that way: the drop-in above is the only place that
grants it, and it is an operator choice, not part of the package.
