// Drive extras builders (src/charts/driveExtras.ts) and the new per-second builders (iopsSeries, latHeat) on REAL files:
//  - Linux fixture telemetry series (fixtures/persec/1796177665126-row00-try1.jsonl, 32 samples of a 4K QD32 read row)
//    and its result (fixtures/tel-result.json: health_first_hex / health_last_hex of the same row)
//  - the same row's 100 ms series with its 31 one-second latency lines (…telemetry_4K_QD32_read.bins.jsonl)
//  - the historical two-fill profile (historical-profile-example): fixtures/driveprofile/g2b-persec-rust.csv is its
//    persec.csv projected onto the Rust writer's columns (profile.rs per_second_csv), g2b-persec-original.csv the file as
//    recorded (it has an in_flight column), g2b-summary-fields.json its drive-state fields.
// No MapIO drive_profile.json exists yet, so the tier / fill / comparison / cleanup / health / config cards run on a
// record built from the G2b profile.md numbers by hand (marked HAND-BUILT below).
// Run: node --test scripts/checks/charts-drive-extras.test.mjs
import "./tsResolve.mjs";
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";

const X = await import("../../src/charts/driveExtras.ts");
const P = await import("../../src/charts/perSecond.ts");
const DP = await import("../../src/driveProfile.ts");
const persec = new URL("./fixtures/persec/", import.meta.url);
const dpdir = new URL("./fixtures/driveprofile/", import.meta.url);
const read = (dir, f) => readFileSync(new URL(f, dir), "utf8");
const TEL = "1796177665126-row00-try1.jsonl";
const BINS = "1796177667088-0-telemetry_4K_QD32_read.bins.jsonl";
const close = (a, b, eps = 1e-6) => assert.ok(Math.abs(a - b) <= eps, `${a} vs ${b}`);

const telRows = () => read(persec, TEL).trim().split(/\r?\n/).map((l) => JSON.parse(l)).map(({ at_ms, ...o }) => o);
const telResp = (opts) => P.bucketRows(telRows(), "telemetry", TEL, opts);
const binsText = () => read(persec, BINS);
const binsResp = (opts) =>
  P.bucketRows(binsText().trim().split(/\r?\n/).map((l) => JSON.parse(l)).filter((o) => "bin" in o).map((o) => ({ t_s: o.bin * P.BIN_S, ...o })), "bins", BINS, opts);
function csvResp(text, file) {
  const [head, ...lines] = text.replace(/^\ufeff/, "").trim().split(/\r?\n/);
  const cols = head.split(",");
  const txt = new Set(["phase", "note"]);
  return P.bucketRows(lines.map((l) => Object.fromEntries(l.split(",").map((v, i) => [cols[i], txt.has(cols[i]) ? v : v === "" ? null : Number(v)]))), "csv", file);
}

// ---------------------------------------------------------------------------------------------------------------
// Telemetry extras on the Linux fixture row

test("host command rates: E18 read row -> read cmds/s from the drive counter, write cmds/s a measured 0 (not a gap)", () => {
  const rows = telRows();
  const r = X.cmdRates(telResp());
  assert.equal(r.read_per_s[0], null, "the first bucket has no previous reading: a gap");
  close(r.read_per_s[1], (rows[1].host_read_cmds - rows[0].host_read_cmds) / (rows[1].t_s - rows[0].t_s), 1e-3);
  assert.ok(r.read_per_s[1] > 450_000 && r.read_per_s[1] < 520_000, String(r.read_per_s[1]));
  assert.ok(r.write_per_s.slice(1).every((v) => v === 0), "the counter was read and did not move: 0, not null");
  assert.equal(r.read_total, rows.at(-1).host_read_cmds - rows[0].host_read_cmds);
  assert.equal(r.write_total, 0);
  // Bucketed to 8 points the rate still uses the counter's max per bucket: the sum of rate × dt equals the span.
  const b = X.cmdRates(telResp({ maxPoints: 8 }));
  const resp = telResp({ maxPoints: 8 });
  let acc = 0;
  for (let i = 1; i < b.t_s.length; i++) acc += b.read_per_s[i] * (resp.t_s[i] - resp.t_s[i - 1]);
  const mx = P.getField(resp, "host_read_cmds").max;
  close(acc, mx.at(-1) - mx[0], 1);
});

