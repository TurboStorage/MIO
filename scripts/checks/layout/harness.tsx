// Browser harness for scripts/layoutCheck.mjs. Bundled by esbuild into one script; not type-checked (tsconfig covers src/ only).
// It renders the new meter, result-trust, comparison and pre-run-summary components with the app's real stylesheets, at several
// container widths in both themes, and records anything that scrolls sideways, is clipped, or sticks out of its container.
import "../../../src/styles.css";
import { createRoot } from "react-dom/client";
import { flushSync } from "react-dom";
import { DriveMeters } from "../../../src/components/DriveMeters";
import { ResultTrust } from "../../../src/components/ResultTrust";
import { CompareGateBanner } from "../../../src/components/CompareGate";
import { PreRunSummary } from "../../../src/components/PreRunSummary";
import BenchRunner from "../../../src/components/BenchRunner";
import BenchSaveWarning from "../../../src/components/BenchSaveWarning";
import AnalysisView from "../../../src/components/AnalysisView";
import { api } from "../../../src/api";
import { BenchmarkProvider } from "../../../src/BenchmarkContext";
import { aggregateInput, linuxInput, physicalInput, volumeInput } from "../../../src/readings";
import { compareGate } from "../../../src/compareGate";
import { summarize } from "../../../src/preRunSummary";

/** Container widths that must pass, and one narrower width that is reported but does not fail the run. */
const WIDTHS = [320, 480, 720, 1100, 1400];
const STRESS = [240];
const THEMES = ["dark", "light"];

// ---------------------------------------------------------------------------------------------------------------
// Fixtures: deliberately large numbers, long names and missing data, because that is what breaks a layout.
// ---------------------------------------------------------------------------------------------------------------

const sec = (o: any = {}) => ({ t: 0, r_iops: 123456, w_iops: 98765, r_bps: 3.2e9, w_bps: 2.8e9, qd_avg: 31.5, qd_peak: 64, r_p50: 80, r_p99: 900, w_p50: 120, w_p99: 2000, r_avg: 95, w_avg: 150, size_avg: 131072, seq_pct: 80, busy: 97, ...o });
const disk = (n: number, o: any = {}): any => ({
  n,
  model: "Samsung SSD 990 PRO 4TB",
  serial: "FIXTURE-SERIAL-03",
  bus: "NVMe",
  size: 4e12,
  letters: ["C:"],
  now: sec(),
  qd_now: 32,
  pdh_qd: 30,
  busy: 97,
  split_iops: 0,
  hist: [sec(), sec({ r_bps: 7e9 })],
  lat_r: [],
  lat_w: [],
  sizes: [],
  r_p95: 1,
  w_p95: 1,
  top_procs: [],
  top_files: [],
  health: { temp_c: 72, used_pct: 100, spare_pct: 100, read_bytes: 1e15, written_bytes: 1e15, power_on_hours: 99999 },
  ...o,
});

const spd = (b: number) => `${(b / 1e6).toLocaleString(undefined, { maximumFractionDigits: 1, minimumFractionDigits: 1 })} MB/s`;
const noop = () => {};

const diffs: any[] = [
  { field: "manifest.engine", kind: "setting", a: "iocp", b: "lookaside" },
  { field: "unbuffered", kind: "setting", a: true, b: false },
  { field: "repeat", kind: "setting", a: 1, b: 5 },
  { field: "affinity", kind: "setting", a: "none", b: "round_robin" },
  { field: "timing_basis", kind: "setting", a: null, b: "last_completion" },
  { field: "drive_model", kind: "drive", a: "Samsung SSD 990 PRO 4TB with a very long model name", b: "WD_BLACK SN850X HS 2TB" },
  { field: "app_version", kind: "app", a: "0.1.0", b: "0.2.0" },
  { field: "manifest.link_negotiated", kind: "setting", a: "PCIe 5.0 x4", b: "PCIe 3.0 x2" },
];
const mismatch = compareGate({ sameRun: false, pending: false, failed: false, diffs });
const failedGate = compareGate({ sameRun: false, pending: false, failed: true, error: "invoke bench_compare failed: " + "a long error message ".repeat(8), diffs: null });

