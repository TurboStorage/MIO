import { test } from "node:test";
import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";

const source = (await readFile(new URL("../../src-tauri/src/disk.rs", import.meta.url), "utf8")).replaceAll("\r\n", "\n");

test("starting the disk session reads no driver on the thread that starts the window", () => {
  const start = source.slice(source.indexOf("// Populate drive identity"), source.indexOf("// ---------------------------------------------------------------- disk identity"));
  const beforeThreads = start.slice(0, start.indexOf("std::thread::Builder"));
  assert.match(beforeThreads, /= identify_fast\(\);/);
  assert.doesNotMatch(beforeThreads, /\bidentify\(\)/);
  // The full listing has a thread of its own, apart from the one that draws the live figures.
  assert.match(start, /"mapio-disk-ids"[\s\S]*let found = identify\(\);/);
  assert.equal(start.match(/\bidentify\(\)/g).length, 1);
});

test("the thread that draws the live figures asks no drive anything", () => {
  const from = source.indexOf('.name("mapio-disk-info"');
  const loop = source.slice(from, source.indexOf("Ok(DiskSession", from));
  assert.match(loop, /a4\.tick\(\);/);
  assert.doesNotMatch(loop, /\b(disk_health|identify|left_alone)\b|drive_query::/);
});