test("host command rates: a file without the counters is all gaps, never 0", () => {
  const r = X.cmdRates(binsResp());
  assert.ok(r.read_per_s.every((v) => v === null) && r.write_per_s.every((v) => v === null));
  assert.equal(r.read_total, null);
});

test("Critical Warning: E18 row reads 0 in all 32 samples; a one-sample warning survives bucketing (max, not mean)", () => {
  const c = X.critTimeline(telResp());
  assert.equal(c.read, 32);
  assert.deepEqual(c.events, []);
  assert.ok(c.value.every((v) => v === 0));
  // Mutation of the real rows: one sample carries bit 1 (temperature); bucketed by 4 the bucket keeps 2, not 0.5.
  const rows = telRows();
  rows[9].critical_warning = 2;
  const m = X.critTimeline(P.bucketRows(rows, "telemetry", TEL, { maxPoints: 8 }));
  assert.equal(m.events.length, 1);
  assert.equal(m.events[0].value, 2);
  assert.match(m.events[0].text, /temperature/);
  assert.equal(X.critWarnText(0x09), "spare below threshold, read-only");
});

test("WCTT/CCTT minutes: E18 row read both counters, none added (a measured 0)", () => {
  const t = X.thermalMinutes(telResp());
  assert.equal(t.wctt_delta, 0);
  assert.equal(t.cctt_delta, 0);
  assert.ok(t.wctt.every((v) => v === 0));
  const none = X.thermalMinutes(binsResp());
  assert.equal(none.wctt_delta, null, "no counter in the file: not read, not 0");
});

test("log 02h hex diff on the E18 result row: counters that moved are named with exact deltas", () => {
  const r = JSON.parse(read(new URL("./fixtures/", import.meta.url), "tel-result.json"));
  const t = r.results[0].telemetry;
  const d = X.healthHexDiff(t.health_first_hex, t.health_last_hex);
  assert.equal(d.status, "ok");
  assert.equal(d.length, 512);
  const by = Object.fromEntries(d.changed.map((c) => [c.name, c]));
  assert.ok(by["Data Units Read"], JSON.stringify(d.changed.map((c) => c.name)));
  assert.ok(by["Host Read Commands"]);
  assert.ok(!by["Data Units Written"], "a read row writes nothing");
  assert.ok(!by["Media and Data Integrity Errors"]);
  // The decoded counters agree with the telemetry samples taken at the same moments (within the reads in between).
  const dur = BigInt(by["Data Units Read"].after) - BigInt(by["Data Units Read"].before);
  assert.equal(BigInt(by["Data Units Read"].delta), dur);
  assert.ok(Number(dur) > 0 && Number(dur) <= (t.last.data_units_read - t.first.data_units_read) * 1.2 + 10, `${dur}`);
  const k = by["Composite Temperature (K)"];
  if (k) assert.ok(Number(k.after) > Number(k.before), "the row heated the drive (25.85 -> 36.85 °C)");
  assert.equal(X.healthHexDiff(t.health_first_hex, null).status, "not recorded");
  assert.match(X.healthHexDiff(null, null).note, /no log 02h hex/);
  assert.equal(X.healthHexDiff("abc", "abc").status, "unreadable");
});

// ---------------------------------------------------------------------------------------------------------------
// Series files: IOPS and the per-second latency heat map on the E18 .bins.jsonl

test("IOPS over time: 100 ms ops ÷ 0.1 s; the ten bins of second 0 add up to the sec line's ops (501,460)", () => {
  const s = P.iopsSeries(binsResp());
  assert.equal(s.source, "bins_ops");
  assert.equal(s.iops.mean[0], 487620);
  const sum10 = s.iops.mean.slice(0, 10).reduce((a, b) => a + b * P.BIN_S, 0);
  close(sum10, 501460, 1e-6);
  const b = P.iopsSeries(binsResp({ maxPoints: 30 }));
  b.iops.mean.forEach((m, i) => assert.ok(b.iops.min[i] <= m && m <= b.iops.max[i]));
  assert.equal(P.iopsSeries(telResp()).source, "none");
  assert.ok(P.iopsSeries(telResp()).iops.mean.every((v) => v === null), "no ops column: gaps, not zeros");
});

