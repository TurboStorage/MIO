# MapIO timing contract

One rule set for every I/O loop: the completion-port batch loop, the DiskSpd-style lookaside loop, the blocking
(`sync_q1`) loop, and the same loops on Linux (`sys_unix.rs` supplies io_uring or pread behind the same `Port`).

## Window
- The measured window is `[measure_ns, stop_ns]` (ns after `Shared::base`). `measure_ns` is stored when the ramp ends;
  `stop_ns` is stored by the main thread before it raises the stop flag.
- A completion counts (bytes, requests, latency, bin) only when `counts_in_window(measuring, stamp, stop_ns)`:
  measuring has begun and its stamp is not after `stop_ns`. Completions drained after the stop add to `traffic_*` only.
- The stamp is one clock read per completion batch (batch and lookaside loops; a flushed write also reads its own clock after its flush, see Latency), or the completion time of the call
  (sync loop, after any `fsync_every` flush). `per_entry_stamp` keeps the older per-entry read for comparison.
- Elapsed time is `stop - measure start`; in split-bytes mode it ends at the last worker's final completion.
- `series x 0.1 s + series_tail_bytes = bytes_r + bytes_w` always, including runs shorter than one 100 ms bin
  (empty series, all bytes in the tail).
- A stopped or failed pass produces no result (`run_test` returns the error), so no partial row exists.
- Known bounded error: a worker that reads the window in the microseconds between the main thread computing the stop
  instant and storing `stop_ns` can count one batch stamped just after it. At most the in-flight requests, once per run.

## Latency
- Primary latency is **intended-time**: completion stamp minus the time the request was due (pacing `rate_*`, think
  time). Unpaced requests are due when submitted, so primary = submit-time and there is no second view.
- The **submit-time** view (completion minus actual submit) is saved beside it (`submit_*`) only for paced or think-time
  requests. Intended >= submit holds for every counted request, so a loop that is blocked behind a stall shows the
  queueing in the primary figure and not in the submit view.
- **Flushed writes (`worker.rs`):** a write with `flush` gets its own flush ("flush after every
  write"; the fio export's `fsync=1` (`fdatasync=1` on Linux) and the row label mean the same). Both latency views end at that flush's return.
  Completions of one batch are handled reads first, then flushed writes in turn, so a later write queues behind the
  earlier flushes and its latency includes that wait. From its flush on, that write's window check (the window is read
  again after the flush), 100 ms bin, last-done time and think-ready time use the flush-return time, as the blocking loop
  does; reads and other completions keep the batch stamp, so a read that completed before the stop is not dropped for a
  neighbor's flush. In a mixed read/write row, a read that finishes at the device while the worker is flushing is picked
  up at the next completion batch and gets that batch's stamp, so its latency includes the worker's serial flushes.
  Proof by test: latency order and the flush showing in it (below). Not proven by a test: that a write
  whose flush returns after `stop_ns` is dropped (see "Claims with no test").
- **`clock = batch`** starts a resubmitted request at its batch stamp, before a pace due time, so intended could fall
  below submit. A row that combines it with a rate cap or think time is refused (`clock_batch_conflict`).
- **Submit split (slat, clat).** Every accepted request carries an accept stamp, `Slot::issued`. Windows starts and
  stamps each request at its own `ReadFile`/`WriteFile` call (pending or done), so its slat has no queue hold. Linux
  queues each request in user space (its start is taken at queue time) and submits the batch with a submit-only
  `io_uring_enter`; it takes one accept stamp per batch right after that enter returns (`reconcile_sq`), before any
  blocking wait enter. So Linux `slat = accept - start` includes the user-space hold before the batch enter, and the
  Windows and Linux slat values are not the same quantity. **Linux keeps the batched accept
  stamp**, as fio's io_uring engine stamps `issue_time` once per commit for the whole batch `[fio.md: io_uring.c:1268-1276]`
  (study citation; how fio treats the hold before its commit is not claimed here). This is a **labelled cross-OS
  difference**, not a parity claim: at QD above 1 a Linux slat includes the user-space hold before the batch enter and a
  Windows slat does not, so compare slat across the OSes at QD 1 only, where the hold is empty. `clat = completion -
  accept` is device time on both OSes. `slat + clat` equals the submit-time view exactly
  (`worker::split_latencies` clamps the accept stamp into `[start, done]`; a request never accepted is all submit time).
  Results carry the average and max of each (`slat_avg_us`, `slat_max_us`, `clat_avg_us`, `clat_max_us`), absent for sync
  rows, which make one call and have no separate accept point.
