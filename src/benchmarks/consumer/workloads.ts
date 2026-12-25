import { base, KB, MB, row, idleStep, trimStep, type Benchmark } from "../kit";
import type { Profile, Row } from "../../benchProfile";
import type { CipherSuite, WorkloadStream } from "../../types";

export const gaps = {
  Quick: [0, 15, 60, 300],
  Standard: [0, 5, 15, 30, 60, 120, 300, 600, 1800],
  Extended: [0, 5, 15, 30, 60, 120, 300, 600, 1800, 3600, 7200],
};
export const rates = [10, 50, 100, 250, 500, 1000, 2000, 0];
export function shuffled<T>(items:T[],seed:number) {
  const list = [...items];
  for (let i = list.length - 1; i > 0; --i) {
    seed = (Math.imul(seed,1664525)+1013904223) >>> 0;
    const j = Math.floor(seed / 4294967296 * (i+1));
    [list[i],list[j]] = [list[j],list[i]];
  }
  return list;
}
const write = (name: string, opts: Partial<Row> = {}) => row({ seq: true, bs: MB, read: 0, name, ...opts });
const transfer = (name: string, mib: number, opts: Partial<Row> = {}) =>
  write(name, { stop: "bytes", stopVal: mib, split_bytes: true, ...opts });
const stream = (name: string, kib: number, read_pct: number, seq: boolean, rate_mbps?: number): WorkloadStream =>
  ({ name, bs: kib * KB, read_pct, seq, threads: 1, qd: 1, rate_mbps });
export function concurrent(name: string, streams: WorkloadStream[]): Row {
  const threads = streams.reduce((a, s) => a + s.threads, 0);
  const read = Math.floor(streams.reduce((a, s) => a + s.read_pct * s.threads, 0) / threads);
  return row({ name, streams, threads, read, bs: Math.max(...streams.map(s => s.bs)), qd: Math.max(...streams.map(s => s.qd)), seq: streams.every(s => s.seq) });
}
export function mix(name: string, sizes: number[], shares: number[], read = 0, bytes = false): Row {
  // Convert requested byte fractions to whole operation percentages by largest remainder.
  const weights = shares.map((p, i) => p / (bytes ? sizes[i] : 1));
  const total = weights.reduce((a, b) => a + b, 0);
  const exact = weights.map(w => w * 100 / total);
  const counts = exact.map(Math.floor);
  const order = counts.map((_, i) => i).sort((i, j) => (exact[j] - counts[j]) - (exact[i] - counts[i]));
  for (const i of order.slice(0, 100 - counts.reduce((a, b) => a + b, 0))) counts[i]++;
  const size_mix = sizes.map((k, i) => ({ bs: k * KB, pct: counts[i] })).filter(s => s.pct);
  return row({ name, read, bs: Math.max(...size_mix.map(s => s.bs)), size_mix, align: 4096 });
}
const qds = [1, 2, 3, 4];
const qSweep = (kib: number, seq: boolean) => qds.map(qd => write(kib + " KiB QD" + qd, { bs: kib * KB, qd, seq }));
const reader = () => stream("Foreground read", 4, 100, false);
const writer = (rate?: number) => stream("Background write", 1024, 0, true, rate || undefined);
const game = () => stream("Assets", 128, 100, false);
const download = () => stream("Download", 256, 0, true, 100);
const baseline = () => row({ name: "Unloaded 4 KiB read" });
export const loadSweep = (caps: number[]) => [baseline(), ...caps.map(rate =>
  concurrent("Read during " + (rate ? rate + " MB/s" : "unlimited") + " write", [reader(), writer(rate)]))];

function preset(id: string, name: string, summary: string, rows: Row[], options: Partial<Profile> = {}): Benchmark {
  return { ...base(name, rows, { gap_ms: 0, no_retest: true, ...(options.sync_q1 ? { tuning: { loop_mode: "batch" as const } } : {}), ...options }), id: "consumer-" + id, lane: "consumer", summary,
    sources: ["MapIO synthetic consumer workload. Parameters are editable engineering defaults."],
    caveats: ["Synthetic I/O, not an application trace. Record starting fill, temperature and cache state."] };
}

