import type { DiskFrame } from "./types";
import { bsName, loadSaved, saveProfiles, type Profile, type Row } from "./benchProfile";
import { row } from "./benchmarks/kit";
import { normDrive } from "./drivePick";

export interface CapturedSample {
  t: number;
  r_bps: number;
  w_bps: number;
  r_iops: number;
  w_iops: number;
  qd_avg: number;
  qd_peak: number;
  size_avg: number;
  seq_pct: number;
}

export interface WorkloadBaseline {
  id: string;
  name: string;
  sourceDrive: string; // "ALL" or "C:" etc.
  startedAt: number;
  durationS: number;
  totalRead: number;
  totalWrite: number;
  avgBps: number;
  peakBps: number;
  avgIops: number;
  avgQd: number;
  avgSeqPct: number;
  avgBs: number;
  profile: Profile;
}

const KB = 1024;
const MB = 1024 * KB;
const STD_SIZES = [4 * KB, 8 * KB, 16 * KB, 32 * KB, 64 * KB, 128 * KB, 256 * KB, 512 * KB, MB];

function snapBlockSize(bytes: number): number {
  if (!Number.isFinite(bytes) || bytes <= 0) return 4 * KB;
  let best = STD_SIZES[0];
  let bestDist = Infinity;
  for (const s of STD_SIZES) {
    const d = Math.abs(Math.log2(bytes) - Math.log2(s));
    if (d < bestDist) {
      bestDist = d;
      best = s;
    }
  }
  return best;
}

/** Synthesizes a replayable MapIO benchmark Profile from a recorded sequence of 1s disk samples. */
export function buildProfileFromSamples(name: string, sourceDrive: string, samples: CapturedSample[]): WorkloadBaseline {
  const durationS = Math.max(1, samples.length);
  let totalRead = 0;
  let totalWrite = 0;
  let peakBps = 0;
  let sumIops = 0;
  let sumQd = 0;
  let weightedSeq = 0;
  let weightedBs = 0;
  let activeCount = 0;

  for (const s of samples) {
    const tot = s.r_bps + s.w_bps;
    totalRead += s.r_bps;
    totalWrite += s.w_bps;
    if (tot > peakBps) peakBps = tot;
    sumIops += s.r_iops + s.w_iops;
    sumQd += s.qd_avg;
    if (tot > 4096) {
      weightedSeq += s.seq_pct * tot;
      weightedBs += (s.size_avg || 4096) * tot;
      activeCount++;
    }
  }

  const totalBytes = totalRead + totalWrite;
  const avgBps = totalBytes / durationS;
  const avgIops = sumIops / durationS;
  const avgQd = sumQd / durationS;
  const avgSeqPct = totalBytes > 0 ? weightedSeq / totalBytes : 0;
  const avgBs = totalBytes > 0 ? weightedBs / totalBytes : 4 * KB;

  // Group contiguous active samples into distinct workload phases (by seq/rnd, read-heavy/write-heavy/mix, and block-size band)
  interface PhaseAcc {
    seq: boolean;
    rwBand: "r" | "w" | "m";
    bsBand: "sm" | "md" | "lg";
    secs: number;
    rBytes: number;
    wBytes: number;
    qdSum: number;
    bsWeighted: number;
  }

  const phases: PhaseAcc[] = [];
  for (const s of samples) {
    const tot = s.r_bps + s.w_bps;
    if (tot < 4096) continue;
    const seq = s.seq_pct >= 55;
    const rShare = s.r_bps / tot;
    const rwBand: "r" | "w" | "m" = rShare >= 0.8 ? "r" : rShare <= 0.2 ? "w" : "m";
    const bs = snapBlockSize(s.size_avg || 4 * KB);
    const bsBand: "sm" | "md" | "lg" = bs <= 16 * KB ? "sm" : bs <= 128 * KB ? "md" : "lg";
    const prev = phases[phases.length - 1];
    if (prev && prev.seq === seq && prev.rwBand === rwBand && prev.bsBand === bsBand) {
      prev.secs += 1;
      prev.rBytes += s.r_bps;
      prev.wBytes += s.w_bps;
      prev.qdSum += Math.max(1, s.qd_avg);
      prev.bsWeighted += bs * tot;
    } else {
      phases.push({
        seq,
        rwBand,
        bsBand,
        secs: 1,
        rBytes: s.r_bps,
        wBytes: s.w_bps,
        qdSum: Math.max(1, s.qd_avg),
        bsWeighted: bs * tot,
      });
    }
  }

  // Merge tiny 1s blips or keep top 8 heaviest phases if there are many
  let kept = phases.filter((p) => p.secs >= 2 || phases.length <= 4);
  if (!kept.length) kept = phases;
  if (kept.length > 8) {
    kept = [...kept].sort((a, b) => b.rBytes + b.wBytes - (a.rBytes + a.wBytes)).slice(0, 8);
  }

  const rows: Row[] = kept.length
    ? kept.map((p, idx) => {
        const tot = Math.max(1, p.rBytes + p.wBytes);
        const bs = snapBlockSize(p.bsWeighted / tot);
        const readPct = Math.round((p.rBytes / tot) * 100);
        const qd = Math.max(1, Math.round(p.qdSum / p.secs));
        const secs = Math.max(3, p.secs);
        const rwLbl = readPct >= 95 ? "read" : readPct <= 5 ? "write" : `${readPct}% read`;
        return row({
          name: `Phase ${idx + 1} · ${p.seq ? "SEQ" : "RND"} ${bsName(bs)} Q${qd} ${rwLbl}`,
          seq: p.seq,
          bs,
          read: readPct,
          qd,
          threads: 1,
          secs,
          stop: "time",
        });
      })
    : [
        row({
          name: `Captured baseline · ${avgSeqPct >= 55 ? "SEQ" : "RND"} ${bsName(snapBlockSize(avgBs))} Q${Math.max(1, Math.round(avgQd))}`,
          seq: avgSeqPct >= 55,
          bs: snapBlockSize(avgBs),
          read: totalBytes > 0 ? Math.round((totalRead / totalBytes) * 100) : 100,
          qd: Math.max(1, Math.round(avgQd)),
          threads: 1,
          secs: Math.max(5, durationS),
          stop: "time",
        }),
      ];

  // Size the temp benchmark file sensibly based on observed volume (1024..4096 MB)
  const size_mb = Math.max(1024, Math.min(4096, Math.ceil(totalBytes / MB / 512) * 512 || 1024));
  const cleanName = name.trim() || `Baseline (${sourceDrive === "ALL" ? "All drives" : sourceDrive}) ${new Date().toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" })}`;

  const profile: Profile = {
    name: cleanName,
    size_mb,
    secs: Math.max(5, Math.round(durationS / Math.max(1, rows.length))),
    repeat: 1,
    gap_ms: 250,
    unbuffered: true,
    write_through: true,
    pattern: "random",
    rows,
  };

  return {
    id: `wl_${Date.now().toString(36)}`,
    name: cleanName,
    sourceDrive,
    startedAt: samples[0]?.t ?? Date.now(),
    durationS,
    totalRead,
    totalWrite,
    avgBps,
    peakBps,
    avgIops,
    avgQd,
    avgSeqPct,
    avgBs: activeCount > 0 ? avgBs : 4 * KB,
    profile,
  };
}

