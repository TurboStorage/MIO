import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { buildLabel } from "../../src/buildInfo.ts";

const read = (path) => readFileSync(new URL(`../../${path}`, import.meta.url), "utf8");

test("the build label is the source time in UTC, to the minute", () => {
  assert.equal(buildLabel("2026-12-25T10:45:39-05:00"), "2026-12-25 15:45 UTC");
  assert.equal(buildLabel(undefined), "");
  assert.equal(buildLabel("no time"), "");
});

test("the app, the programs and both packages carry one version", () => {
  const version = JSON.parse(read("package.json")).version;
  assert.equal(JSON.parse(read("package-lock.json")).version, version);
  assert.equal(JSON.parse(read("src-tauri/tauri.conf.json")).version, version);
  assert.equal(read("src-tauri/Cargo.toml").match(/^version = "(.+)"/m)[1], version);
  assert.equal(read("src-tauri/Cargo.lock").match(/name = "mapio"\r?\nversion = "(.+)"/)[1], version);
  const other = [...read("README.md").matchAll(/(?:MapIO_|\/v|beta-|version `)(\d+\.\d+\.\d+)/g)].map((m) => m[1]).filter((v) => v !== version);
  assert.deepEqual(other, [], "the readme names another version");
});
