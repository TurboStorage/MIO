import { test } from "node:test";
import assert from "node:assert/strict";
import { api } from "../../src/api.ts";

// Every Tuning card, from the browser preview data, has the same eight fields and a known status. The Windows checks
// that tuning.rs builds must keep these ids, so the preview shows what a real run shows.
const STATUSES = new Set(["ok", "note", "warn", "info", "unknown"]);
const FIELDS = ["id", "group", "title", "value", "status", "why", "read", "set"];

test("every tuning card has the eight fields, a known status and a unique id", async () => {
  const rows = await api.tuningReport();
  assert.ok(rows.length >= 10, "the preview lists the full Windows set of checks");
  const ids = new Set();
  for (const row of rows) {
    for (const field of FIELDS) assert.equal(typeof row[field], "string", `${row.id} has ${field}`);
    assert.ok(STATUSES.has(row.status), `${row.id} has a known status`);
    assert.ok(!ids.has(row.id), `${row.id} is unique`);
    ids.add(row.id);
    assert.ok(row.read.length > 0, `${row.id} says what it reads`);
    assert.ok(row.why.length > 0, `${row.id} says why it matters`);
  }
});

test("the newer Windows checks are in the preview, and an unknown card says why", async () => {
  const rows = await api.tuningReport();
  const ids = rows.map((r) => r.id);
  for (const id of ["power-plan", "aspm", "write-cache.0", "bypassio", "search-service", "search-index", "optimize-drives", "storage-sense"]) {
    assert.ok(ids.includes(id), `${id} is listed`);
  }
  assert.ok(new Set(rows.map((r) => r.group)).size >= 4, "the checks fall into several lanes");
  for (const row of rows.filter((r) => r.status === "unknown")) {
    assert.match(row.value, /^Unknown: /, `${row.id} gives the reason`);
    assert.equal(row.set, "", `${row.id} suggests no change when unknown`);
  }
});
