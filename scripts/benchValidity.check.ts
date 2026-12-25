// Run: node --test scripts/benchValidity.check.ts   (node 22.6+ strips the types; no build step)
import { test } from "node:test";
import assert from "node:assert/strict";
import { verdict, rankable, badgeLevel, flagLines, hasResult, csvValidityCells, CSV_VALIDITY_HEADERS, tailValid, pairKey, pairResults, loadPct, deltaPct } from "../src/benchValidity.ts";

test("verdict table (the one implementation; carries the cases of the removed validity.rs)", () => {
  const cases: [string[], boolean | null | undefined, boolean, string][] = [
    [[], undefined, false, "valid"],
    [["engine_fallback"], undefined, false, "engine-fallback"],
    [["passes_over_5pct_apart"], undefined, false, "valid-with-notes"],
    [["brand_new_flag"], undefined, false, "valid-with-notes"],
    [["too_few_ios"], undefined, false, "too-few-ios"],
    [["host_limited"], undefined, false, "host-limited"],
    [["worker_cpu_over_90"], undefined, false, "host-limited"],
    [["cached_open_suspected"], undefined, false, "contaminated"],
    [["reads_may_be_synthetic"], undefined, false, "contaminated"],
    [["throttled"], undefined, false, "throttled"],
    [[], false, false, "not-steady"],
    [[], true, false, "valid"],
    [[], null, true, "noise-bound"],
    [["too_few_ios", "host_limited", "cached_open_suspected"], undefined, false, "contaminated"],
    [["collector_unchecked"], undefined, false, "valid-with-notes"],
    [["collector_interference"], undefined, false, "contaminated"],
    [["host_limited", "too_few_ios"], undefined, false, "host-limited"],
    [["too_few_ios"], false, true, "not-steady"],
    [["link_downtrained"], undefined, false, "throttled"],
    [["throttled", "host_limited"], undefined, false, "throttled"],
    [["throttle_unchecked"], undefined, false, "valid-with-notes"],
  ];
  for (const [flags, steady, noise, want] of cases) assert.equal(verdict(flags, steady, noise), want, JSON.stringify(flags));
  assert.equal(verdict(undefined), "valid", "an older run without flags reads as valid, not as an error");
});

test("ranking and badge level", () => {
  assert.equal(badgeLevel(verdict(["engine_fallback"])), "warn");
  assert.equal(rankable("contaminated"), false);
  assert.equal(rankable("throttled"), false);
  assert.equal(rankable("host-limited"), true);
  assert.deepEqual(["valid", "valid-with-notes", "host-limited", "contaminated"].map((v) => badgeLevel(v as never)), ["ok", "info", "warn", "err"]);
});

test("every flag gets a line; unknown flags keep their name", () => {
  const lines = flagLines(["host_limited", "mystery"]);
  assert.equal(lines.length, 2);
  assert.match(lines[1], /mystery/);
  assert.deepEqual(flagLines(undefined), []);
});

test("csv carries the validity columns, same count as the header", () => {
  const cells = csvValidityCells({ flags: ["too_few_ios", "passes_over_5pct_apart"], passes: 3, median_mbps: 95e6, min_mbps: 90e6, max_mbps: 100e6, too_few_ios: ["p99.99"] });
  assert.equal(cells.length, CSV_VALIDITY_HEADERS.length);
  assert.deepEqual(cells, ["too-few-ios", "too_few_ios;passes_over_5pct_apart", 3, "95.00", "90.00", "100.00", "p99.99"]);
  assert.equal(csvValidityCells({}).length, CSV_VALIDITY_HEADERS.length);
});

test("tail percentiles need 10/(1-q) requests", () => {
  assert.equal(tailValid(99_999, 0.9999), false);
  assert.equal(tailValid(100_000, 0.9999), true);
  assert.equal(tailValid(999, 0.99), false);
  assert.equal(tailValid(1000, 0.99), true);
});

