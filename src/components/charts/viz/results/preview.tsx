// Dev-only preview for the results views, on REAL fixtures (scripts/checks/fixtures/compare/*.json), fetched at run
// time so nothing here enters the app bundle. Open: http://127.0.0.1:5199/src/components/charts/viz/results/preview.html
import { StrictMode, useEffect, useState } from "react";
import { createRoot } from "react-dom/client";
import type { BenchResult, RunDiff } from "../../../../types";
import { AbDiffRidge } from "./AbDiffRidge";
import { DriveFingerprint } from "./DriveFingerprint";
import { DriveMapVolume } from "./DriveMapVolume";
import { LatencySpectrogram } from "./LatencySpectrogram";
import { PercentileSkyline } from "./PercentileSkyline";
import { QdSweepCurves } from "./QdSweepCurves";
import { PassDrift, WorkerFairness } from "./WorkerFairness";
import { runFromHist } from "./skylineData";
import "../../../../styles.css";
import { ChartExport, type ChartRows } from "../../../ChartExport";

interface Fixture {
  results: BenchResult[];
  diffs?: RunDiff[];
}

const BASE = "/scripts/checks/fixtures/compare/";

async function load(name: string): Promise<Fixture> {
  const r = await fetch(BASE + name);
  if (!r.ok) throw new Error(`${name}: HTTP ${r.status}`);
  return (await r.json()) as Fixture;
}

function Section({ title, rows, children }: { title: string; rows?: () => ChartRows | null; children: React.ReactNode }) {
  return (
    <section style={{ marginBottom: "var(--sp-4)", display: "grid", gap: "var(--sp-2)" }}>
      <div className="cb-head"><h2 style={{ fontSize: "var(--fs-lg)", margin: "0 0 var(--sp-1)", color: "var(--text)" }}>{title}</h2><ChartExport title={title} rows={rows} /></div>
      {children}
    </section>
  );
}

function App() {
  const [data, setData] = useState<{ native: Fixture; mapA: Fixture; mapB: Fixture } | null>(null);
  const [err, setErr] = useState<string | null>(null);
  useEffect(() => {
    Promise.all([load("sample-win-native-result.json"), load("sample-old-01.json"), load("sample-old-07.json")])
      .then(([native, mapA, mapB]) => setData({ native, mapA, mapB }))
      .catch((e: unknown) => setErr(String(e)));
  }, []);
  if (err) return <p style={{ color: "var(--danger-text)" }}>Could not load fixtures: {err}</p>;
  if (!data) return <p style={{ color: "var(--muted)" }}>Loading fixtures...</p>;
  const n = data.native.results;
  const mapRows = data.mapA.results;
  return (
    <div style={{ padding: "var(--sp-4)", background: "var(--bg-solid)", color: "var(--text)", fontFamily: "var(--font-ui)", maxWidth: 1400 }}>
      <h1 style={{ fontSize: "var(--fs-lg)", margin: "0 0 var(--sp-3)" }}>Benchmark results views (dev preview, real fixtures)</h1>
      <Section title="1. Latency spectrogram (per-second rows of the 4K QD1 read row)">
        <LatencySpectrogram lps={n[0].lat_per_s} title="Latency spectrogram, 4K QD1 read" />
      </Section>
      <Section title="1b. Latency spectrogram from the whole-row histogram (no per-second data)">
        <LatencySpectrogram lps={null} hist={n[1].hist64} title="Latency histogram, 4K QD32 read (first try)" />
      </Section>
      <Section title="2. Percentile skyline (two QD32 runs)">
        <PercentileSkyline runs={[runFromHist(n[1].name, n[1].hist64), runFromHist(n[2].name, n[2].hist64)]} title="Percentile skyline, 4K QD32 read" />
      </Section>
      <Section title="3. Worker fairness and pass drift (MapIO run, 16 workers)">
        <WorkerFairness workers={mapRows[0].workers} title={`Worker fairness, ${mapRows[0].name}`} />
        <PassDrift passes={mapRows[0].pass_detail} metric="mbps" title={`Pass drift, ${mapRows[0].name}`} />
      </Section>
      <Section title="4. A/B difference ridge (two MapIO runs, matched by row name)">
        <AbDiffRidge a={mapRows} b={data.mapB.results} diffs={data.mapB.diffs} title="A/B difference ridge, 2026-11-23 vs 2026-11-24" />
      </Section>
      <Section title="5. QD sweep curves (rows of one run, at their queue depths)">
        <QdSweepCurves rows={n} title="QD sweep, 4K read rows" />
      </Section>
      <Section title="6. Drive fingerprint grid (every row of the native run and the MapIO run)">
        <DriveFingerprint rows={[...n, ...mapRows.slice(0, 5)]} title="Drive fingerprint grid" />
      </Section>
      <Section title="7. Drive-map volume (the real rows only; no drive-map run exists in the fixtures, so most cells are not run)">
        <DriveMapVolume rows={[...n, ...mapRows]} skipped={[]} metric="lat" title="Drive map volume" />
      </Section>
    </div>
  );
}

const root = document.getElementById("root");
if (root) createRoot(root).render(<StrictMode><App /></StrictMode>);
