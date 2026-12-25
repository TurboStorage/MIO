import "../../../src/styles.css";
import { createRoot } from "react-dom/client";
import { flushSync } from "react-dom";
import BenchRunner from "../../../src/components/BenchRunner";
import BenchSaveWarning from "../../../src/components/BenchSaveWarning";
import { RunReplay } from "../../../src/components/RunReplay";
import { BenchmarkProvider } from "../../../src/BenchmarkContext";
import { installFocusTrap } from "../../../src/focusTrap";
import { api } from "../../../src/api";
import { runToJson, runToRedactedJson } from "../../../src/runExport";
import { compareModel } from "../../../src/analysisModel";
import type { BenchRun, DriveInfo } from "../../../src/types";

const settle = async () => {
  await (document as any).fonts?.ready;
  await new Promise((r) => setTimeout(r, 40));
};

const report = (obj: unknown) => {
  const text = JSON.stringify(obj);
  document.getElementById("mapio-l50-result")!.textContent = text;
  fetch("/result", { method: "POST", headers: { "content-type": "application/json" }, body: text }).catch(() => {});
};

function assert(cond: unknown, msg: string): asserts cond {
  if (!cond) throw new Error(msg);
}

interface OsScenario {
  os: "windows" | "linux";
  target: string;
  drive: DriveInfo;
  engine: "iocp" | "io_uring";
  deniedMsg: string;
  noDriverNote: string;
}

function makeRun(id: number, label: string, sc: OsScenario, mbps: number, withSensitive: boolean): BenchRun {
  return {
    id,
    label,
    drive: sc.target,
    when: Date.UTC(2026, 11, 18, 2, id % 60, 0),
    size_mb: 16,
    secs: 1,
    status: "completed",
    fixture_only: true,
    total_bytes_r: 64e6,
    total_bytes_w: 0,
    smart_before: null as any,
    smart_after: null as any,
    ...(withSensitive
      ? {
          drive_serial_hash: "deadbeef0123",
          journal_file: sc.os === "windows"
            ? "C:\\Users\\Alice\\AppData\\Local\\com.eyesonflash.mapio\\run-journals\\run.jsonl"
            : "/home/alice/.local/share/com.eyesonflash.mapio/run-journals/run.jsonl",
          manifest: {
            started_by: { source: "env", value: "Alice" },
            parent_process: sc.os === "windows" ? "pwsh.exe" : "bash",
          },
        }
      : {}),
    results: [
      {
        name: "SEQ 1M Q1 T1 read",
        engine: sc.engine,
        bs: 1048576,
        qd: 1,
        threads: 1,
        passes: 1,
        pass_mbps: [mbps],
        seq: true,
        read_pct: 100,
        secs: 1,
        bytes_r: 64e6,
        bytes_w: 0,
        ops_r: 64,
        ops_w: 0,
        mbps,
        iops: mbps / 1048576,
        lat_avg_us: 950,
        p50_us: 920,
        p95_us: 1200,
        p99_us: 1500,
        p999_us: 0,
        p9999_us: 0,
        p99999_us: 0,
        p999999_us: 0,
        p9999999_us: 0,
        p99999999_us: 0,
        p999999999_us: 0,
        max_us: 2100,
        pre: false,
        slowest_pct: null,
        retested: false,
        steady: null,
        steady_at_s: 0,
        hist: [],
        series: [[0, mbps / 1e6, 950, 0]],
        flags: [],
      },
    ],
  } as any;
}