test("IOPS over time from the G2b persec.csv iops column", () => {
  const s = P.iopsSeries(csvResp(read(dpdir, "g2b-persec-rust.csv"), "persec.csv"));
  assert.equal(s.source, "csv_iops");
  assert.equal(s.t_s.length, 1488);
  assert.equal(s.iops.mean[0], 6243.957);
});

test("latency heat map: 31 seconds of E18 sec lines, bucket counts = ops, shares sum to 1, p50/p99 from the counts", () => {
  const lines = P.secLinesFromText(binsText());
  assert.equal(lines.length, 31);
  const h = P.latHeat(lines);
  assert.equal(h.secs.length, 31);
  assert.deepEqual(h.ops, lines.map((l) => l.ops), "the bucket counts of every second add up to its ops");
  h.share.forEach((col) => close(col.reduce((a, b) => a + b, 0), 1, 1e-9));
  assert.equal(h.rows[0], Math.min(...lines.flatMap((l) => l.buckets.map((b) => b[0]))));
  // Second 0: mean 62.1 µs (ns/ops); its median sits in bucket 47 (58.7..64 µs), so p50 is that bucket's upper edge.
  close(h.p50_us[0], Math.pow(2, 48 / 8), 1e-9);
  assert.ok(h.p99_us.every((v, i) => v >= h.p50_us[i]));
  // The count-weighted bucket midpoints reproduce the line's own mean latency within 2%.
  for (const l of lines.slice(0, 5)) {
    const n = l.buckets.reduce((a, b) => a + b[1], 0);
    const m = l.buckets.reduce((a, b) => a + b[1] * Math.pow(2, (b[0] + 0.5) / 8), 0) / n;
    close(m, l.ns / l.ops / 1000, 0.02 * (l.ns / l.ops / 1000));
  }
});

test("latency heat map from a lines:\"sec\" reply: none with the backend's current fields; bucket_<i> fields round-trip", () => {
  const lines = P.secLinesFromText(binsText());
  const current = P.bucketRows(lines.map((l) => ({ t_s: l.sec + 0.5, ops: l.ops, lat_mean_us: l.ns / l.ops / 1000, inflight: l.ns / 1e9 })), "sec", BINS);
  assert.equal(P.secLinesFromSeries(current), null, "no bucket counts in the reply: the view says so, draws nothing");
  const withB = P.bucketRows(lines.map((l) => ({ t_s: l.sec + 0.5, ops: l.ops, ...Object.fromEntries(l.buckets.map(([i, c]) => [`bucket_${i}`, c])) })), "sec", BINS);
  const back = P.secLinesFromSeries(withB);
  const a = P.latHeat(lines), b = P.latHeat(back);
  assert.deepEqual(b.ops, a.ops);
  assert.deepEqual(b.p99_us, a.p99_us);
});

// ---------------------------------------------------------------------------------------------------------------
// Drive profile: persec.csv (Rust columns) and the in_flight fix

test("persec.csv in the Rust writer's columns: no in_flight column -> Little's law matches the recorded in_flight", () => {
  const rust = csvResp(read(dpdir, "g2b-persec-rust.csv"), "persec.csv");
  assert.equal(P.getField(rust, "in_flight"), undefined, "the Rust writer has no in_flight column");
  const pts = P.latPointsFromCsv(rust);
  assert.equal(pts.length, 1488, "every G2b second has iops and avg_lat_us");
  const orig = read(dpdir, "g2b-persec-original.csv").replace(/^\ufeff/, "").trim().split(/\r?\n/);
  const cols = orig[0].split(",");
  const recorded = orig.slice(1).map((l) => l.split(",")).filter((v) => /^fill\d$/.test(v[cols.indexOf("phase")])).map((v) => Number(v[cols.indexOf("in_flight")]));
  assert.equal(recorded.length, pts.length);
  pts.forEach((p, i) => assert.ok(Math.abs(p.in_flight - recorded[i]) <= 0.01 + 0.002 * recorded[i], `${i}: ${p.in_flight} vs ${recorded[i]}`));
  close(pts[0].in_flight, (6243.957 * 1215.357) / 1e6, 1e-9);
  // A file that has the column keeps using it.
  const withCol = csvResp(read(dpdir, "g2b-persec-original.csv"), "persec.csv");
  assert.equal(P.latPointsFromCsv(withCol)[0].in_flight, 7.587);
});

