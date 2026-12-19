// CrystalDiskMark text result importer (pure). Handles the GUI's copied result text and the compare-script engine text
// ("SEQ 1MiB (Q= 8, T= 1): 7361.538 MB/s [ 7020.5 IOPS] < 1139.00 us>"). CDM keeps best-of-N per test and the minimum latency.
import type { ImportedRow, ImportedRun } from "../charts/contracts";
import { BYTES_PER_MB, mkRow, mkRun, num } from "./common";
import { parseSize } from "./fio";

const LINE = /^\s*(SEQ|RND|Sequential|Random)\s+(\d+\s*[KMG]i?B)\s*\(\s*Q=\s*(\d+),\s*T=\s*(\d+)\)\s*:\s*([\d.]+)\s*MB\/s\s*(?:\[\s*([\d.]+)\s*IOPS\])?\s*(?:<\s*([\d.]+)\s*us>)?/i;
const OLD = /^\s*(Sequential|Random)\s+(Read|Write)\s*\(\s*Q=\s*(\d+)\s*,\s*T=\s*(\d+)\)\s*:\s*([\d.]+)\s*MB\/s\s*(?:\[\s*([\d.]+)\s*IOPS\])?\s*(?:<\s*([\d.]+)\s*us>)?/i;

export function parseCdm(text: string, fileName: string): ImportedRun {
  const ver = /CrystalDiskMark\s+([\d.]+(?:\s*(?:x64|x86|ARM64))?)/i.exec(text)?.[1]?.trim();
  if (!ver) throw new Error(`${fileName}: no "CrystalDiskMark <version>" header`);
  let dir = "Read";
  let readPct = 100;
  const rows: ImportedRow[] = [];
  for (const raw of text.replace(/^\ufeff/, "").split(/\r?\n/)) {
    const sec = /^\s*\[(Read|Write|Mix)\]/i.exec(raw);
    if (sec) {
      dir = sec[1][0].toUpperCase() + sec[1].slice(1).toLowerCase();
      readPct = dir === "Read" ? 100 : dir === "Write" ? 0 : 70;
      continue;
    }
    const m = LINE.exec(raw);
    const o = m ? null : OLD.exec(raw);
    if (!m && !o) continue;
    const seq = /^s/i.test((m ?? o)![1]);
    const bs = m ? parseSize(m[2].replace(/\s+/g, "")) : 0;
    const d = o ? o[2] : dir;
    const c = (m ?? o)!;
    const row = mkRow({
      name: m ? `${seq ? "SEQ" : "RND"} ${m[2].replace(/\s+/g, "")} Q${c[3]} T${c[4]} ${d}` : `${seq ? "SEQ" : "RND"} ${d} Q${c[3]} T${c[4]}`,
      bs,
      qd: num(c[3]),
      threads: num(c[4]),
      read_pct: o ? (/read/i.test(d) ? 100 : 0) : readPct,
      seq,
      iops: num(c[6]),
      mbps: num(c[5]) * BYTES_PER_MB, // CrystalDiskMark reports decimal MB/s
    });
    if (c[7]) row.lat_avg_us = num(c[7]);
    rows.push(row);
  }
  return mkRun("crystaldiskmark", ver, fileName, rows, [
    "CrystalDiskMark prints one score per test: the best pass's MB/s and the minimum latency over the counted passes (not necessarily from the same pass). No distribution, percentiles or I/O count: the histogram is empty.",
    "Latency in the '< N us>' column is the average latency DiskSpd reports, not a tail. MB/s is decimal.",
    "I/O count is unknown (not printed), so it is 0 here.",
  ]);
}