const longProfile: any = {
  name: "4K random queue-depth sweep with a very long profile name",
  size_mb: 4096,
  secs: 10,
  repeat: 5,
  warmup: true,
  unbuffered: false,
  write_through: false,
  pattern: "random",
  affinity: "l3_local",
  affinity_list: [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11],
  sync_q1: true,
  tuning: { loop_mode: "lookaside" },
  sprandom: true,
  headline_policy: "peak",
  rows: [
    { seq: true, bs: 1048576, read: 100, qd: 8, threads: 1, stop: "time" },
    { seq: false, bs: 4096, read: 0, qd: 256, threads: 16, stop: "ops", stopVal: 1e6 },
  ],
};
const rawSummary = summarize({
  profile: longProfile,
  target: { kind: "physical", disk_number: 12, model: "Samsung SSD 990 PRO 4TB (a very long model name here)", serial: "FIXTURE-SERIAL-LAYOUT-04" },
  platform: "windows",
  refWriteBps: 6e9,
});
const lowSpaceSummary = summarize({ profile: { ...longProfile, sprandom: false }, target: { kind: "file", drive: "R:", fs: "exFAT", freeBytes: 1e9 }, platform: "windows" });

type Fixture = { name: string; canary?: boolean; node: () => any };
const FIXTURES: Fixture[] = [
  { name: "meters: physical, busy, full health", node: () => <DriveMeters kind="physical" input={physicalInput(disk(0))} /> },
  { name: "meters: physical, no health data", node: () => <DriveMeters kind="physical" input={physicalInput(disk(0, { health: null }))} /> },
  { name: "meters: physical, idle second", node: () => <DriveMeters kind="physical" input={physicalInput(disk(0, { now: sec({ r_iops: 0, w_iops: 0, r_bps: 0, w_bps: 0, qd_avg: 0, busy: 0 }), busy: 0 }))} /> },
  { name: "meters: physical, invalid samples", node: () => <DriveMeters kind="physical" input={physicalInput(disk(0, { now: sec({ r_bps: NaN, busy: 250, qd_avg: -1 }) }))} /> },
  { name: "meters: aggregate of three", node: () => <DriveMeters kind="aggregate" input={aggregateInput([disk(0), disk(1, { health: null }), disk(2, { now: sec({ busy: 40 }) })])} /> },
  { name: "meters: physical, activity stale (20 s)", node: () => <DriveMeters kind="physical" input={physicalInput(disk(0), 20000)} /> },
  { name: "meters: aggregate, everything stale (2 min)", node: () => <DriveMeters kind="aggregate" input={aggregateInput([disk(0), disk(1)], 120000)} /> },
  { name: "meters: virtual drive", node: () => <DriveMeters kind="virtual" input={volumeInput({ now: { r: 1.234e9, w: 3.456e9 }, hist: { r: [1e9, 2e9], w: [3e9, 1e9] } })} /> },
  { name: "meters: linux device", node: () => <DriveMeters kind="linux" input={linuxInput({ reads: 12345.6, writes: 7890.1, readBytes: 3.2e9, writeBytes: 1.1e9 }, 128)} /> },
  { name: "meters: linux first poll", node: () => <DriveMeters kind="linux" input={linuxInput(null, 0)} /> },
  { name: "meters: linux, poll stale (30 s)", node: () => <DriveMeters kind="linux" input={linuxInput({ reads: 12345.6, writes: 7890.1, readBytes: 3.2e9, writeBytes: 1.1e9 }, 128, 30000)} /> },
  {
    name: "result trust: unstable, many flags",
    node: () => (
      <ResultTrust
        spd={spd}
        r={{ passes: 5, pass_mbps: [3.0e9, 2.5e9, 2.9e9, 1.2e9, 3.1e9], mbps: 3.1e9, median_mbps: 2.9e9, min_mbps: 1.2e9, max_mbps: 3.1e9, headline_policy: "peak", flags: ["passes_over_5pct_apart", "host_limited", "cpu_not_measured", "too_few_ios"], total_oio: 256, qd_device: 100.5, steady: false, workers: [] }}
      />
    ),
  },
  { name: "result trust: older result", node: () => <ResultTrust spd={spd} r={{ mbps: 1e9, passes: 1 }} /> },
  { name: "result trust: clean", node: () => <ResultTrust spd={spd} r={{ passes: 3, pass_mbps: [100e6, 102e6, 101e6], mbps: 102e6, median_mbps: 101e6, min_mbps: 100e6, max_mbps: 102e6, headline_policy: "median", flags: [], total_oio: 32, qd_device: 31.6, steady: true, workers: [{}] }} /> },
  { name: "compare banner: mismatch, withheld", node: () => <CompareGateBanner gate={mismatch} acknowledged={false} onAck={noop} /> },
  { name: "compare banner: mismatch, acknowledged", node: () => <CompareGateBanner gate={mismatch} acknowledged={true} onAck={noop} /> },
  { name: "compare banner: failed check", node: () => <CompareGateBanner gate={failedGate} acknowledged={false} onAck={noop} /> },
  { name: "pre-run summary: raw disk, writes", node: () => <PreRunSummary summary={rawSummary} /> },
  { name: "pre-run summary: file target, low space", node: () => <PreRunSummary summary={lowSpaceSummary} /> },
  {
    // A box that is wider than most containers, with text that cannot fit. The checker MUST report it; if it does not, the check is broken.
    name: "canary (must be detected)",
    canary: true,
    node: () => (
      <div style={{ width: 400, overflow: "hidden" }}>
        <span style={{ display: "block", width: 100, whiteSpace: "nowrap", overflow: "hidden", textOverflow: "ellipsis" }}>a very long line of text that cannot possibly fit in one hundred pixels</span>
      </div>
    ),
  },
];