test("drive-profile samples from the Rust persec.csv: 738 + 750 seconds, error lanes read or gap per field", () => {
  const s = X.samplesFromPerSecondCsv(read(dpdir, "g2b-persec-rust.csv"));
  assert.equal(s.length, 1488);
  assert.equal(s.filter((x) => x.fill === 1).length, 738);
  assert.equal(s.filter((x) => x.fill === 2).length, 750);
  assert.equal(s[0].media_errors_new, null, "empty cell: not read");
  const lanes = Object.fromEntries(X.dpErrorLanes(s).map((l) => [l.key, l]));
  assert.equal(lanes.crit_warn.read, 1488);
  assert.equal(lanes.crit_warn.hits.length, 0);
  assert.equal(lanes.media_errors_new.read, 0, "not recorded in this file: a gap, not 'no errors'");
  for (const k of ["io_error", "health_misses", "identity_changed", "byte_mismatch"]) assert.equal(lanes[k].read, 0, k);
  // Mutations on real seconds: each field flags its own second; media errors flag rises only.
  const m = s.slice(0, 20).map((x) => ({ ...x, io_error: null, health_misses: 0, identity_changed: null, byte_mismatch: null, media_errors_new: 0 }));
  m[3].io_error = "write failed: device not ready";
  m[5].health_misses = 2;
  m[7].identity_changed = "serial changed";
  m[9].byte_mismatch = "drive counter 3% above issued";
  m[11].crit_warn = 4;
  m[12].media_errors_new = 1; m[13].media_errors_new = 1; m[14].media_errors_new = 3;
  const L = Object.fromEntries(X.dpErrorLanes(m).map((l) => [l.key, l]));
  assert.deepEqual(L.io_error.hits.map((h) => h.t_s), [m[3].t_s]);
  assert.equal(L.health_misses.read, 20, "0 is a real reading");
  assert.deepEqual(L.health_misses.hits.map((h) => h.t_s), [m[5].t_s]);
  assert.deepEqual(L.identity_changed.hits.map((h) => h.t_s), [m[7].t_s]);
  assert.deepEqual(L.byte_mismatch.hits.map((h) => h.t_s), [m[9].t_s]);
  assert.match(L.crit_warn.hits[0].text, /reliability/);
  assert.deepEqual(L.media_errors_new.hits.map((h) => h.t_s), [m[12].t_s, m[14].t_s]);
  assert.match(L.media_errors_new.hits[1].text, /\+2/);
});

test("Critical Warning timeline also reads the persec.csv crit_warn column (G2b: 1488 readings, all 0)", () => {
  const c = X.critTimeline(csvResp(read(dpdir, "g2b-persec-rust.csv"), "persec.csv"));
  assert.equal(c.read, 1488);
  assert.equal(c.events.length, 0);
});

// ---------------------------------------------------------------------------------------------------------------
// Drive profile cards. HAND-BUILT record from G2b profile.md (no MapIO drive_profile.json exists yet).

