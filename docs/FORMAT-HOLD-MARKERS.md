# Format hold markers (Linux)

A Format hold records, before a Format or purge is sent, that the drive may be changing. The record is a marker file in
`data_dir()/offline-markers`, named by the hex of the normalised serial (`probe::serial_guard::normalize_serial`, the one serial
rule). Markers written by earlier builds under the legacy key (hex of the trimmed, uppercased serial) are still found: a lookup
scans the folder for any marker whose own serial normalises the same.

## The serial rule

One rule, `normalize_serial`: every whitespace character, `_` and `-` is dropped wherever it is, trailing dots are dropped (an
interior `.` is kept), and ASCII is upper-cased. The Windows and the Linux identity gates, the purge gates and the readbacks all
use it. A serial that normalises to nothing never matches: the purge gates refuse an empty Identify serial and an empty expected
serial. `probe::serial_guard::serial_rule_table` runs the same serial pairs through the Windows and the Linux gate.

## Taking the hold

- The coordinator opens the namespace with `O_EXCL` (or the flock stand-in in tests). Then it audits the disk and its partitions
  through that fd, then it scans `/proc` (below), then it binds the identity.
- Every hold runs the `/proc` scan, with or without partitions. A purge that may take a partition table is not treated
  differently.
- After the exclusive open, the marker is read under the serial's lock (`<hex>.lock`, flock). A marker whose writer may still be
  running refuses the hold, and the hold is released with the refusal.

## The `/proc` scan (holders)

- The scan visits every process, including MapIO. Only the held namespace descriptor and the controller
  descriptor used for the current send are exempt in MapIO. Each remaining link is read and the descriptor
  is checked by device number on a bounded helper. Every failed stat counts as unchecked. A descriptor
  opened before a nodev remount may still refer to a device. No mount table or fdinfo lookup is needed.
- The devices it matches are the block devices of the disk and its partitions, the controller's character device (its number is
  `/sys/class/nvme/<ctrl>/dev`; the Format is sent through it), and the namespace's generic character nodes. A generic node is an
  `nvme-generic` entry that either resolves under the controller with an `nsid` that names this namespace (or an `nsid` that cannot
  be read), or resolves under the controller's nvme-subsystem device (`class/nvme-subsystem/<sub>/<ctrl>` names the controller):
  a multipath head, included by number. A generic node that cannot be resolved refuses the set, because its number is read through
  the same path and cannot be matched. Zero or several matches do not refuse: the set holds what was found and the note says so.
  Holders are matched by device number only, never by a name.
- The blocking reads run on one helper thread at a time (`Probe`). Waiting for the lock counts against the call's deadline: a call
  that cannot take the lock in time is refused as busy, without waiting longer. Each call gets the remaining scan budget (5 seconds)
  as its deadline. A call that misses its deadline is abandoned, and its thread may stay blocked in the kernel.
- A read that stays blocked is named in the refusal by pid, fd and target, for example `pid 100 fd 3 (/dev/nvme0n1)`. The refusal
  says that every later scan in this process is refused until that blocked read returns or MapIO restarts. A later scan that finds
  the helper still blocked names that read too. A thread blocked in the kernel cannot be stopped from inside the process, so the
  only way back is for the call to return or for the app to restart.
- The budget is checked with `>=` before each process and each fd, so a zero budget is spent before the first entry. The scan
  returns within its budget plus a small margin for the listings and `readlink`, which do not block.
