import { BENCHMARKS } from "./index";
import { estimateSecs, type Profile } from "../benchProfile";
import type { Benchmark } from "./kit";
import type { ImportedRun } from "../charts/contracts";
import {
  boundReviewerWriteRate,
  REVIEWER_WRITE_RATE_CAP_MBPS,
  consumerSustainedWriteAndRecoveryForGap,
  consumerTransferSweep,
  enterpriseExpressSweep,
  enterpriseBlockSizeSweep,
  enterpriseBlockSizeSweepTotalQd32,
  enterpriseFourCorners,
  enterpriseIdleRecoveryForGap,
  enterpriseRandomMixedSweep,
  enterpriseRandomWriteRecheck,
  enterpriseSequentialSweep,
  enterpriseStrictSteadyState,
  enterpriseTailLatency,
  enterpriseSustainedRandomWrite,
  enterpriseWriteReadRecovery,
} from "./reviewer-profiles";

export type ReviewerStageAction = "run" | "import" | "prepared";

export interface ReviewerWorkflowStage {
  id: string;
  name: string;
  action: ReviewerStageAction;
  description: string;
  profile?: Profile;
  /** Evidence tokens required to resume beyond this preparation stage. */
  establishesEvidence?: string[];
  /** User may explicitly skip this result and still complete the required workflow. */
  optional?: boolean;
  /** Allowed importer tool IDs; empty/absent means no currently supported adapter. */
  importTools?: ImportedRun["tool"][];
  /** Named acquisition phase for a linked artifact; an operator phase note is required when set. */
  importPhase?: string;
  /** Source-method points which cannot be represented by the current MapIO stage config. */
  sourceOnlyNotes?: string[];
}

export interface ReviewerWorkflow {
  version: number;
  id: string;
  name: string;
  summary: string;
  source: string;
  stages: ReviewerWorkflowStage[];
}

const profiles = new Map<string, Benchmark>(BENCHMARKS.map((profile) => [profile.id, profile]));

function runStage(id: string, name: string, profileId: string, description: string): ReviewerWorkflowStage {
  const profile = profiles.get(profileId);
  if (!profile) throw new Error(`Reviewer workflow profile is missing: ${profileId}`);
  return { id, name, action: "run", description, profile: boundReviewerWriteRate(profile) };
}

function runProfileStage(id: string, name: string, profile: Profile, description: string): ReviewerWorkflowStage {
  return { id, name, action: "run", description, profile: boundReviewerWriteRate(profile) };
}

/** A conservative per-workflow upper bound for all MapIO host-write traffic in the connected profiles. */
export function reviewerWriteBudgetBytes(profiles: Profile[]): number | null {
  if (!profiles.length) return null;
  let total = 0;
  for (const profile of profiles) {
    const attempts = Math.max(1, profile.repeat) + 2; // configured passes, warmup, and one possible anomalous-point retest
    // Each attempt can create and fill a fresh file, including read-only matrices.
    total += Math.max(0, profile.size_mb) * 1024 ** 2 * attempts;
    for (const row of profile.rows) {
      if (row.read >= 100) continue;
      if (row.stop === "bytes" && row.stopVal && row.stopVal > 0) {
        const threads = Math.max(1, row.threads);
        const qd = Math.max(1, row.qd);
        const requestBytes = row.size_mix?.reduce((m, line) => Math.max(m, line.bs), row.bs) ?? row.bs;
        const budget = row.split_bytes
          ? Math.max(Math.ceil(row.stopVal * 1024 ** 2 / threads), requestBytes) * threads + requestBytes * threads
          : row.stopVal * 1024 ** 2 + requestBytes * threads * qd;
        total += budget * attempts;
        continue;
      }
      const rate = row.rate_mbps ?? (row.rate_iops && row.rate_iops > 0
        ? row.rate_iops * (row.size_mix?.reduce((m, line) => Math.max(m, line.bs), row.bs) ?? row.bs) / 1_000_000
        : null);
      if (rate == null || !Number.isFinite(rate) || rate <= 0) return null;
      const seconds = row.stop === "steady" ? (row.cap ?? 1800) : (row.secs ?? profile.secs);
      const requestBytes = row.size_mix?.reduce((m, line) => Math.max(m, line.bs), row.bs) ?? row.bs;
      const sizeMixFactor = Math.max(1, requestBytes / Math.max(1, row.bs));
      const perPassTraffic = rate * 1_000_000 * sizeMixFactor * (Math.max(0, seconds) + Math.max(0, row.ramp ?? 0))
        + Math.max(1, row.qd) * Math.max(1, row.threads) * requestBytes;
      total += perPassTraffic * attempts;
    }
  }
  return total;
}