- Queue depth (Little's law) uses submit-time busy time clipped to the window only when the latency stamp supports that
  judgment. Flush rows serialize each write's flush in the completion loop, and that wait is included in submit-time
  latency, so flush rows are deliberately marked `qd_not_evaluated` instead of reporting a potentially inflated queue
  depth. `qd_judged` tests cover flush and split-bytes exclusion; the UI labels these rows as not judged.

## Which pass the numbers describe (`latency_source`)
- `mbps` / `iops`: one pass; the fastest of several (`headline_policy` = peak, the default for old records); the median of
  several (`headline_policy` = median); or the mean of the last five rounds of a steady-state row (`steady_whole_mbps`
  keeps the whole-run speed).
- Latency average, percentiles, histogram, max, the 100 ms series and CPU: always the **fastest measured pass**
  (`latency_source` = `fastest_pass`), or for a steady-state row its whole measurement
  (`fastest_pass_whole_run`). These primary fields are never pooled across passes. When present, the separate
  `pooled_lat` field merges measured-pass histograms and excludes warm-up; it does not change the primary fields or
  their `latency_source`. Records without the field use the fastest pass for the primary fields.
- Per-pass speeds, median/min/max, sample CV and the distribution-free 95% median interval (absent when the pass count
  cannot reach 95%) are saved with every multi-pass result; every view and export labels the basis.

## Steady state
- A round is `steady` seconds of 100 ms bins. The app's gate (`settled`): last 5 rounds range <= 2% of their mean and
  fitted slope <= 1%. `pts_steady` (SNIA PTS 2.0.2 thresholds): range <= 20% and slope <= 10%.
- With five or more rounds the headline is the mean of the last five; with fewer, the headline is untouched and no
  verdict is given. The result is "PTS-like", not a conformance claim.

## Drive telemetry (`bench/telemetry.rs`)
- Off by default (`drive_telemetry`). When on, one sampler thread per row attempt reads NVMe log 02h (and C0h when the
  drive has it) once a second. It runs outside the I/O loops: no worker waits for it, it takes no clock stamp the loops
  use, and it never sets `stop_ns`. The main thread uses a 50 ms poll; that thread sets `stop_ns`, and a
  log read can block for up to the 5 s gate, so the sampler has its own thread instead.
- Not outside the drive: each read is an admin command to the drive under test, inside the timed window. Admin and I/O
  queues are separate in NVMe, but whether a read per second moves the measured latency is not measured (no test, no
  hardware run). Runs with it on are marked (`drive_telemetry` in the record, compared by `compare_runs`).
- The series file is written beside the history or `--out`; a folder on the drive under test is refused before any
  I/O, so the sampler's file writes never land on the measured drive (a different drive on the same controller or
  bus is not checked).
- The sampler spans the attempt (warm-up, passes, pauses). `at_ms` on every sample lines it up with `start_ms` and
  `end_ms`; the row's write amplification is over the whole attempt.

## Proof
`bench/stats.rs` module `p3_contract`:
- Synthetic clock with a 55 ms stall: expected counts are written out by hand (50 in the window, 9 before, 21 after the
  stop), plus the exact boundary of `counts_in_window`. The replay helper still applies the shared pure pieces
  (`counts_in_window`, `overlap_us`, `WorkerAcc::record`) itself, so it proves their accounting, not the loops.
- Short run, steady decay/oscillation/drift/never-settled, old-record load.
- `every_loop_counts_the_window_only_and_labels_both_latencies`: the three real loops, paced at 200 IOPS on a 16 MiB
  regular file. Bounds follow the pass's measured length: at most `200 x secs + qd + 1` requests and at least 85%. This
  proves the rate cap and the accounting at the edges only: at this pace and queue depth the drain is smaller than the
  `qd + 1` slack, so it cannot by itself catch a loop that counts its drain (the hand-counted window test and reading
  cover that). A high-queue-depth slow-completion real-loop test would close it and is not written.
- `flushed_writes_get_one_flush_each`: unpaced QD8 flushed writes in the batch and lookaside loops; each worker counts its
  flushes (`WorkerInfo.flushes`) and the total is at least the counted writes and at most that plus `2 x qd + 2`.
- `paced_flushed_writes_keep_intended_at_or_above_submit`: batch and lookaside loops, paced flushed writes at QD2: intended
  latency is not below submit latency, is above the same paced writes without the flush, the 85% floor and rate cap hold,
  and a 50/50 read/write run counts reads and writes in a ratio between 1:2 and 2:1 (a coarse check; it would not catch
  a single dropped read). It proves latency order and that the flush is in the
  latency; it does not prove the window rule for a flush that returns after the stop.