// ---------------------------------------------------------------------------------------------------------------
// Measuring
// ---------------------------------------------------------------------------------------------------------------

const short = (s: string | null) => (s ?? "").replace(/\s+/g, " ").trim().slice(0, 60);
const describe = (el: Element) => `${el.tagName.toLowerCase()}${el.id ? "#" + el.id : ""}${typeof (el as any).className === "string" && (el as any).className ? "." + (el as any).className.trim().split(/\s+/).join(".") : ""}`;

function measure(host: HTMLElement) {
  const out: { kind: string; el: string; detail: string; text?: string }[] = [];
  const hr = host.getBoundingClientRect();
  if (host.scrollWidth > host.clientWidth + 1) out.push({ kind: "horizontal-scroll", el: "container", detail: `${host.scrollWidth} > ${host.clientWidth}` });
  host.querySelectorAll("*").forEach((el: any) => {
    const cs = getComputedStyle(el);
    if (cs.display === "none") return;
    if (cs.overflowX !== "visible" && el.scrollWidth > el.clientWidth + 1) out.push({ kind: "clipped", el: describe(el), detail: `${el.scrollWidth} > ${el.clientWidth}`, text: short(el.textContent) });
    if (cs.overflowY !== "visible" && el.scrollHeight > el.clientHeight + 1) out.push({ kind: "clipped-vertical", el: describe(el), detail: `${el.scrollHeight} > ${el.clientHeight}`, text: short(el.textContent) });
    const r = el.getBoundingClientRect();
    if (r.width > 0 && (r.right > hr.right + 1 || r.left < hr.left - 1)) out.push({ kind: "outside", el: describe(el), detail: `${Math.round(r.left - hr.left)}..${Math.round(r.right - hr.left)} of ${Math.round(hr.width)}`, text: short(el.textContent) });
  });
  return out;
}

const settle = async () => {
  await (document as any).fonts?.ready;
  await new Promise((r) => setTimeout(r, 20));
};

// The result goes back to the checking script by POST (stdout of a headless Edge on Windows is not reliable); it is also
// written into the page so a person opening the page can read it.
const report = (obj: unknown) => {
  const text = JSON.stringify(obj);
  document.getElementById("mapio-layout-result")!.textContent = text;
  fetch("/result", { method: "POST", headers: { "content-type": "application/json" }, body: text }).catch(() => {});
};

