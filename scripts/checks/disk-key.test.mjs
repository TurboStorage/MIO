import { test } from "node:test";
import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { diskKey, pickTarget } from "../../src/diskTarget.ts";

test("letterless physical disk keys resolve only to their matching disk", () => {
  const disk = { n: 3, letters: [] };
  assert.equal(diskKey(3), "DISK:3");
  assert.deepEqual(pickTarget([disk], [], diskKey(3)), { disk });
  assert.deepEqual(pickTarget([disk], [], diskKey(99)), {});
});

test("a selected letterless disk is wired to the raw target gated by the ERASE lock, not a typed serial", async () => {
  const [view, runner] = await Promise.all([
    readFile(new URL("../../src/components/BenchView.tsx", import.meta.url), "utf8"),
    readFile(new URL("../../src/components/BenchRunner.tsx", import.meta.url), "utf8"),
  ]);
  assert.match(view, /<BenchRunner target=\{rawDrive \? null : drive\} drives=\{drives\} rawDisk=\{rawDisk\}/);
  assert.match(runner, /const rawSerialOk = !rawWrites \|\| confirmEnabled\(rawConfirm\);/);
  assert.match(runner, /confirmEnabled\(rawConfirm\)/);
});