- The three real-loop tests (`every_loop_...`, `paced_flushed_...`, `flushed_writes_get_one_flush_each`) write under the
  shared test root (`bench::scratch_dir`): `G:\mapio-tests` by default, or `MAPIO_TEST_DIR` on `G:`, `R:` or `M:`. Any
  other drive is refused on Windows, and a test skips, with a message, when `G:` is not mounted and nothing is set. A
  skipped test reports `ok`, so a test count alone does not show that these ran.
- Split-mode elapsed: `tests.rs split_window_ends_at_last_completion_not_poll` tests `window_end`.

## Claims with no test (unproven)
- **Later writes in a batch queue behind earlier flushes** and **a read that completed before the stop is never dropped
  for a neighbor's flush**: by reading `worker.rs` only; the tests above would pass if one read were dropped.
- **A flushed write whose flush returns after `stop_ns` is not counted**: the window decision helper
  (`evaluate_post_flush_window`) and mixed-batch exclusion are unit-tested (`worker::mixed_batch_keeps_pre_stop_read_and_excludes_post_stop_flushed_write`);
  forcing an arbitrary OS flush stall inside live kernel IOCP / io_uring loops remains outside automated unit tests.
- **One clock read per batch** (batch and lookaside loops): by reading `worker.rs` only; no test counts clock reads.
- **Sync-loop stamp after the `fsync_every` flush**: by reading only; the sync loop's flush case is not driven by a test.
- **Accept stamp on Linux** is tested at the stamp sites: `sys_unix_tests::accept_stamp_is_taken_before_a_blocking_wait`
  (submit-only enter, then stamp, then the wait enter; order read from a mock enter log), `fsync_accept_stamp_is_taken_before_its_blocking_wait`
  (same order on the fsync path), `fallback_pread_takes_its_accept_stamp_before_the_syscall` (no-ring path), and the older
  `accept_stamp_is_after_the_enter_and_shared_by_the_batch` (one stamp per batch; hold before the enter lands in slat).
  On Windows, `sys_windows::issue_stamp_tests` covers a device wait after accept landing in clat.
  `timing_check` proves only the split arithmetic and the `counts_in_window` rule, with a fake clock on both OSes. It does
  not drive the worker loops or their stamp sites. Bare-metal file runs against fio slat/clat remain a proof gap.
- **Linux** (io_uring / pread behind `Port`): the source and fixture tests cover selected timing behavior. Bare-metal file runs
  against fio slat/clat remain a proof gap. Linux submit-time latency is
  stamped when a request is queued, before the batched `io_uring_enter` (`sys_unix.rs` `submit_at`), so the submit view
  includes user-space hold time at QD above 1. The split (slat, clat) shows that hold as slat, so the submit view is still the
  sum of the two. Windows' submit view starts at the call, which has no hold. The cross-OS difference is kept on purpose
  and labelled (submit split, above); it is not a parity claim.
- **Additional engines.** IoRing (Windows) and the io_uring registered and polled paths stamp a
  request when it is queued (`ring_queue` in `sys_windows.rs`, `submit_at` in `sys_unix.rs`), the same point on both
  systems. The kernel gets the request at the next submit call, which the worker makes at its wait (SubmitIoRing on
  Windows, io_uring_enter on Linux). Submit-time latency therefore includes the time a request waits for a submit batch
  (`submit_batch`) and for that wait; it is fio's slat, and fio's batch wait lands there too. Device latency is not
  separated from it yet, so compare `lat` with fio, not `clat`. Completions are stamped once per completion batch, as
  before. `lat_stamp` keeps its meaning. A reap minimum that is not met by the time limit returns what is there.
- The window and latency formulas are inline in each loop in `worker.rs`; one shared function would let a single test
  prove all three loops directly.

## Units of the saved speed fields
- `mbps`, `pass_mbps`, `median_mbps`, `min_mbps`, `max_mbps`, `busy_bps` and the worker `mbps` in a saved run are bytes per second. The names say MB/s; the JSON keys are kept for saved-run compatibility. Every reader divides by 1e6 for MB/s.
- The PTS report `mb_s` and `peak_mb_s` fields are bytes per second, the same as `mbps`.
- The stream result `mbps` (`stream_results`) is MB/s, not bytes per second.
- The drive-profile `Sample.mbps` is MB/s (decimal, bytes / 1e6 / s).