const tier = (kind, start_s, end_s, start_gb, median, mean, t0, t1) => ({ kind, start_s, end_s, start_gb, median_mbps: median, mean_mbps: mean, temp_start_c: t0, temp_end_c: t1, temp_slope_c_per_min: null, settle_s: null });
const g2b = {
  fills: [
    { fill: 1, seconds: 738, bytes: 1998.5e9, median_mbps: 2801, mean_mbps: 2708, p1_mbps: 1238, p99_mbps: 6964, frac_below_half_burst: 0.893, burst_mbps: 6914, first_drop_gb: 220.1, peak_temp_c: 67,
      tiers: [tier("initial", 1, 32, 0, 6910, 6880, 28, 47), tier("cliff", 33, 79, 220.1, 3794, 3790, 47, 66), tier("step", 80, 95, 400.9, 2991, 2990, 66, 67), tier("step", 96, 551, 448.5, 2815, 2812, 67, 67), tier("step", 552, 561, 1729.4, 1875, 1880, 67, 67), tier("step", 562, 738, 1748.1, 1368, 1370, 67, 64)] },
    { fill: 2, seconds: 750, bytes: 1997.8e9, median_mbps: 2717, p1_mbps: 1303, p99_mbps: 2839, frac_below_half_burst: 1, burst_mbps: 1356, first_drop_gb: 14, peak_temp_c: 66,
      tiers: [tier("initial", 739, 748, 0, 1356, 1360, 64, 64), tier("rise", 749, 773, 14, 1758, 1760, 64, 62), tier("rise", 774, 1488, 55.9, 2719, 2700, 62, 66)] },
  ],
  comparison: { median_ratio: 2717 / 2801, burst_ratio: 1356 / 6914, first_step_gb_fill1: 220.1, first_step_gb_fill2: null, tiers_fill1: 6, tiers_fill2: 3, verdict: "fill 2 starts far below fill 1's burst" },
  byte_check: { drive_delta_bytes: 3999361024000, judged: true, issued_bytes: 3999298224128, ratio: 3999361024000 / 3999298224128, note: "drive counter vs issued" },
};

test("tier table carries mean_mbps and mean ÷ median for every level of both fills", () => {
  const t = X.tierRows(g2b.fills);
  assert.equal(t.length, 9);
  assert.equal(t[1].kind, "cliff");
  assert.equal(t[1].start_gb, 220.1);
  assert.equal(t[1].mean_mbps, 3790);
  close(t[0].mean_over_median, 6880 / 6910);
  assert.equal(t[0].seconds, 32);
  assert.equal(t[6].fill, 2);
});

test("fill card: mean, burst, first drop, peak °C; a record without mean_mbps says 'not recorded'", () => {
  const c = Object.fromEntries(X.fillCard(g2b.fills[0]).map((l) => [l.label, l.value]));
  assert.equal(c["Mean"], "2,708 MB/s");
  assert.equal(c["Burst (first 10 s median)"], "6,914 MB/s");
  assert.equal(c["First level change"], "220.1 GB");
  assert.equal(c["Seconds under half the fill-1 burst"], "89.3%");
  assert.equal(c["Written"], "1998.5 GB in 738 s");
  const c2 = Object.fromEntries(X.fillCard(g2b.fills[1]).map((l) => [l.label, l.value]));
  assert.equal(c2["Mean"], "not recorded");
});

test("first-step comparison: fill 1 cliff at 220.1 GB, fill 2 no cliff (its first change is a rise)", () => {
  const f = X.firstSteps(g2b.comparison);
  assert.equal(f.rows[0].gb, 220.1);
  assert.equal(f.rows[1].gb, null);
  assert.match(f.rows[1].text, /no cliff/);
  assert.match(f.note, /not a measured cache size/);
  assert.match(X.firstSteps({ ...g2b.comparison, first_step_gb_fill2: 180.1 }).note, /40\.0 GB earlier/);
  assert.match(X.firstSteps({ median_ratio: 1, burst_ratio: 1, tiers_fill1: 1, tiers_fill2: 1, verdict: "" }).note, /no first-step fields/);
  assert.equal(X.firstSteps(null), null);
});