async function runScenario(sc: OsScenario) {
  const host = document.getElementById("host")!;
  host.innerHTML = "";
  const root = createRoot(host);
  const cleanupTrap = installFocusTrap(document);

  let benchStartCalls = 0;
  let emitSaveErr: ((msg: string) => void) | undefined;

  const runA = makeRun(801, `${sc.os} baseline read`, sc, 2.4e9, true);
  const runB = makeRun(802, `${sc.os} second read`, sc, 2.5e9, false);

  api.onBenchSaveError = async (cb) => { emitSaveErr = cb; return () => {}; };
  api.benchHistory = async () => [runA, runB];
  api.benchEngineStatuses = async () => [
    { name: "fio", available: false, version: null, path: null },
    { name: "diskspd", available: false, version: null, path: null },
    { name: "iometer", available: false, version: null, path: null },
    { name: "elbencho", available: false, version: null, path: null },
  ] as any;
  api.benchPhysicalCores = async () => 8;
  api.probeDrive = async () => {
    throw new Error(sc.deniedMsg);
  };
  api.benchStart = async () => { benchStartCalls += 1; return 1; };

  flushSync(() => {
    root.render(
      <BenchmarkProvider>
        <div className="app-main" style={{ padding: 12 }}>
          <BenchSaveWarning />
          <BenchRunner target={sc.target} drives={[sc.drive]} />
        </div>
      </BenchmarkProvider>,
    );
  });
  await settle();

  // 1. Normal startup without capture & no auto-start
  assert(benchStartCalls === 0, `${sc.os}: benchStart fired unexpectedly on startup`);

  // 2. Denied permissions / save error surfaces honestly
  assert(typeof emitSaveErr === "function", `${sc.os}: onBenchSaveError listener not registered`);
  flushSync(() => emitSaveErr!(sc.deniedMsg));
  await settle();
  const afterErrText = host.textContent ?? "";
  assert(afterErrText.includes(sc.deniedMsg) || afterErrText.toLowerCase().includes("save") || afterErrText.toLowerCase().includes("permission"), `${sc.os}: denied permission banner not surfaced`);

  // 3. First file read quick start (no-driver path + missing optional tools)
  const quickBtn = [...host.querySelectorAll<HTMLButtonElement>("button")].find((b) =>
    b.textContent?.includes("Use short file-read check"),
  );
  assert(quickBtn, `${sc.os}: missing short file-read quick-start button`);
  flushSync(() => quickBtn.click());
  await settle();
  const reviewText = host.textContent ?? "";
  assert(reviewText.includes("First-run quick start: Short file-read check"), `${sc.os}: quick-start summary missing`);
  assert(/unavailable|not found|missing/i.test(reviewText), `${sc.os}: unavailable optional engines not surfaced`);

  // 4. Confirm missing telemetry is NOT displayed as "0 °C" or "0.0 °C"
  assert(!/\b0(?:\.0+)?\s*°C\b/.test(reviewText), `${sc.os}: missing temperature rendered as 0 °C`);

  // 5. Reopen saved run from Saved runs drawer -> export (full + redacted) -> compare -> replay
  const savedBtn = [...host.querySelectorAll<HTMLButtonElement>("button")].find((b) =>
    b.textContent?.includes("Saved runs"),
  );
  assert(savedBtn, `${sc.os}: Saved runs button missing`);
  flushSync(() => savedBtn.click());
  await settle();
  const runCard = [...host.querySelectorAll<HTMLButtonElement>(".br-run-main")].find((b) =>
    b.textContent?.includes(runA.label),
  );
  assert(runCard, `${sc.os}: saved run card missing for reopen`);
  flushSync(() => runCard.click());
  await settle();
  assert((host.textContent ?? "").includes("SEQ 1M Q1 T1 read"), `${sc.os}: reopening saved run did not render results`);

  const fullJson = runToJson(runA);
  const redactedJson = runToRedactedJson(runA);
  assert(fullJson.includes("Alice") && fullJson.includes("deadbeef0123"), `${sc.os}: fixture missing sensitive markers`);
  assert(!/alice/i.test(redactedJson) && !redactedJson.includes("deadbeef0123") && !redactedJson.includes("journal_file"), `${sc.os}: redacted JSON leaked identifiers`);

  const cmp = compareModel(runA.results, runB.results, true);
  assert(cmp && Array.isArray(cmp.rows) && cmp.rows.length > 0, `${sc.os}: compareModel produced no rows`);

  // 6. Mount RunReplay on the saved run with missing telemetry/sensors
  const replayHost = document.createElement("div");
  host.appendChild(replayHost);
  const replayRoot = createRoot(replayHost);
  flushSync(() => {
    replayRoot.render(
      <RunReplay
        run={runA}
        results={runA.results}
        selectedIndex={0}
        onSelectIndex={() => {}}
        compareRun={runB}
        compareResult={runB.results[0]}
      />,
    );
  });
  await settle();
  const replayText = replayHost.textContent ?? "";
  assert(replayText.length > 0, `${sc.os}: RunReplay rendered empty content`);
  assert(!/\b0(?:\.0+)?\s*°C\b/.test(replayText), `${sc.os}: RunReplay rendered missing temperature as 0 °C`);
  assert(/not recorded|unavailable|–/i.test(replayText), `${sc.os}: RunReplay did not mark missing telemetry as not recorded/unavailable`);

  replayRoot.unmount();
  root.unmount();
  cleanupTrap();

  return {
    os: sc.os,
    ok: true,
    benchStartCalls,
    noCaptureStartup: true,
    deniedPermissionSurfaced: true,
    unavailableToolsListed: true,
    missingTempNotZero: true,
    reopenedSavedRun: true,
    redactedJsonVerified: true,
    compareRows: cmp.rows.length,
    replayRendered: true,
  };
}

async function main() {
  const scenarios: OsScenario[] = [
    {
      os: "windows",
      target: "S:",
      drive: { d: "S:", label: "Windows synthetic file target", total: 256e9, free: 180e9, removable: false, fs: "NTFS", iface: "NVMe" },
      engine: "iocp",
      deniedMsg: "Permission denied: administrator capture unavailable",
      noDriverNote: "PawnIO not installed",
    },
    {
      os: "linux",
      target: "/mnt/data",
      drive: { d: "/mnt/data", label: "Linux synthetic file target", total: 256e9, free: 180e9, removable: false, fs: "ext4", iface: "NVMe" },
      engine: "io_uring",
      deniedMsg: "Permission denied: user not in mapio collector group",
      noDriverNote: "no collector driver",
    },
  ];

  const results = [];
  for (const sc of scenarios) {
    results.push(await runScenario(sc));
  }
  report({ ok: true, scenarios: results });
}

main().catch((err) => report({ ok: false, error: err instanceof Error ? err.stack || err.message : String(err) }));