async function main() {
  const host = document.getElementById("host")!;
  const root = createRoot(host);
  // A failed save must remain visible inside the app even when desktop
  // notifications have no display server. Repeated failures can reappear.
  const originalSaveListener = api.onBenchSaveError;
  let emitSaveError: ((message: string) => void) | undefined;
  api.onBenchSaveError = async (cb) => { emitSaveError = cb; return () => {}; };
  flushSync(() => root.render(<BenchmarkProvider><div className="app-main" style={{ height: 600 }}><header className="topbar"><div>MapIO</div><BenchSaveWarning /></header><main className="body">Benchmark content</main><footer>status</footer></div></BenchmarkProvider>));
  await settle();
  if (!emitSaveError) throw new Error("Save error listener was not installed");
  flushSync(() => emitSaveError!("Permission denied"));
  flushSync(() => emitSaveError!("Run 2: disk full"));
  const warning = host.querySelector<HTMLElement>('[role="alert"]');
  if (!warning?.textContent?.includes("Permission denied") || !warning.textContent.includes("Run 2: disk full") || !warning.textContent.includes("may not be durable"))
    throw new Error("Save error did not display the durability warning");
  for (let i = 0; i < 4; i++) flushSync(() => emitSaveError!(`Run ${i + 3}: ${"long error detail ".repeat(20)}`));
  for (const width of [320, 700, 1100]) {
    host.style.width = `${width}px`;
    await settle();
    const detail = warning.querySelector<HTMLElement>(".bench-save-details")!;
    const body = host.querySelector<HTMLElement>(".body")!;
    const dismiss = warning.querySelector<HTMLButtonElement>("button")!;
    if (body.getBoundingClientRect().height < 250 || warning.getBoundingClientRect().height > window.innerHeight * 0.25 + 50)
      throw new Error(`Save warning consumed the application body at ${width}px`);
    if (detail.tabIndex !== 0 || detail.scrollHeight <= detail.clientHeight || detail.scrollWidth > detail.clientWidth + 1)
      throw new Error(`Save details are not keyboard-scrollable or fit poorly at ${width}px`);
    detail.focus();
    if (document.activeElement !== detail) throw new Error(`Save details cannot receive keyboard focus at ${width}px`);
    if (dismiss.getBoundingClientRect().right > warning.getBoundingClientRect().right + 1)
      throw new Error(`Dismiss control is clipped at ${width}px`);
  }
  host.style.width = "";
  flushSync(() => warning.querySelector("button")!.click());
  if (host.querySelector('[role="alert"]')) throw new Error("Save warning did not dismiss");
  flushSync(() => emitSaveError!("Disk full"));
  if (!host.querySelector('[role="alert"]')?.textContent?.includes("Disk full")) throw new Error("A later save error was lost");
  flushSync(() => root.render(null));
  api.onBenchSaveError = originalSaveListener;
  // The Linux-only engine cards include a limits note. Check that it never
  // competes horizontally with the name, badge and help control.
  const platform = Object.getOwnPropertyDescriptor(navigator, "platform");
  const userAgent = Object.getOwnPropertyDescriptor(navigator, "userAgent");
  Object.defineProperty(navigator, "platform", { configurable: true, value: "Linux x86_64" });
  Object.defineProperty(navigator, "userAgent", { configurable: true, value: "Linux x86_64" });
  for (const width of [320, 480, 700, 1100]) {
    host.style.width = `${width}px`;
    flushSync(() => root.render(<BenchmarkProvider><BenchRunner target={null} drives={[]} /></BenchmarkProvider>));
    await settle();
    const cards = [...host.querySelectorAll<HTMLElement>(".bw-engine-item")].filter((el) => /MapIO (libaio|preadv2)/.test(el.textContent ?? ""));
    if (cards.length !== 2) throw new Error(`Linux engine cards missing at ${width}px`);
    for (const card of cards) {
      const pick = card.querySelector<HTMLElement>(".bw-engine-pick")!;
      const note = card.querySelector<HTMLElement>(".bw-engine-limits")!;
      const title = pick.firstElementChild!.getBoundingClientRect();
      const badge = pick.lastElementChild!.getBoundingClientRect();
      const headerBottom = Math.max(...[...card.children].filter((el) => el !== note).map((el) => el.getBoundingClientRect().bottom));
      if (!note || note.getBoundingClientRect().top < headerBottom - 1 || title.right > badge.left + 1 || note.scrollWidth > note.clientWidth + 1)
        throw new Error(`Linux engine note overlaps or clips at ${width}px: ${card.textContent}`);
    }
    flushSync(() => root.render(null));
  }
  if (platform) Object.defineProperty(navigator, "platform", platform);
  else Reflect.deleteProperty(navigator, "platform");
  if (userAgent) Object.defineProperty(navigator, "userAgent", userAgent);
  else Reflect.deleteProperty(navigator, "userAgent");
  host.style.width = "";
  // Exercise the real runner in the browser mock, without pressing Start or invoking a benchmark.
  localStorage.setItem("mapio.profile.current", JSON.stringify({name: "fixture", size_mb: 64, secs: 1, repeat: 1, gap_ms: 0, unbuffered: true, write_through: true, pattern: "random", rows: [{id: "write", name: "", seq: false, bs: 4096, read: 0, qd: 1, threads: 1, stop: "time"}]}));
  flushSync(() => root.render(<BenchmarkProvider><BenchRunner target={null} drives={[]} /></BenchmarkProvider>));
  await settle();
  const start = () => [...host.querySelectorAll("button")].find((b) => b.textContent?.startsWith("Review & Start ·")) as HTMLButtonElement;
  const expect = (ok: unknown, message: string) => { if (!ok) throw new Error(`Start gate: ${message}`); };
  expect(start()?.disabled, "file target is required");
  const raw = [...host.querySelectorAll("input")].find((i) => i.type === "checkbox" && i.parentElement?.textContent?.includes("Raw disk"));
  expect(raw, "raw selector missing");
  flushSync(() => raw!.click());
  const confirm = host.querySelector<HTMLInputElement>('input[placeholder="ERASE"]');
  const slide = host.querySelector<HTMLInputElement>('input[type="range"][aria-label^="Slide to confirm the write to"]');
  expect(confirm && slide && start()?.disabled, "raw write must require the ERASE confirmation");
  const setInput = (input: HTMLInputElement, value: string) => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(input, value);
    input.dispatchEvent(new Event("input", {bubbles: true}));
  };
  flushSync(() => setInput(confirm!, "erase"));
  expect(start().disabled, "lowercase erase must not enable Start");
  flushSync(() => setInput(confirm!, "ERASE"));
  expect(start().disabled, "the word alone must not enable Start");
  flushSync(() => setInput(slide!, "100"));
  expect(!start().disabled, "ERASE and the slide to the end must enable Start");
  flushSync(() => root.render(null));
  localStorage.setItem("mapio.profile.current", JSON.stringify({name: "fixture read", size_mb: 64, secs: 1, repeat: 1, gap_ms: 0, unbuffered: true, write_through: true, pattern: "random", rows: [{id: "read", name: "", seq: false, bs: 4096, read: 100, qd: 1, threads: 1, stop: "time"}]}));
  flushSync(() => root.render(<BenchmarkProvider><BenchRunner target={null} drives={[]} /></BenchmarkProvider>));
  await settle();
  const readRaw = [...host.querySelectorAll("input")].find((i) => i.type === "checkbox" && i.parentElement?.textContent?.includes("Raw disk"));
  expect(readRaw, "raw selector missing for read-only profile");
  flushSync(() => readRaw!.click());
  expect(!start().disabled, "a read-only raw run needs no typed serial and no ERASE");
  expect(!host.querySelector('input[placeholder="ERASE"]'), "read-only raw run must not require destructive-write confirmation");
  flushSync(() => root.render(null));
  localStorage.removeItem("mapio.profile.current");
  // Render Analysis with in-memory history; neither mock can start an I/O workload.
  const history = api.benchHistory;
  const compare = api.benchCompare;
  const testSpec = {name: "read", bs: 4096, qd: 1, threads: 1, seq: false, read_pct: 100};
  const result = (secs: number) => ({name: "read", ...testSpec, test_spec: {...testSpec, secs}, passes: 2, pass_mbps: [90, 110], median_mbps: 100, mbps: 100, iops: 1, secs, pre: false, series: [], hist: [], ops_r: 100, ops_w: 0, steady: null});
  const runs: any[] = [1, 2].map((id) => ({id, label: `run ${id}`, drive: "fixture", when: 0, size_mb: 64, secs: 5, results: [result(id === 1 ? 5 : 30)]}));
  api.benchHistory = async () => runs;
  api.benchCompare = async () => [{field: "test 1: secs", kind: "setting", a: 5, b: 30}];
  flushSync(() => root.render(<BenchmarkProvider><AnalysisView /></BenchmarkProvider>));
  await settle();
  await settle();
  const chooseB = (value: string) => {
    const select = host.querySelector<HTMLSelectElement>(".analysis-result-toolbar select");
    expect(select, "comparison selector missing");
    select.value = value;
    select.dispatchEvent(new Event("change", {bubbles: true}));
  };
  flushSync(() => chooseB("1"));
  await settle();
  const button = (text: string) => [...host.querySelectorAll("button")].find((b) => b.textContent?.trim() === text);
  expect(button("Compare A vs B"), "analysis tab missing");
  flushSync(() => button("Compare A vs B")!.click());
  expect(host.textContent?.includes("test 1: secs") && host.textContent?.includes("withheld"), `expected timing diff, got: ${host.textContent}`);
  expect(button("Show the analysis delta anyway"), "acknowledgement missing");
  flushSync(() => button("Show the analysis delta anyway")!.click());
  expect(host.textContent?.includes("+0.00%"), "acknowledged delta missing");
  flushSync(() => chooseB(""));
  flushSync(() => chooseB("1"));
  await settle();
  expect(button("Show the analysis delta anyway") && host.textContent?.includes("withheld"), "changing pairs must clear acknowledgement");
  flushSync(() => root.render(null));

  // Render BenchRunner's chart comparison with mismatched settings; the mock never starts storage I/O.
  api.benchCompare = async () => [{field: "secs", kind: "setting", a: 5, b: 30}];
  flushSync(() => root.render(<BenchmarkProvider><BenchRunner target={null} drives={[]} /></BenchmarkProvider>));
  await settle();
  await settle();
  const savedRunsButton = [...host.querySelectorAll("button")].find((button) => button.textContent?.includes("Saved runs"));
  expect(savedRunsButton, "saved runs control missing");
  flushSync(() => savedRunsButton!.click());
  const showRun = [...host.querySelectorAll<HTMLButtonElement>('button[title="Show this run"]')];
  expect(showRun.length === 2, "saved runs missing from BenchRunner fixture");
  flushSync(() => showRun[0].click());
  flushSync(() => savedRunsButton!.click());
  const compareRun = [...host.querySelectorAll<HTMLButtonElement>('button[title="Draw this run on the same charts"]')];
  expect(compareRun.length === 2, "chart comparison controls missing");
  flushSync(() => compareRun[1].click());
  await settle();
  expect(host.textContent?.includes("The chart overlay is withheld."), "mismatched chart overlay must be withheld");
  const showOverlay = [...host.querySelectorAll("button")].find((b) => b.textContent?.trim() === "Show the chart overlay anyway");
  expect(showOverlay, "chart overlay acknowledgement missing");
  flushSync(() => showOverlay!.click());
  expect(host.textContent?.includes("chart overlay below is shown with this warning attached"), "acknowledged chart overlay warning missing");
  flushSync(() => root.render(null));
  api.benchHistory = history;
  api.benchCompare = compare;
  const results: any[] = [];
  let skipped = 0;
  for (const theme of THEMES) {
    document.documentElement.dataset.theme = theme;
    for (const fx of FIXTURES) {
      for (const w of [...STRESS, ...WIDTHS]) {
        if (w > window.innerWidth - 16) {
          skipped++;
          continue;
        }
        host.style.width = `${w}px`;
        flushSync(() => root.render(fx.node()));
        host.querySelectorAll("details").forEach((d: any) => (d.open = true));
        await settle();
        results.push({ fixture: fx.name, canary: !!fx.canary, width: w, theme, stress: STRESS.includes(w), findings: measure(host) });
      }
    }
  }
  root.unmount();
  report({ viewport: [window.innerWidth, window.innerHeight], skipped, results });
}

window.addEventListener("error", (e) => {
  report({ error: String((e as any).error?.stack ?? e.message) });
});
main().catch((e) => {
  report({ error: String(e?.stack ?? e) });
});
