#!/usr/bin/env python3
"""Root-drive guard for the Linux compare scripts: refuse writes to the root drive.

Usage: lsblk -nrpo NAME,PKNAME | disk_guard.py ROOT_SOURCE TARGET_SOURCE
  ROOT_SOURCE and TARGET_SOURCE are `findmnt -n -o SOURCE` values (for the root, and for the test folder with -T).
Exit 0 when the test folder is on a different physical disk from the root. Exit 3 when it is on the same disk or the
disk cannot be resolved (refused, with the reason on stdout).

Why not the mount source strings: two partitions of one NVMe have different sources, and a btrfs subvolume adds a
"[/@home]" suffix to the source. Both would pass a string comparison while the write lands on the root's disk. This
walks each device up its PKNAME chain (partition, LVM or dm device) to the disk that holds it.
"""
import sys

REFUSED = 3


def strip_subvolume(source):
    """'/dev/nvme0n1p2[/@home]' -> '/dev/nvme0n1p2' (btrfs adds the subvolume in brackets)."""
    i = source.find("[")
    return source if i < 0 else source[:i]


def parse_lsblk(text):
    """`lsblk -nrpo NAME,PKNAME` output -> {device: parent device or None}."""
    parents = {}
    for line in text.splitlines():
        fields = line.split()
        if not fields:
            continue
        name = fields[0]
        parents[name] = fields[1] if len(fields) > 1 else None
    return parents


def top_disk(device, parents):
    """Walk the parent chain to the device with no parent. Raises ValueError for a device not in the table."""
    if device not in parents:
        raise ValueError(f"{device} is not in the lsblk output")
    seen = set()
    while parents[device] is not None:
        if device in seen:
            raise ValueError(f"{device} has a cycle in its parent chain")
        seen.add(device)
        device = parents[device]
    return device


def same_disk(root_source, target_source, parents):
    """True when the target lives on the root's physical disk, or when either disk cannot be resolved (refuse)."""
    try:
        return top_disk(strip_subvolume(root_source), parents) == top_disk(strip_subvolume(target_source), parents)
    except ValueError:
        return True


def main(argv, stdin=None):
    """argv = [program, ROOT_SOURCE, TARGET_SOURCE]; the lsblk text is read from stdin. Returns the exit code."""
    if len(argv) != 3:
        print("usage: lsblk -nrpo NAME,PKNAME | disk_guard.py ROOT_SOURCE TARGET_SOURCE", file=sys.stderr)
        return 2
    parents = parse_lsblk((stdin or sys.stdin).read())
    root, target = argv[1], argv[2]
    try:
        root_disk = top_disk(strip_subvolume(root), parents)
        target_disk = top_disk(strip_subvolume(target), parents)
    except ValueError as e:
        print(f"refusing: cannot resolve the disk ({e})")
        return REFUSED
    if root_disk == target_disk:
        print(f"refusing: the test folder is on the root disk {root_disk} (root {root}, target {target})")
        return REFUSED
    print(f"ok: root disk {root_disk}, target disk {target_disk}")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