const BASELINE_KEY = "mapio.workload.baselines";

export function loadBaselines(): WorkloadBaseline[] {
  try {
    const v = JSON.parse(localStorage.getItem(BASELINE_KEY) ?? "[]");
    return Array.isArray(v) ? v : [];
  } catch {
    return [];
  }
}

export function saveBaseline(b: WorkloadBaseline): void {
  try {
    const prev = loadBaselines().filter((x) => x.id !== b.id);
    localStorage.setItem(BASELINE_KEY, JSON.stringify([b, ...prev].slice(0, 30)));
  } catch {
    /* storage unavailable */
  }
  // Also save directly into MapIO saved benchmark profiles so it's always pickable in "Load a profile…"
  const saved = loadSaved().filter((p) => p.name !== b.profile.name);
  saveProfiles([b.profile, ...saved]);
  // Persist as current active benchmark profile & notify BenchRunner
  try {
    localStorage.setItem("mapio.profile.current", JSON.stringify(b.profile));
  } catch {
    /* storage unavailable */
  }
  window.dispatchEvent(new CustomEvent("mapio-load-profile", { detail: b }));
}

export function aggregateDiskSample(disks: DiskFrame[], sourceDrive: string): CapturedSample {
  const picked =
    sourceDrive === "ALL"
      ? disks
      : disks.filter((d) => d.letters.some((l) => normDrive(l) === normDrive(sourceDrive)));
  let r_bps = 0;
  let w_bps = 0;
  let r_iops = 0;
  let w_iops = 0;
  let qd_avg = 0;
  let qd_peak = 0;
  let seqW = 0;
  let bsW = 0;
  for (const d of picked) {
    const n = d.now;
    const tot = n.r_bps + n.w_bps;
    r_bps += n.r_bps;
    w_bps += n.w_bps;
    r_iops += n.r_iops;
    w_iops += n.w_iops;
    qd_avg += n.qd_avg;
    qd_peak = Math.max(qd_peak, n.qd_peak);
    seqW += n.seq_pct * tot;
    bsW += (n.size_avg || 4096) * tot;
  }
  const tot = r_bps + w_bps;
  return {
    t: Date.now(),
    r_bps,
    w_bps,
    r_iops,
    w_iops,
    qd_avg,
    qd_peak,
    size_avg: tot > 0 ? bsW / tot : 0,
    seq_pct: tot > 0 ? seqW / tot : 0,
  };
}