export function bursts(lo: number, hi: number, minIdle: number, maxIdle: number, count: number, seed: number, timed = false) {
  let state = seed >>> 0;
  function draw(a: number, b: number) {
    state = (Math.imul(state, 1664525) + 1013904223) >>> 0;
    return a + Math.floor((b - a + 1) * state / 4294967296);
  }
  return Array.from({ length: count }, (_, i) => {
    const amount = draw(lo, hi);
    const delay_s = i ? draw(minIdle, maxIdle) : 0;
    const name = "Burst " + (i + 1) + " · " + amount + (timed ? " s" : " MiB");
    return timed ? write(name, { secs: amount, delay_s }) : transfer(name, amount, { delay_s });
  });
}

export function recoveryRows(idles: number[], stressMiB: number, probeMiB: number, restress: boolean,
  trim = 0, trimDelay = 0, probe: "write" | "read" | "assets" | "mixed" | "small" | "copy" = "write") {
  const rows: Row[] = [];
  const sample = (name: string, delay_s: number) => probe === "write" ? transfer(name, probeMiB, { delay_s })
    : row({ name, delay_s, secs: 5, bs: probe === "assets" ? 128 * KB : probe === "copy" ? MB : 4 * KB,
      seq: probe === "copy", read: probe === "mixed" ? 70 : probe === "small" ? 0 : 100 });
  if (probe !== "write") rows.push(sample("Recovery baseline", 0));
  for (const [i, idle] of idles.entries()) {
    if (!i || restress || trim) rows.push(transfer("Stress " + (i + 1), stressMiB, { pre: true }));
    if (trim) {
      if (trimDelay) rows.push(idleStep({ name: "Wait before TRIM", delay_s: trimDelay }));
      rows.push(trimStep({ name: "Reclaim " + trim + "% of test span", trim_pct: trim }));
    }
    rows.push(sample("Recovery " + probe + " · " + idle + " s", idle));
  }
  return rows;
}

export const cipherLabels: Record<CipherSuite,string> = {
  xts128:"AES-XTS 128", xts256:"AES-XTS 256", gcm128:"AES-GCM 128", gcm256:"AES-GCM 256", cha_cha20_poly1305:"ChaCha20-Poly1305"
};
export function encryptionProfile(mib = 256, kib = 1024, sequential = true, passes = 1, seed?: number): Benchmark {
  const suites = Object.keys(cipherLabels) as CipherSuite[];
  const rounds = Array.from({length:passes},(_,i) => seed == null ? suites : shuffled(suites,seed+i));
  const control = (suffix:string) => transfer("Plain control · "+suffix,mib,{bs:kib*KB,seq:sequential});
  return preset("encryption","Host encryption and SSD writes",
    "Compare direct writes with software encryption on a new scratch file. The measured rounds write "+(mib*7*passes)+" MiB plus preparation. Existing volume encryption stays active.",
    rounds.flatMap(order=>[control("before"),...order.map(cipher => transfer(cipherLabels[cipher],mib,{bs:kib*KB,seq:sequential,cipher})),control("after")]),
    { size_mb:mib,repeat:1,sync_q1:true,seed,headline_policy:"median" });
}