- Any other holder refuses the hold, with the pid and fd named.
- A listing entry (of `/proc`, or of a process's `fd` directory) that cannot be read counts as unchecked: it is never dropped. A
  process of another user, or a directory that cannot be listed, is unchecked too. Under root the refusal names an unreadable
  entry as a host fault; without root it reports the count and says MapIO is not running as root. No partition layout turns an
  unchecked entry into a pass.
- The scan runs at four points, and a holder at any of them refuses. (1) The lock, when the hold is taken (`lock_audited_dev_in`).
  (2) The entry check, `pre_send_check`, before any identify or round. (3) The in-send gate, right before the Format round (see
  the send path). (4) The readback after a send (`post_send_audit`, the bound audit). Before the send a holder is a pre-send
  refusal; after it, a sent error that keeps the hold. The post-send audit's device set is the baseline's devices together with
  the current ones, so a partition that has since gone is still matched by number.

## The send path

The purge runs its identify, check and info rounds first. Then it runs the in-send gate (the same pre-send check, run again)
immediately before the Format round. A refusal there is a pre-send error: nothing was sent, and the hold this call recorded is
cleared as usual. The info round can take 30 seconds, so the entry check alone would not cover the send.
- **Limit (PID namespace):** the scan sees only the processes in this PID namespace. A process in another container, a
  different PID namespace or a different mount namespace that holds the disk open is invisible to it. The scan is a guard
  against other processes on this host; it is not proof that nothing else holds the disk. The exclusive open is the hold
  against cooperating processes on the same kernel.

## Windows: the in-send gate

Windows takes the disk offline (`OfflineGuard`) and has no exclusive namespace hold, so its in-send gate checks the offline state
instead of the `/proc` scan. `OfflineGuard::with_format_hold` runs `pre_send_check` right before the Format round. The purge hands
that gate to `win::format_user_data`, whose body is `format_on`: the gate runs after the identify, check and info rounds and the
second check round, and right before the first Format byte. A refusal there is `format_sent: false` with the message ending "No
Format was sent.". `secure_erase`, `sector_change`, `profile_run` and `runner` all pass their gate through `purge_user_data_at`, so they reach it.
The check reads only (no command is sent to the drive):

- `DiskBackend::find(serial, strict)` must return the held disk number. A serial now on another number refuses, and so does none;
  a disk that cannot be inspected refuses, because the find is strict.
- `DiskBackend::is_offline(disk, serial)` must be true: the disk is still offline.
- `DiskBackend::volumes_on_disk(disk)` must list no volume. In production this is `sys_windows::volumes_on_disk`, an enumeration of
  the volumes and their extents; an extent that cannot be placed is an error, which refuses. For a volume query that fails with
  ERROR_NOT_READY (21), the extent is unknown even on removable media. An empty card reader can block a run.

A missing guard refuses the purge. Both Format and Sanitize repeat the check immediately before sending.
The caller names the erase: `format`, `format_crypto`, `sanitize_block` or `sanitize_crypto` (`--erase` with `--purge-first` in the drive-profile CLI).
A refused erase is never replaced by another one, and the choice is never written to saved settings.

The readback check runs inside the hold: the Windows `with_format_hold` calls the caller's `check` on the purge's `Ok` result before
the hold is released, as the Linux hold does. A failed check is a sent failure (`format_sent: true`): the hold stays and the disk
stays offline with its marker.

The check compares the reported LBA format and byte size against the requested change, or requires
no reported size change for a normal purge.

Before the final offline, volume and identity checks, both Windows erase paths inspect a system
handle snapshot. The erase handle must be present and its NT object name must match the physical
drive mapping. Another handle to that object or another disk handle with the same name refuses,
including another handle in MapIO. An unnamed disk handle, an unavailable worker or a timed-out
query also refuses. One worker is shared across attempts. Each query has 250 ms and the scan
checks a five-second budget between entries.

This is a snapshot. Protected processes can deny access, handles can close during inspection,
and new ones can open afterwards. A successful purge records how many handles were inaccessible
or closed. It cannot establish exclusive access. No new privilege is requested by this scan.

## Writing a marker

- The marker is created with a no-replace create (`MarkerStore::create`): a hard link to a temporary file that fails when
  the name exists. The folder is synced after the create.
- The marker records the namespace id, read from the held fd with `NVME_IOCTL_ID` (`_IO('N', 0x40)`, linux/nvme_ioctl.h), the boot
  id and the writer's start time (`/proc/<pid>/stat` field 22). A device that is not an NVMe namespace has no id, and the hold is
  refused.
- The namespace id is not on the wire. The Format command block carries NSID 0 (`purge::format_block`, bytes 4 to 7). The send
  reaches the namespace through the controller's character device, and it is safe because the gates hold: the controller has one
  namespace (NN == 1), the controller is not shared (CMIC), and the namespace the hold has open is namespace 1. The held NSID is
  used for the marker and its recovery, never in the Format block.

## Clearing a marker

A stale marker is cleared automatically only when all of these hold, checked under the serial's lock:

1. The writer is proven gone: the boot id differs, or the recorded pid now has another start time. An unreadable process
   entry, a pid that answers ESRCH under the same boot id, or a marker with no recorded boot id and start time counts as alive.
2. The marker records a Format (`hold` is `format`) and a want (the LBA format and block size the Format asked for). A marker with
   no want is never cleared automatically: nothing can prove what state the Format left.
3. The namespace id read from the held fd is the one the marker recorded.
4. The Identify serial, LBA format and data size match the want, and NSZE times the block size equals the capacity the device
   reports.

Sanitize and unknown holds are never cleared automatically: a Sanitize waits for the user's Verify (below).

The clear removes exactly the file it checked (`FileMarkers::remove_at`), not every spelling of the serial. The order is fixed:

1. The intent line is appended to `offline-markers/recovery.log` (the folder is synced when the log is created). If the intent
   cannot be written, the marker is kept and the clear is refused.
2. The marker file is removed, and the folder is synced.
3. The "removed" line is appended. If it cannot be written, a warning is printed; the marker is already gone.

A refusal before step 1 writes nothing to the log and removes nothing.

When a refusal came before the send and the hold's marker could not be cleared (step 1 or 2 failed), the error the caller
returns names the failure and says that a marker remains for the drive, with this manual step. Nothing was sent in that case;
the marker is still to be removed by hand.

## Manual step (markers that cannot clear automatically)

An unknown hold (a marker that cannot be read) is not cleared by Verify either. The drive must be checked by hand before the
marker is removed:

1. Confirm no MapIO process is running and the writer pid is gone.
2. Read the drive's Identify and the signature scan of the first and last MiB and of each partition, and compare them with the
   purge's plan.
3. Remove the marker file by hand, and record the check in a note outside the marker folder.

## Signatures

- The disk's first and last MiB are checked (`find_signature`), then the md 1.0 superblock and the ZFS uberblock labels at the end
  (`tail_label_signature`).
- Each partition's first and last MiB are checked the same way (`partition_signatures`). A partition table found inside a partition
  is reported as a filesystem or table inside a partition, never as the disk's own table.
- The md 1.0 offset is inferred (near the end of the device, checked in the last 16 KiB at 4 KiB steps). The magic values come from
  the md and OpenZFS headers.
- The ZFS end labels are searched in the last 512 KiB of each window at every 8-byte offset counted back from the window's end, in
  either byte order. Counting from the end keeps the search on the partition's end when its length is not 1 KiB-aligned.
- Each partition's extent is checked for overflow before its last window is read; an extent past the address space is an error.
- The readback after a Format refuses when any signature is still on the disk.

## The readback after a send

The readback runs in this order: the controller rescan request, the wait for the new block size (one-second steps, bounded), the
partition re-read, the capacity, the Identify data, the audit of mounts and holders, and the signature scan. The rescan is only
a request: it may fail, and the readback does not depend on it. A failed rescan is caught by the NSZE and size check, which
compares NSZE times the block size with the capacity the device reports. A readback that fails after a send keeps the hold.

## Sanitize on Linux

A Sanitize runs under the same hold as a Format, with the same checks right before the send and the same readback after it.

- **Scope.** A Sanitize acts on the whole controller. The gate allows a drive with one namespace only (NN == 1), a controller that is
  not shared (CMIC) and a local PCIe drive; the run holds that one namespace with `O_EXCL`.
- **The send.** NVMe Sanitize (84h, SANACT 2 or 4, nothing else set) through `NVME_IOCTL_ADMIN_CMD`. The call returns once the drive
  has started; the Sanitize Status log (81h) decides the end, through the judge both systems share (`purge/sanitize.rs`).
- **A blank drive.** When the last Sanitize was the same one and nothing was written since, a fast erase could leave the log
  unchanged. One 4 KiB block is written at 1 MiB first, as an NVMe Write and Flush on the held descriptor.
- **The marker** holds the action and the log reading from before the command, so a later check can tell this Sanitize from an older one.
- **Not proven** (stuck, failed, unknown): the marker and the hold stay, raw writes are refused, and the drive is asked nothing more.
- **Page cache.** Before the readback's signature check the kernel's cached pages of the disk are dropped (`BLKFLSBUF`): the erase went
  past them, and they still hold the old partition table.

## The user's Verify (Linux)

The Verify button in the Drives view, or `mapio-bench format-check --serial <serial>`, checks a disk with a Format or Sanitize marker:

1. The hold this process kept is used, or a new one is taken when the run that wrote the marker is proven gone.
2. After a Sanitize the log decides: running or failed keeps the marker. A log that does not show MapIO's own Sanitize passes, and
   the result says NOT PROVEN. A Format leaves nothing on the drive that shows it ran, so its result always says NOT PROVEN (on
   Windows too).
3. The pre-send checks, the namespace id, the Identify serial and the size must fit, and a Format that recorded what it asked for must
   show it.
4. The decision is logged in `recovery.log`, the marker is removed, and the disk is free. The next benchmark on it first waits until
   the drive is quiet.

An unreadable marker still needs the manual step.
