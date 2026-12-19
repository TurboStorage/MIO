// fio's t/io_uring (text, one line per second) and xNVMe's xnvmeperf (text). Both print throughput only.
import type { ImportedRun } from "../charts/contracts";
import { BYTES_PER_MIB, mkRow, mkRun, num, parseSi } from "./common";

/** t/io_uring: "submitter=0, ... QD=128" header lines and "IOPS=1.23M, BW=4.80GiB/s, IOS/call=32/31" per second. */
export function parseIoUring(text: string, fileName: string): ImportedRun {
  const lines = text.split(/\r?\n/);
  const qd = num(/\bQD=(\d+)/.exec(text)?.[1]) || 1;
  const threads = new Set([...text.matchAll(/submitter=(\d+)/g)].map((m) => m[1])).size || 1;
  const polled = /polled=1/.test(text);
  const iv: { iops: number; mibs: number }[] = [];
  for (const l of lines) {
    const m = /\bIOPS=([\d.]+\s*[kKM]?)\s*,\s*BW=([\d.]+)\s*(KiB|MiB|GiB)\/s/.exec(l);
    if (!m || /Maximum/i.test(l)) continue;
    iv.push({ iops: parseSi(m[1]), mibs: num(m[2]) * ({ KiB: 1 / 1024, MiB: 1, GiB: 1024 } as Record<string, number>)[m[3]] });
  }
  const mx = /Maximum IOPS=([\d.]+\s*[kKM]?)/.exec(text)?.[1];
  if (!iv.length) throw new Error(`${fileName}: no "IOPS=..., BW=..." lines`);
  const mean = iv.reduce((s, x) => s + x.iops, 0) / iv.length;
  const mibs = iv.reduce((s, x) => s + x.mibs, 0) / iv.length;
  const bs = mibs > 0 && mean > 0 ? Math.round((mibs * 1048576) / mean / 512) * 512 : 0;
  const row = mkRow({
    name: `t/io_uring QD${qd}${polled ? " polled" : ""}`,
    bs,
    qd,
    threads,
    iops: mean,
    mbps: mibs * BYTES_PER_MIB,
    ios: Math.round(mean * iv.length),
  });
  const p = [...text.matchAll(/\b(50|99|99\.9)(?:\.\d+)?th=\[?\s*(\d+)\]?/g)];
  void p;
  return mkRun("fio-t-io_uring", "unknown (output has no version)", fileName, [row], [
    `Mean of ${iv.length} one-second IOPS/BW lines${mx ? ` (the tool's own Maximum IOPS=${mx} is not used)` : ""}; BW is truncated to whole MiB/s by the tool, so block size is derived as BW / IOPS (rounded to 512 B) and is approximate.`,
    "t/io_uring prints throughput; its latency percentiles use TSC/nsec/usec units that depend on the data, so none are imported: the histogram is empty. Reads only unless -w was used (not recorded in the text): shown as 100% read, random.",
    "IOPS counts SQEs the kernel accepted minus errors, not reaped completions.",
  ]);
}

/** xnvmeperf: per-device lines with IOPS and MiB/s and an "elapsed: X s" line. */
export function parseXnvmePerf(text: string, fileName: string): ImportedRun {
  if (/xnvme perf run/i.test(text)) return parseXnvmePerfRun(text, fileName);
  const rows = [];
  for (const l of text.split(/\r?\n/)) {
    const m = /^\s*(\S+)\s*[,:|]?.*?\bIOPS\D{0,4}?([\d.]+).*?MiB\/s\D{0,4}?([\d.]+)/i.exec(l);
    if (!m || /^Time\b/i.test(l) || /^\d+(?:\.\d+)?,/.test(l)) continue;
    rows.push(mkRow({ name: m[1], iops: num(m[2]), mbps: num(m[3]) * BYTES_PER_MIB }));
  }
  const el = /elapsed:?\s*([\d.]+)\s*s/i.exec(text)?.[1];
  const bs = /\b(?:iosize|bs|--iosize)[=:\s]+(\d+)/i.exec(text)?.[1];
  const qd = /\b(?:qdepth|--qdepth)[=:\s]+(\d+)/i.exec(text)?.[1];
  for (const r of rows) {
    if (bs) r.bs = num(bs);
    else if (r.iops > 0) r.bs = Math.round(r.mbps / r.iops / 512) * 512;
    if (qd) r.qd = num(qd);
    if (el) r.ios = Math.round(r.iops * num(el));
  }
  const ver = /xnvme(?:perf)?\s+v?(\d+\.\d+(?:\.\d+)?)/i.exec(text)?.[1] ?? "unknown";
  return mkRun("xnvme", ver, fileName, rows, [
    "xnvmeperf reports no latency of any kind: no average, percentiles or histogram (empty). Elapsed time includes the drain after the run, so IOPS is slightly low versus a strict wall-clock window.",
    "Block size is taken from the printed iosize when present, otherwise derived as MiB/s / IOPS (approximate). I/O count = IOPS x elapsed. (An xnvme_fio run is fio output: import its fio JSON instead.)",
  ]);
}

/** xnvme 0.8 `xnvme perf run`: an argument echo ("- io pattern: randread", "- queue depth: 32", "- io size: 4096") and a table
 *  " Device  CPUs  IOPS  MiB/s  Failed" with one line per device and a Total line. */
function parseXnvmePerfRun(text: string, fileName: string): ImportedRun {
  const arg = (label: string) => new RegExp(`^- ${label}:\\s*(.+)$`, "m").exec(text)?.[1]?.trim();
  const pattern = arg("io pattern") ?? "";
  const bs = num(arg("io size"));
  const qd = num(arg("queue depth")) || 1;
  const runtime = num(arg("runtime"));
  const elapsed = num(/\(elapsed:\s*([\d.]+)\s*s\)/i.exec(text)?.[1]) || runtime;
  const cpus = num(/^- CPUs:.*\(total:\s*(\d+)\)/m.exec(text)?.[1]) || 1;
  const rows = [];
  let failed = 0;
  for (const l of text.split(/\r?\n/)) {
    const m = /^\s*(\S+)\s+(\d+)\s+([\d.]+)\s+([\d.]+)\s+(\d+)\s*$/.exec(l);
    if (!m || /^Total/i.test(l.trim())) continue;
    failed += num(m[5]);
    rows.push(mkRow({
      name: m[1],
      bs,
      qd,
      threads: cpus,
      read_pct: /write/i.test(pattern) ? 0 : 100,
      seq: !/rand/i.test(pattern),
      iops: num(m[3]),
      mbps: num(m[4]) * BYTES_PER_MIB,
      ios: Math.round(num(m[3]) * elapsed),
    }));
  }
  const ver = /xnvme perf run \(v?(\d+\.\d+(?:\.\d+)?)/i.exec(text)?.[1] ?? "unknown";
  const notes = [
    "xnvme perf run reports no latency of any kind: no average, percentiles or histogram (empty). I/O count = IOPS x elapsed. Block size, queue depth and pattern come from the printed argument echo; MiB/s x 1.048576 = MB/s.",
  ];
  if (failed > 0) notes.push(`${failed} failed I/Os are printed in the Failed column: treat this result as invalid.`);
  return mkRun("xnvme", ver, fileName, rows, notes);
}