export const consumerWorkloads: Benchmark[] = [
  encryptionProfile(),
  preset("transfer", "Consumer file transfer", "One 4 GiB sequential transfer at 1 MiB QD1.", [transfer("File transfer", 4096)]),
  preset("linked-copy", "Same-drive linked copy", "Read 4 GiB from the first half of a new test file and write each completed block to the other half. Aggregate bandwidth includes both directions.", [
    transfer("Linked 4 GiB copy", 8192, { seq: false, read: 50, dist: "paired-copy" }),
  ], { sync_q1: true }),
  preset("seq", "Sequential write scaling", "Compare 1 MiB and 128 KiB transfers at QD1 through QD4.", [...qSweep(1024, true), ...qSweep(128, true)]),
  preset("random", "Small random writes", "4 KiB write latency and throughput by queue depth.", qSweep(4, false)),
  preset("copies", "Concurrent file transfers", "Separate test files per stream. Compare aggregate QD4 with 1, 2 or 4 workers.",
    [[1,1],[2,1],[3,1],[4,1],[2,2],[1,4]].map(([threads, qd]) => transfer(threads + " × QD" + qd, 3072, { threads, qd, file_count: threads })), { size_mb: 12288 }),
  preset("desktop", "OS and desktop activity", "Compare small reads, mixed operations and paced background writes.", [
    baseline(), row({ name: "Random 70/30", read: 70 }), row({ name: "Background updates", read: 0, rate_iops: 500 }),
    mix("Small files", [4,16,64,128,1024], [50,25,15,8,2]), mix("Desktop", [4,16,64,128,1024], [30,15,20,20,15], 70),
  ]),
  preset("games", "Game install, patch and save", "Compare installation, localized overwrites and checkpoint durability.", [
    mix("Application install", [4,16,64,128], [25,25,25,25], 20),
    { ...mix("Game install", [128,256,512], [20,40,40], 10), dist: "sequential:90" },
    { ...mix("Game patch", [16,64,128,256], [20,30,30,20], 50), dist: "zoned:80/20", qd: 2 },
    { ...mix("Shader cache", [4,8,16,32], [40,30,20,10], 10), dist: "zipf:1.1" },
    row({ name: "Save checkpoint", bs: 16 * KB, read: 0, fsync_every: 32, burst: 32, burst_delay_us: 200000 }),
  ], { sync_q1: true }),
  preset("media", "Media and archive writes", "Explore paced capture, intermittent imports and scattered extraction.", [
    write("Video recording", { rate_mbps: 100 }), write("Photo import", { bs: 128 * KB, burst: 128, burst_delay_us: 250000 }),
    mix("Extract archive", [4,16,64,128,1024], [5,5,10,20,60]),
    ...[2,4].map(m => write(m + " MiB large transfers", { bs: m * MB })),
  ], { sync_q1: true }),
  preset("locality", "Out-of-order and localized writes", "Compare contiguous writes, shuffled windows, random chunks and frequent overwrites.", [
    write("Contiguous"), ...["shuffle:64","chunk:16","sequential:90","sequential:75","sequential:50","zoned:80/20","zipf:1.1","uniform"].map(dist => write(dist, { seq: false, dist })),
    write("Circular 256 MiB", { range_mb: 256 }),
  ]),
  preset("load", "Read latency during writes", "Measure foreground QD1 responsiveness against achieved background throughput.", loadSweep(rates)),
  preset("tasks", "Heavy multitasking", "Independent QD1 streams sharing one test span. Per-stream results show contention.", [
    concurrent("Browse and copy", [reader(), writer()]),
    concurrent("Game and download", [game(), download()]),
    concurrent("Gameplay capture", [writer(50), game(), stream("Updates", 4, 0, false)]),
    concurrent("Download and unpack", [download(), stream("Unpack", 128, 30, false)]),
    concurrent("Three downloads", [1,2,3].map(i => stream("Download " + i, 128, 0, true, 50))),
    concurrent("Content creation", [stream("Source", 1024, 100, true), writer(), stream("Metadata", 4, 70, false)]),
    concurrent("Heavy desktop", [writer(), stream("Desktop", 4, 70, false), stream("Updates", 64, 0, false)]),
  ]),
  preset("rates", "Incoming write rate sweep", "Compare offered and achieved MB/s, including unrestricted writes.", rates.map(rate => write(rate ? rate + " MB/s" : "Unlimited", { rate_mbps: rate || undefined }))),
  preset("bursts", "Repeated file copies", "Ten 5 GiB transfers with 10 s idle between copies. Writes 50 GiB plus preparation.", bursts(5120,5120,10,10,10,1)),
  preset("recovery", "Consumer write recovery", "4 GiB stress followed by 1 GiB probes at QD1. For measured cache capacity use Drive Profile.", recoveryRows(gaps.Quick,4096,1024,false)),
  preset("response", "Post-write read responsiveness", "Compare 4 KiB QD1 latency before and after writes. Gaps exclude time in earlier probes.", recoveryRows([0,1,5,10,15,30,60,120,300],4096,1024,true,0,0,"read")),
];
