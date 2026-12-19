# Compare file reads across computers

MapIO 0.1.1 beta supports coordinated native file reads on a trusted local network. Use the same build and read profile on each computer. The profile comparison ignores local row IDs and preserves row order, name and workload settings. Each device keeps control of its target.

For a built-in example, select **Locality response fingerprint** on both computers. This preset varies the active range and queue depth for random reads. Profiles with generated sweeps, PTS procedures, replay traces, preconditioning, TRIM, external start signals or data verification are excluded. Use the default native engine on each computer.

## Start with Cell

1. On each machine, choose the same file-read profile in Benchmark. Choose a local disposable target on each computer. Preparation can write a test file. Check the write estimate and space.
2. Open Review on one device. Choose **Host a group**. Keep the review open.
3. On the other device, use **Find a host** in Cell or type “find a host”. Cell searches the local network for matching profiles. The lookup works without sending a model prompt. Choose **Review with** beside the host code. Check the local target in Benchmark, open Review and choose **Reconnect**. You can also use **Find a host** directly in Review.
4. Match all twelve characters against the host screen. Choose **Confirm and arm** on each participating device. Check the ready-device codes on the host and choose **Confirm and start together**. Stay on the review screens during the five-second countdown.

Use a trusted network. Only the local operator can select a target. A host can release a locally armed review. Group sessions cannot supply commands, files or settings. Raw targets, steps, mixed or write rows, DirectStorage and multi-drive reviews are excluded. Leave the group to cancel locally. Other machines may still run. Stop an active run on its own device.

## Discovery and timing

Discovery uses IPv4 link-local multicast scope (TTL 1), group 239.255.67.19 and UDP port 43867. Multicast filtering, host firewalls, VPNs or different active interfaces can prevent discovery. Use the same local segment and matching app versions. Profile names and options must match. For VMs, put their test adapters on the same isolated virtual switch. Avoid exposing the port to the internet.

> **Linux firewall note (`ufw` / `firewalld`):** Because the host replies to multicast `HELLO` packets (`239.255.67.19:43867`) with a **unicast** `INVITE` from source port `43867` to the guest's ephemeral port, Linux conntrack does not associate the reply with the outbound multicast packet and drops it under default-deny incoming rules. Allow inbound UDP from the host's LAN address and source port `43867` on your LAN interface, for example:
>
> ~~~sh
> sudo ufw allow in on <lan-if> proto udp from <host-lan-ip> port 43867
> ~~~
>
> On Windows, allow inbound UDP port `43867` for the MapIO executable on the Private network profile.

Messages include an ephemeral public key, a digest of the selected profile, a message type and pairing information. They are signed, visible to the network and do not include the raw profile or target path. The digest can disclose that two people selected the same profile. Check codes in person. This is a local coordination aid, without a central account or a guarantee that every machine starts. Sessions expire after five minutes of elapsed time. Open a new review after a timeout.

Each device waits for a signed release after the host receives all ready acknowledgements. A lost final message or a cancellation can still leave a partial group. The countdown schedules local confirmation. Preparation, idle checks and queue setup can move measurement windows. Saved runs include temporary host and member codes and the local launch time. On the second machine export **Full run JSON** from the saved run. Review it for sensitive fields before sharing. In Results on the first computer, open **Compare runs and imports** and import that JSON. Select the two group members to inspect each row’s reported start gap and overlapping duration. Missing rows, different workloads, incomplete runs, clock inconsistencies and gaps above 100 ms hide comparison deltas. A matching group code alone does not prove comparability. Compare the actual window overlap using synchronized clocks, review the workload, reported engine, operating system, flags and available sample counts. Preserve failed runs. Do not sum per-host rates, average latency percentiles or infer a hardware ranking from guest timing.

## Measurement coverage

| Source | Recorded evidence | Limit |
| --- | --- | --- |
| Native | Operation totals, histogram counts and time-bin counts including the final partial bin | Matching counts cannot prove timing accuracy. Some views omit a series. |
| fio | Per-pass counters, directional completion percentiles, reported depth mix and CPU usage, completion histogram midpoints and counts where emitted | A missing distribution stays absent. Mixed percentiles remain separate. |
| DiskSpd | Reported totals, average, XML latency buckets and directional percentiles where present | Rates are derived from counts and reported duration. |
| elbencho | Transfer totals, elapsed time, rate, IOPS and reported latency fields | Counts derived from rate and time are estimates. |
| DirectStorage | On supported Windows setups, compare disk and output rates, CPU cost and batch latency | Requires the verified runtime. A batch percentile is not an individual request percentile. |

Open Analysis and choose the passes view. Expand **Engine measurements by pass** to inspect the engine’s values in execution order. In Export, choose **Run measurements as CSV** for row windows and totals or **Selected row samples and passes as CSV** for the selected row’s recorded bins, pass rates and directional measurements. Histogram keys are stored indices for native data and nanosecond midpoints for fio. The additional observations are collected after each tool returns. They do not enable per-request tracing or silently replace the engine’s own measurement method.

## Scripted check

When multicast is unavailable, the optional Node.js 22 helper uses a trusted shared folder supporting atomic hard links. This is a separate protocol for an existing 16 MiB file, one 4 KiB sequential buffered read at depth one for five seconds. The local operator supplies the binary, input and new private output location. The folder must be accessible to all participants. Restrict write access to trusted operators. Never use an untrusted share.

~~~sh
node scripts/group-read.mjs lead /mnt/lab/new-session north south
node scripts/group-read.mjs join /mnt/lab/new-session SESSION_ID north /usr/bin/mapio-bench /mnt/test/fixture.bin ./north-private
~~~

Run the second command once per participant using its own alias and local paths. Sessions use single-use markers. Keep clocks synchronized. The public summary in the shared directory has aliases, counts, timing and result hashes. The local result can contain sensitive data. A late launch, missing participant, insufficient samples or a clock step needs review. Use a fresh directory on retry. This helper does not control desktop sessions.


## Release verification

On a trusted multicast-capable test machine with the desktop build dependencies installed, run `node scripts/check-group-release.mjs` from the repository root. It builds the optimized test executable and starts host and guest processes. The guest must discover a matching host through Cell, both sides must confirm the countdown, and a second attempt to use the same release must fail. This check sends discovery packets without opening a benchmark target. It does not measure disk performance or establish multicast reachability between separate computers.

Run `node --import ./scripts/checks/tsResolve.mjs --test scripts/checks/group-release.test.mjs scripts/checks/group-evidence.test.mjs` to check independent copies of the same preset, disallowed operations, the measurement-window boundaries and saved evidence.
