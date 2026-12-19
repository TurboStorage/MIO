import assert from "node:assert/strict";
import test from "node:test";
import { base } from "../../src/benchmarks/kit.ts";
import { benchmark as cdmMix } from "../../src/benchmarks/consumer/cdm-mix.ts";
import { benchmark as cdmReadWrite } from "../../src/benchmarks/consumer/cdm-read-write.ts";
import { benchmark as iometer4k } from "../../src/benchmarks/prosumer/iometer-4k-sweep.ts";
import { benchmark as iometer128k } from "../../src/benchmarks/prosumer/iometer-128k-sweep.ts";
import { benchmark as customEmpty } from "../../src/benchmarks/custom/empty.ts";

// The app's default test file is 8 GiB. The CDM and Iometer-style presets copy another tool's
// method, which runs on 1 GiB, so they pin 1024 MiB explicitly and keep their numbers.
test("a new run's default test file is 8 GiB (8192 MiB)", () => {
  assert.equal(base("New run", []).size_mb, 8192);
  assert.equal(customEmpty.size_mb, 8192, "the empty custom profile takes the app default");
});

test("CDM-copy and Iometer-style presets keep their 1 GiB (1024 MiB) method size", () => {
  for (const b of [cdmMix, cdmReadWrite, iometer4k, iometer128k]) assert.equal(b.size_mb, 1024, b.id);
});
