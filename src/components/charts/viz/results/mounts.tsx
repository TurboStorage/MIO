// Where the benchmark-results visualizations appear in the app. Each mount decides from the saved data whether its view
// has anything to show, and renders nothing otherwise (no empty boxes). The views are lazy-loaded by their callers.
import type { BenchResult, BenchRun, RunDiff } from "../../../../types";
import { hasResult } from "../../../../benchValidity";
import { AbDiffRidge } from "./AbDiffRidge";
import { DriveFingerprint } from "./DriveFingerprint";
import { DriveMapVolume } from "./DriveMapVolume";
import { LatencySpectrogram } from "./LatencySpectrogram";
import { PercentileSkyline } from "./PercentileSkyline";
import { QdSweepCurves } from "./QdSweepCurves";
import { PassDrift, WorkerFairness } from "./WorkerFairness";
import { runFromHist } from "./skylineData";
import { qdPoints } from "./qdSweepData";

const hasHist = (r: BenchResult) => Array.isArray(r.hist64) && r.hist64.length > 0;

/** Row detail, Series tab: the per-second latency heatmap and 3D waterfall (falls back to the whole-row histogram). */
export function RowLatencySpectrogram({ row }: { row: BenchResult }) {
  const hasSeconds = Array.isArray(row.lat_per_s) && row.lat_per_s.length > 0;
  if (!hasSeconds && !hasHist(row)) return null;
  return <LatencySpectrogram lps={hasSeconds ? row.lat_per_s : null} hist={hasHist(row) ? row.hist64 : null} title={`Latency spectrogram · ${row.name}`} />;
}

/** Row detail, Workers tab: the share of ops per worker against the mean, with the fastest and slowest spread. */
export function RowWorkerFairness({ row }: { row: BenchResult }) {
  if (!Array.isArray(row.workers) || row.workers.length < 2) return null;
  return <WorkerFairness workers={row.workers} title={`Worker fairness · ${row.name}`} />;
}

/** Row detail, Passes tab: pass-to-pass band, mean and trend for the measured passes. */
export function RowPassDrift({ row }: { row: BenchResult }) {
  if (!Array.isArray(row.pass_detail) || row.pass_detail.length < 2) return null;
  return <PassDrift passes={row.pass_detail} metric="mbps" title={`Pass drift · ${row.name}`} />;
}

/** Run level: every row with a whole-row histogram, as percentile staircases on one log axis. */
export function RunPercentileSkyline({ results }: { results: BenchResult[] }) {
  const runs = results.filter(hasHist).map((r) => runFromHist(r.name, r.hist64));
  if (runs.length === 0) return null;
  return <PercentileSkyline runs={runs} title="Percentile skyline, every row of this run" />;
}

/** Run level: one glyph per row (fixed scales), so rows of one drive read side by side. */
export function RunDriveFingerprint({ results }: { results: BenchResult[] }) {
  const measured = results.filter((r) => hasResult(r.flags));
  if (measured.length === 0) return null;
  return <DriveFingerprint rows={measured} title="Drive fingerprint, one glyph per row" />;
}

/** Run level: the queue-depth sweep (IOPS, Little's law and mean latency) when the rows span two or more depths. */
export function RunQdSweep({ results }: { results: BenchResult[] }) {
  const pts = qdPoints(results);
  if (new Set(pts.map((p) => p.outstanding)).size < 2) return null;
  return <QdSweepCurves rows={results} title="QD sweep, this run" />;
}

/** Run level: the drive-map preset's QD x read-mix x block-size volume. Skipped cells are listed as the run saved them. */
export function RunDriveMap({ run }: { run: Pick<BenchRun, "method" | "results" | "skipped_cells"> }) {
  if (run.method !== "drive-map" || run.results.length === 0) return null;
  // The engine saves the skips on the run record, not on each row (reading the rows showed none, ever).
  const skipped = run.skipped_cells ?? [];
  return (
    <>
      <DriveMapVolume rows={run.results.filter((r) => hasResult(r.flags))} skipped={null} metric="lat" title="Drive map volume (p99 latency per cell)" />
      {skipped.length > 0 && (
        <div className="small dim">
          Skipped by the planner (not run): {skipped.join("; ")}
        </div>
      )}
    </>
  );
}

/** A/B compare: the difference ridge of every matched row, and the percentile skyline of one matched pair. */
export function CompareExtras({
  a,
  b,
  diffs,
  pairs,
  pairIndex,
}: {
  a: BenchResult[];
  b: BenchResult[];
  diffs: RunDiff[] | null;
  pairs: { a: BenchResult; b: BenchResult }[];
  pairIndex: number;
}) {
  const pair = pairs[Math.min(Math.max(0, pairIndex), pairs.length - 1)] ?? null;
  const skyline = pair && hasHist(pair.a) && hasHist(pair.b) ? [runFromHist(`A: ${pair.a.name}`, pair.a.hist64), runFromHist(`B: ${pair.b.name}`, pair.b.hist64)] : null;
  return (
    <>
      {pairs.length > 0 && <AbDiffRidge a={a} b={b} diffs={diffs} title="A/B difference ridge, matched rows" />}
      {skyline && <PercentileSkyline runs={skyline} title={`Percentile skyline, ${pair?.a.name}: A against B`} />}
    </>
  );
}