test("pairing is by definition, not by name or index", () => {
  const t = (name: string, bs: number, qd: number) => ({ name, seq: false, bs, qd, threads: 1, read_pct: 100 });
  const a = [t("A one", 4096, 1), t("A two", 4096, 32)];
  const b = [t("renamed", 4096, 32), t("also renamed", 4096, 1), t("extra", 8192, 1)];
  const pairs = pairResults(a, b);
  assert.deepEqual(pairs.map((p) => [p.a.name, p.b.name]), [["A one", "also renamed"], ["A two", "renamed"]]);
  assert.equal(pairResults([t("x", 4096, 1)], [t("y", 8192, 1)]).length, 0, "no match, no pair (no index fallback)");
  assert.equal(pairKey({ seq: true, bs: 1, qd: 1, threads: 0, read_pct: 0 }), "seq|1|1|1|0");
});

test("each run is scaled by its own peak", () => {
  assert.equal(loadPct(50, 100), 50);
  assert.equal(loadPct(200, 100), 200, "a faster run is not rescaled by another run's peak");
  assert.equal(loadPct(5, 0), 0);
});

test("delta uses medians when both runs have them", () => {
  assert.deepEqual(deltaPct({ mbps: 100, median_mbps: 90 }, { mbps: 100, median_mbps: 99 }), { pct: 10, basis: "median" });
  assert.deepEqual(deltaPct({ mbps: 100 }, { mbps: 110, median_mbps: 90 }), { pct: 10, basis: "headline" });
  assert.equal(deltaPct({ mbps: 0 }, { mbps: 5 }), null);
});

test("partial and degraded results are warned and cannot be ranked", () => {
  for (const flag of ["stopped_partial", "partial_stopped", "stopped_early", "partial_fill", "replay_truncated"]) {
    assert.equal(verdict([flag]), "partial", flag);
    assert.equal(rankable(verdict([flag])), false, flag);
  }
  assert.equal(verdict(["errors_tolerated"]), "degraded");
  assert.equal(rankable(verdict(["errors_tolerated"])), false);
  assert.equal(badgeLevel("partial"), "warn");
  assert.equal(badgeLevel("degraded"), "warn");
});

test("ambiguous duplicate shapes are not paired by position", () => {
  const t = (name: string) => ({ name, seq: false, bs: 4096, qd: 1, threads: 1, read_pct: 100 });
  assert.deepEqual(pairResults([t("a1"), t("a2")], [t("b1"), t("b2")]), []);
  assert.deepEqual(pairResults([t("unique")], [t("only"), t("duplicate")]), []);
  assert.deepEqual(pairResults([t("unique")], [t("only")]).map((p) => [p.a.name, p.b.name]), [["unique", "only"]]);
});

test("no completed I/O is no result: the worst verdict, never ranked", () => {
  assert.equal(verdict(["no_io_completed", "drive_not_quiet"]), "no-result");
  assert.equal(rankable("no-result"), false);
  assert.equal(badgeLevel("no-result"), "err");
  assert.equal(hasResult(["no_io_completed"]), false);
  assert.equal(hasResult([]), true);
  assert.equal(hasResult(undefined), true);
});

test("a buffered run and an unread quiet check each carry a warning", () => {
  for (const [flag, id] of [["buffered_io", "buffered"], ["quiet_gate_unchecked", "quiet-unchecked"]] as const) {
    assert.equal(verdict([flag]), id);
    assert.equal(badgeLevel(id), "warn");
    assert.doesNotMatch(flagLines([flag])[0], /Flag: /, "a known flag never shows its raw name");
  }
  assert.equal(verdict(["buffered_io", "quiet_gate_failed"]), "contaminated");
  assert.match(flagLines(["buffered_io"])[0], /RAM/);
});

test("above_link_ceiling: contaminated (never ranked), with text that says cache or RAM", () => {
  assert.equal(verdict(["above_link_ceiling"], undefined, false), "contaminated");
  assert.equal(rankable(verdict(["above_link_ceiling"])), false);
  const [line] = flagLines(["above_link_ceiling"]);
  assert.match(line, /link/i);
  assert.match(line, /cache|RAM/);
  assert.doesNotMatch(line, /Flag: /, "a known flag never shows its raw name");
});
