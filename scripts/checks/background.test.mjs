// Device-free checks of what the page does with the readings of a window nobody sees: seconds that arrive together are
// all kept, and the page's memory and graphics alerts agree with the backend's (src-tauri/src/background.rs).
//   node --test scripts/checks/background.test.mjs
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";

const store = new Map();
globalThis.localStorage ??= { getItem: (k) => store.get(k) ?? null, setItem: (k, v) => void store.set(k, String(v)), removeItem: (k) => void store.delete(k) };
const B = await import(new URL("../../src/bench.ts", import.meta.url).href);
const P = await import(new URL("../../src/sysPrefs.ts", import.meta.url).href);
const src = (rel) => readFileSync(new URL(rel, import.meta.url), "utf8").replace(/\r\n/g, "\n");

const sec = (t, iops = 100) => ({ t, r_iops: iops, w_iops: 0, r_bps: iops * 4096, w_bps: 0, qd_avg: t / 100, qd_peak: 4, size_avg: 4096, seq_pct: 0, busy: 50 });
const frame = (hist) => ({ n: 7, model: "m", letters: ["C:"], bus: "NVMe", size: 1, now: hist.at(-1), qd_now: 9, hist });

test("a frame that comes ten seconds later brings every second in between, once", () => {
  B.resetBench();
  const all = Array.from({ length: 30 }, (_, i) => sec(100 + i, i === 15 ? 0 : 100));
  B.recordDisks([frame(all.slice(0, 11))]);
  assert.deepEqual(B.benchFor(7).rows.map((r) => r.t), [110], "the first frame counts from now on");
  B.recordDisks([frame(all.slice(0, 11))]);
  assert.equal(B.benchFor(7).rows.length, 1, "the same frame again adds nothing");
  B.recordDisks([frame(all.slice(0, 21))]);
  assert.deepEqual(B.benchFor(7).rows.map((r) => r.t), [110, 111, 112, 113, 114, 116, 117, 118, 119, 120], "the idle second is left out, as before");
  assert.equal(B.benchFor(7).rows[1].qd_now, 1.11, "a second in between has its own queue depth");
  assert.equal(B.benchFor(7).rows.at(-1).qd_now, 9);
  for (const n of [22, 23, 24]) B.recordDisks([frame(all.slice(0, n))]);
  assert.deepEqual(B.benchFor(7).rows.slice(-3).map((r) => r.t), [121, 122, 123], "one a second again");
});

test("the page and the backend judge the same alerts", () => {
  const cases = JSON.parse(src("./fixtures/sys-alerts.json"));
  assert.ok(cases.length >= 8);
  for (const c of cases) {
    const frames = c.readings.map((r) => ({
      t: r.t,
      ram: { in_use: r.ram_used, total: r.ram_total },
      gpus: r.gpus.map((g) => ({ luid: g.luid, name: g.name, dedicated_used: g.used, vram_total: g.total, temp_c: g.temp_c })),
      procs: Object.entries(r.procs).map(([name, working_set], pid) => ({ pid, name, working_set })),
    }));
    assert.deepEqual(P.evaluateSysAlerts(frames, { toast: true, ...c.cfg }).map(({ id, text }) => ({ id, text })), c.want, c.name);
  }
});

test("the backend starts with the page's own alert limits", () => {
  const d = P.DEFAULT_SYS_ALERTS;
  const rust = src("../../src-tauri/src/background.rs");
  const want = `enabled: ${d.enabled}, ram_pct: ${d.ramPct}.0, vram_pct: ${d.vramPct}.0, gpu_temp_c: ${d.gpuTempC}.0, proc_growth_mb: ${d.procGrowthMb}.0`;
  assert.ok(rust.includes(want), want);
});