test("cleanup, health before/after and config cards: values, gaps named, never 0", () => {
  const cl = Object.fromEntries(X.cleanupCard({ deleted: true, free_before_bytes: 1.99e12, free_after_bytes: 1.995e12, capacity_before_bytes: 2.0e12 }).map((l) => [l.label, l.value]));
  assert.equal(cl["Fill before the run"], "0.5% of the volume");
  assert.equal(cl["Free after − before"], "5.0 GB");
  const cl2 = Object.fromEntries(X.cleanupCard({ deleted: false, free_before_bytes: null }).map((l) => [l.label, l.value]));
  assert.equal(cl2["Free before"], "not read");
  assert.match(cl2["Test file"], /NOT DELETED/);
  assert.equal(cl2["Fill before the run"], undefined);
  const dw = 3999361024000 / 512000;
  const h = X.healthRows(
    { percentage_used: 1, data_units_written: 100000000, written_bytes: 100000000 * 512000, media_errors: 0, critical_warning: 0, temp_c: 28 },
    { percentage_used: 1, data_units_written: 100000000 + dw, written_bytes: (100000000 + dw) * 512000, media_errors: 0, critical_warning: 0, temp_c: 66 },
  );
  const H = Object.fromEntries(h.map((r) => [r.label, r]));
  assert.equal(H["Written (bytes ÷ 1e9)"].delta, "+3999.4 GB", "the G2b byte check: 3,999,361,024,000 bytes");
  assert.equal(H["Temperature"].delta, "+38.0 °C");
  const h2 = Object.fromEntries(X.healthRows({ percentage_used: 1, data_units_written: 5, media_errors: 0, critical_warning: 0 }, null).map((r) => [r.label, r]));
  assert.equal(h2["Written (bytes ÷ 1e9)"].before, "not read");
  assert.equal(h2["Media Errors"].after, "not read");
  assert.equal(h2["Media Errors"].delta, "");
  assert.equal(X.healthRows(null, null), null);
  const cfg = Object.fromEntries(X.configCard({ fills: 2, bs: 1048576, qd: 8, lane: "consumer", reserve_bytes: 2e9, size_limit_bytes: null, stop_temp_c: 75, min_mbps: 50, low_secs: 31, confirm_heavy_write: true, allow_system_drive: false, tick_ms: 1000 }).map((l) => [l.label, l.value]));
  assert.equal(cfg["Block size / queue depth"], "1 MiB / QD8");
  assert.equal(cfg["Stop at"], "75 °C, or under 50 MB/s for 31 s");
  assert.equal(cfg["Byte check"], "default");
  assert.equal(X.configCard(undefined)[0].value, "not in this record");
});

test("drive state card on the G2b recorded fields: all 14 DriveState keys first, values or reasons, extras kept", () => {
  const { fields } = JSON.parse(read(dpdir, "g2b-summary-fields.json"));
  const rows = X.driveStateRows(fields);
  assert.deepEqual(rows.slice(0, 14).map((r) => r.key), DP.DRIVE_STATE_KEYS);
  assert.equal(DP.DRIVE_STATE_KEYS.length, 14);
  const by = Object.fromEntries(rows.map((r) => [r.key, r]));
  assert.equal(by.drive_state.value, "trimmed_empty");
  assert.equal(by.trim_verified.value, "L1_fs_report");
  assert.equal(by.trim_verified.label, "Trim verified by");
  assert.equal(by.state_made_utc.value, fields.state_made_utc.value);
  const unknown = rows.filter((r) => r.status === "unknown");
  assert.ok(unknown.length > 0 && unknown.every((r) => r.reason), "an unknown field shows its reason");
  assert.equal(by.fills_done.status, "not recorded", "a key the record lacks is named, not hidden");
  assert.ok(by.trim_bytes_fs, "fields beyond DriveState are listed too");
  assert.equal(X.driveStateRows(undefined), null);
  // stateLines (the existing view) now lists the six fields it used to drop.
  const lines = DP.stateLines(fields);
  assert.equal(lines.length, 14);
  assert.ok(lines.some((l) => l.startsWith("Trim verified by: L1_fs_report")));
});

// ---------------------------------------------------------------------------------------------------------------
// SMART extras over time (format 2 log 02h: spare, wear, busy time, power, unsafe shutdowns, error log, sensors 1-8).
// Built from raw rows (one row per second) so each value is known.
const smartResp = (rows) => P.bucketRows(rows, "telemetry", "smart.jsonl");

