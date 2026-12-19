import { test } from "node:test";
import assert from "node:assert/strict";
import { api } from "../../src/api.ts";

test("browser preview benchmark results are marked synthetic fixtures", async () => {
  let unlisten = () => {};
  const complete = new Promise((resolve, reject) => {
    void api.onBench((event) => {
      if (event.kind === "Done") resolve(event.run);
      if (event.kind === "Failed") reject(new Error(event.error));
    }).then((stop) => { unlisten = stop; });
  });

  await api.benchStart({
    drive: "C:",
    label: "Preview synthetic read",
    size_mb: 1,
    secs: 1,
    tests: [{ name: "RND 4K Q1 Read", bs: 4096, qd: 1, threads: 1, seq: false, read_pct: 100 }],
  });

  try {
    const run = await complete;
    assert.equal(run.fixture_only, true);
    assert.equal(run.app_version, "Browser preview (synthetic)");
  } finally {
    unlisten();
  }
});