/** Runtime estimate used by the workflow preflight; byte/ops/steady stops use their profile estimates and caps. */
export function reviewerRuntimeEstimateSecs(profiles: Profile[]): number {
  return profiles.reduce((total, profile) => total + estimateSecs(profile), 0);
}

export const REVIEWER_WORKFLOW_WRITE_BUDGET_MBPS = REVIEWER_WRITE_RATE_CAP_MBPS;

const importStage = (id: string, name: string, description: string, importTools: ImportedRun["tool"][], importPhase: string, optional = false): ReviewerWorkflowStage => ({ id, name, action: "import", description, importTools, importPhase, optional });
const preparedStage = (id: string, name: string, description: string): ReviewerWorkflowStage => ({ id, name, action: "prepared", description });

export const REVIEWER_WORKFLOWS: ReviewerWorkflow[] = [
  {
    version: 1,
    id: "toms-enterprise-express",
    name: "Tom's Hardware Enterprise · Express",
    summary: "A bounded file-based enterprise check using MapIO's existing four-corner and tail profiles.",
    source: "https://www.tomshardware.com/pc-components/ssds/how-we-test-enterprise-ssds-our-new-test-suite-pushes-enterprise-and-data-center-ssds-to-their-limits",
    stages: [
      { ...preparedStage("conditions", "Starting state", "Record capacity, fill level, firmware, negotiated PCIe link, cooling, and preparation already performed."), establishesEvidence: ["prep:conditions"] },
      runProfileStage("four-corners", "Four corners", enterpriseFourCorners, "Run 4K random read/write at total QD256 and 128K/1M sequential read/write at QD64. This is a file-backed MapIO adaptation."),
      runProfileStage("mixed-sweep", "Random and mixed workloads", enterpriseExpressSweep, "Bounded 4K sample at four queue depths; Enterprise Full contains the wider publication-style matrix."),
      runProfileStage("tail-latency", "Tail latency", enterpriseTailLatency, "Run 4K/8K random reads and writes at QD1/4/16 for two minutes each."),
    ],
  },
  {
    version: 2,
    id: "toms-enterprise-full",
    name: "Tom's Hardware Enterprise · Full",
    summary: "The complete staged enterprise workflow. Raw-device preparation and external results are recorded as such.",
    source: "https://www.tomshardware.com/pc-components/ssds/how-we-test-enterprise-ssds-our-new-test-suite-pushes-enterprise-and-data-center-ssds-to-their-limits",
    stages: [
      { ...preparedStage("erase-precondition", "Erase and random precondition", "Requires an externally prepared or explicitly named target. MapIO file preparation does not reproduce a full-drive secure erase or SPRandom."), establishesEvidence: ["prep:random"] },
      runProfileStage("steady-state", "Strict random-write steady state", enterpriseStrictSteadyState, "4K random writes at total QD256. Use five six-minute rounds, strict 2% range / 1% trend, and a three-hour cutoff; PTS verdict remains separately reported. File-based preparation is not full-drive PTS compliance."),
      runProfileStage("four-corners", "Four corners", enterpriseFourCorners, "Run 4K random read/write at total QD256 and 128K/1M sequential read/write at QD64. MapIO defaults are editable."),
      runProfileStage("mixed-sweep", "Random and mixed sweeps", enterpriseRandomMixedSweep, "Run 4K/8K random at six read/write ratios and 13 queue depths (QD1–4096), five measured seconds per point."),
      runProfileStage("block-size-sweep", "Block-size sweep", enterpriseBlockSizeSweep, "Sweep random reads and writes from 512 B through 1M at QD32×4, plus Tom's 512 B read at total QD256. On a volume with 4,096-byte sectors the 512 B to 2 KiB rows cannot run unbuffered; they are skipped and named with the results."),
      runProfileStage("block-size-sweep-total-qd32", "Block-size sweep · total QD32", enterpriseBlockSizeSweepTotalQd32, "Article-shaped variant: one worker at total QD32, 512 B–1M random reads and writes. Kept separate from the QD32×4 profile. Rows below a 4Kn volume's sector are skipped and named."),
      runProfileStage("tail-latency", "Tail latency", enterpriseTailLatency, "Run two-minute 4K/8K random read/write points at QD1/4/16; each percentile is shown only when its operation count supports it."),
      runProfileStage("random-recheck", "Long-gap random-write recheck", enterpriseRandomWriteRecheck, "After a labeled one-hour idle interval, repeat 4K random write at total QD256 and compare it with the prior measurement."),
      { ...preparedStage("sequential-precondition", "Sequential preparation", "MapIO file-backed preparation does not erase and refill the entire device. Record any external preparation."), establishesEvidence: ["prep:sequential"] },
      runProfileStage("sequential-sweep", "Sequential sweep", enterpriseSequentialSweep, "Run 128K and 1M sequential read/write at 13 queue depths (QD1–4096)."),
      runProfileStage("sustained-random-write", "Sustained random writes", enterpriseSustainedRandomWrite, "Run steady 4K random writes at total QD256 for one hour and inspect the retained time series. Telemetry is enabled for this reviewer stage."),
      runProfileStage("write-read-recovery", "Write-to-read recovery", enterpriseWriteReadRecovery, "Run a 30-second ramp, two measured minutes of 4K QD256 writes, then four minutes of QD1 random reads in the same saved stage."),
      ...[0, 5, 15, 60, 300].map((gap) => runProfileStage(`idle-recovery-${gap}s`, `Idle recovery · ${gap}s`, enterpriseIdleRecoveryForGap(gap), `For this independent recovery interval, condition with one minute of 4K QD256 writes, idle ${gap} seconds, then measure a 10-second 4K QD256 write burst. Telemetry is enabled.`)),
      runStage("database-patterns", "Database patterns", "database-patterns", "Run log, mixed OLTP, and scan patterns from the existing MapIO profile."),
      runStage("checkpoint", "Checkpoint save and restore", "mlperf-checkpoint-8b", "MapIO pattern approximation. The workload requires sufficient free space and is not an MLPerf result."),
      runStage("review-checkpoint-pilot", "Review-shaped checkpoint pilot", "tom-checkpoint-pilot", "A 4 GiB pilot with eight workers issuing 1 MiB requests against one MapIO file-backed range. It keeps the review's worker count and transfer size but scales down its 105 GiB dataset."),
      runStage("review-checkpoint-8b", "Review-shaped checkpoint · 8B class", "tom-checkpoint-8b", "Article-sized 105 GiB save and restore with eight 1 MiB workers. MapIO requires at least twice the file size in free space; restore concurrency is an explicit assumption."),
      runStage("review-checkpoint-70b", "Review-shaped checkpoint · 70B class", "tom-checkpoint-70b", "Article-sized 912 GiB save and restore with 64 1 MiB workers. MapIO requires at least twice the file size in free space; restore concurrency is an explicit assumption."),
      importStage("checkpoint-baseline-read", "Checkpoint interference · baseline reads", "Import the paced foreground read result captured alone before checkpoint writes begin. Generic normalized JSON v1 supports complete phase metadata.", ["fio", "diskspd", "iometer", "ssd-iq", "elbencho", "normalized-run"], "baseline-read-alone"),
      importStage("checkpoint-concurrent-write", "Checkpoint interference · concurrent writes", "Import foreground reads with checkpoint writes concurrent. Include both result rows and structured phase metadata in normalized JSON v1.", ["fio", "diskspd", "iometer", "ssd-iq", "elbencho", "normalized-run"], "concurrent-checkpoint-write"),
      importStage("checkpoint-post-write-recovery", "Checkpoint interference · post-write recovery", "Import the same paced foreground reads after checkpoint writers stop; include recovery interval and conditions in normalized JSON v1.", ["fio", "diskspd", "iometer", "ssd-iq", "elbencho", "normalized-run"], "post-write-read-recovery"),
    ],
  },
  {
    version: 2,
    id: "toms-consumer",
    name: "Tom's Hardware Consumer",
    summary: "A mix of native MapIO approximations and imports from the reviewer's application tools.",
    source: "https://www.tomshardware.com/pc-components/ssds/teamgroup-ga-pro-2tb-ssd-review/2",
    stages: [
      { ...preparedStage("consumer-conditions", "Test conditions", "Record secondary-drive setup, fill level, cooling, firmware, and platform."), establishesEvidence: ["prep:conditions"] },
      runStage("consumer-cdm-native", "CrystalDiskMark-pattern synthetic tests", "cdm-read-write", "MapIO engine settings approximate the CrystalDiskMark pattern and remain labeled by the actual MapIO engine."),
      runProfileStage("consumer-transfer", "Transfer-size sweep", consumerTransferSweep, "Run MapIO's sequential transfer-size sweep. This does not reproduce Tom's custom 50 GB DiskBench dataset, which must be imported."),
      ...[0, 5, 15, 60, 300].map((gap) => runProfileStage(`consumer-write-recovery-${gap}s`, `15-minute write · ${gap}s idle read recovery`, consumerSustainedWriteAndRecoveryForGap(gap), `Write sequentially for 15 minutes, idle for ${gap} seconds, then measure a 10-second 4K QD1 random-read recovery probe. Each gap is an independent, repeatable MapIO approximation with temperature telemetry.`)),
      importStage("consumer-pcmark10", "Optional external · PCMark 10", "Optional consumer workload result. Select an imported PCMark 10 artifact and describe its run preset and conditions.", ["pcmark10"], "pcmark10-application-result", true),
      importStage("consumer-3dmark", "Optional external · 3DMark Storage", "Optional storage test result. Select an imported 3DMark artifact and describe its test and conditions.", ["3dmark"], "3dmark-storage-result", true),
      importStage("consumer-atto", "Optional external · ATTO", "Optional result. MapIO currently has no verified ATTO importer, so this stage may be skipped.", [], "atto-result", true),
      importStage("consumer-cdm", "Optional external · CrystalDiskMark", "Optional CrystalDiskMark application result. Select a normalized CrystalDiskMark import and note its profile/settings.", ["crystaldiskmark"], "crystaldiskmark-application-result", true),
      importStage("consumer-diskbench", "Optional external · DiskBench", "Optional result. MapIO currently has no verified DiskBench importer, so this stage may be skipped.", [], "diskbench-result", true),
      importStage("consumer-power-ps5", "Optional external · power or PS5", "Optional separately measured power or console-transfer result. MapIO has no verified importer for these records, so this stage may be skipped.", [], "power-or-ps5-result", true),
    ],
  },
  {
    version: 1,
    id: "pcper-paced-qos",
    name: "PC Perspective · Paced QoS",
    summary: "Fixed offered-load comparison for random 4K and 8K read/write mixtures. The IOPS ladder must be shared across drives.",
    source: "https://pcper.com/2016/07/the-micron-9100-max-2-4tb-u-2-enterprise-ssd-review-p3700-killer/5/",
    stages: [
      { ...preparedStage("qos-pilot", "Pilot and freeze offered-load ladder", "Set one absolute IOPS ladder from the slowest pilot and freeze it for every drive in this comparison."), establishesEvidence: ["prep:qos-ladder"] },
      runStage("qos-4k-mix", "4K paced 70/30", "fio-randrw-70-30", "Configure fixed-interval arrivals and the shared absolute IOPS ladder before starting."),
      runStage("qos-4k-write", "4K paced write-only", "pts-latency", "Configure fixed-interval arrivals and the shared absolute IOPS ladder before starting."),
      runStage("qos-8k-mix", "8K paced 70/30", "fio-randrw-70-30", "Use the same offered-load ladder across drives. Check that the selected base profile uses 8K operations."),
      runStage("qos-8k-write", "8K paced write-only", "pts-latency", "Use the same offered-load ladder across drives. Check that the selected base profile uses 8K operations."),
    ],
  },
];

export function reviewerWorkflow(id: string): ReviewerWorkflow | undefined {
  return REVIEWER_WORKFLOWS.find((workflow) => workflow.id === id);
}