test("SMART extras: available_spare is the bucket min against its threshold (bucket max); readings at or below the threshold are counted", () => {
  const x = X.smartExtras(
    smartResp([
      { t_s: 0, available_spare: 100, available_spare_threshold: 10 },
      { t_s: 1, available_spare: 9, available_spare_threshold: 10 },
      { t_s: 2, available_spare: 10, available_spare_threshold: 10 },
    ]),
  );
  assert.equal(x.any, true);
  assert.deepEqual(x.spare.values, [100, 9, 10]);
  assert.deepEqual(x.spareThreshold.values, [10, 10, 10]);
  assert.equal(x.spareLow, 2, "9 and 10 are at or below 10");
  assert.equal(x.spare.first, 100);
  assert.equal(x.spare.last, 10);
  assert.equal(x.spare.delta, -90);
});

test("SMART extras: percentage_used, the five counters and their first / last / delta", () => {
  const rows = [0, 1, 2].map((t) => ({
    t_s: t,
    percentage_used: t,
    controller_busy_min: 5 + t,
    power_cycles: 40,
    power_on_hours: 1200 + 2 * t,
    unsafe_shutdowns: 3,
    error_log_entries: t === 2 ? 1 : 0,
  }));
  const x = X.smartExtras(smartResp(rows));
  assert.equal(x.percentUsed.last, 2);
  assert.deepEqual(x.counters.map((c) => c.key), ["controller_busy_min", "power_cycles", "power_on_hours", "unsafe_shutdowns", "error_log_entries"]);
  const byKey = Object.fromEntries(x.counters.map((c) => [c.key, c]));
  assert.equal(byKey.controller_busy_min.delta, 2);
  assert.equal(byKey.power_cycles.delta, 0, "a counter that did not move is a measured 0");
  assert.equal(byKey.power_cycles.recorded, true);
  assert.equal(byKey.power_on_hours.last, 1204);
  assert.equal(byKey.error_log_entries.last, 1);
});

test("SMART extras: temp1_c..temp8_c as bucket means; a sensor never read is not recorded, not 0", () => {
  const x = X.smartExtras(
    smartResp([
      { t_s: 0, temp3_c: 40, temp1_c: 35 },
      { t_s: 1, temp3_c: 42, temp1_c: 36 },
    ]),
  );
  assert.equal(x.temps.length, 8);
  assert.deepEqual(x.temps.map((t) => t.key), ["temp1_c", "temp2_c", "temp3_c", "temp4_c", "temp5_c", "temp6_c", "temp7_c", "temp8_c"]);
  const t3 = x.temps[2];
  assert.equal(t3.recorded, true);
  assert.equal(t3.first, 40);
  assert.equal(t3.last, 42);
  const t2 = x.temps[1];
  assert.equal(t2.recorded, false);
  assert.ok(t2.values.every((v) => v === null), "never read: every bucket null");
  assert.equal(t2.first, null);
  assert.equal(t2.delta, null);
});

test("SMART extras: a reading missing in one second stays null there, not 0", () => {
  const x = X.smartExtras(
    smartResp([
      { t_s: 0, power_cycles: 40 },
      { t_s: 1, power_on_hours: 1200 },
      { t_s: 2, power_cycles: 41 },
    ]),
  );
  const pc = x.counters.find((c) => c.key === "power_cycles");
  assert.equal(pc.values[0], 40);
  assert.equal(pc.values[1], null, "no reading in that second: a gap");
  assert.equal(pc.values[2], 41);
});

test("SMART extras: a file without any SMART field is all not recorded, never 0, and draws nothing", () => {
  const x = X.smartExtras(smartResp(telRows()));
  assert.equal(x.any, false);
  assert.equal(x.spare.recorded, false);
  assert.equal(x.spare.first, null);
  assert.equal(x.spareLow, 0);
  assert.ok(x.counters.every((c) => !c.recorded && c.values.every((v) => v === null)));
  assert.ok(x.temps.every((t) => !t.recorded && t.values.every((v) => v === null)));
});
