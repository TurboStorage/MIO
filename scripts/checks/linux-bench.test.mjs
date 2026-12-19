// Checks for the Linux tool-parity harness in scripts/linux/bench (no benchmark is run here).
// 1. Every shell script parses (bash -n). 2. The fio runs follow the cdm_match rules: the batch submit and complete
// limits equal the queue depth, no --refill_buffers, an explicit per-job --io_size, and the settings are printed.
// 3. compare-reads.sh reads fio's file as an existing-file target and does not prepare its own 4 GiB file per call.
// 4. The Python row matcher's tests pass. Run: node --test scripts/checks/linux-bench.test.mjs
import { test } from "node:test";
import assert from "node:assert/strict";
import { existsSync, readFileSync, readdirSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { spawnSync } from "node:child_process";

const here = dirname(fileURLToPath(import.meta.url));
const benchDir = resolve(here, "../linux/bench");
const read = (name) => readFileSync(join(benchDir, name), "utf8");
// The benchmark runs: fio lines that set a queue depth (the layout line `fio --name=mk` only writes the file).
const fioLines = (text) => text.split("\n").filter((l) => /\bfio --name=/.test(l) && /--iodepth=/.test(l));

test("every Linux bench script parses with bash -n", () => {
  for (const f of readdirSync(benchDir).filter((n) => n.endsWith(".sh"))) {
    const r = spawnSync("bash", ["-n", join(benchDir, f)], { encoding: "utf8" });
    assert.equal(r.status, 0, `${f}: ${r.stderr}`);
  }
});

for (const name of ["compare-reads.sh", "compare-writes-burst.sh"]) {
  test(`${name}: fio batch limits equal the queue depth, no --refill_buffers, per-job --size (steady-only; --io_size not used, decided)`, () => {
    const text = read(name);
    const lines = fioLines(text);
    assert.ok(lines.length >= 1, "a fio run line");
    for (const l of lines) {
      const qd = /--iodepth=(\S+)/.exec(l)?.[1];
      assert.ok(qd, `${name}: --iodepth set: ${l}`);
      assert.ok(l.includes(` --iodepth_batch_submit=${qd} `), `${name}: batch submit must equal QD: ${l}`);
      assert.ok(l.includes(` --iodepth_batch_complete_max=${qd} `), `${name}: batch complete max must equal QD: ${l}`);
      assert.match(l, /--size=\S+/, `${name}: per-job region with --size: ${l}`);
      assert.doesNotMatch(l, /--io_size=/, `${name}: --io_size would end a time-based run early: ${l}`);
      assert.doesNotMatch(l, /refill_buffers/, `${name}: no --refill_buffers: ${l}`);
      assert.doesNotMatch(l, /group_reporting/, `${name}: per-worker entries, so each worker's queue depth is judged: ${l}`);
    }
  });

  test(`${name}: every fio and MapIO run writes its settings line before the run starts`, () => {
    const text = read(name);
    for (const fn of ["runfio", "runmapio"]) {
      const body = functionBody(text, fn);
      const at = body.indexOf("settings ");
      assert.ok(at >= 0, `${name}: ${fn} writes a settings line via settings_line.py`);
      const run = body.search(/taskset -c (?:"\$CPUS"|\$CPUS) (fio|\$B) /);
      assert.ok(run >= 0, `${name}: ${fn} starts the run with taskset`);
      assert.ok(at < run, `${name}: ${fn} writes its settings line before the run`);
    }
    assert.match(text, /settings_line\.py/, `${name} builds the line with settings_line.py`);
    assert.match(text, /settings\.txt/, `${name} writes $OUT/settings.txt`);
  });

  test(`${name}: the MapIO settings line carries the whole config, not only its path`, () => {
    const body = functionBody(read(name), "runmapio");
    assert.match(body, /config="\$\(cat "\$OUT\/c_\$k\.json"\)"/, `${name}: runmapio prints the config text`);
  });
}

// The body of a shell function `name() { ... }` at column zero (the closing brace is alone on its line).
function functionBody(text, fn) {
  const m = new RegExp(`^${fn}\\(\\) \\{([\\s\\S]*?)^\\}`, "m").exec(text);
  return m ? m[1] : "";
}

for (const name of ["compare-reads.sh", "compare-writes-burst.sh"]) {
  test(`${name}: the root-drive guard compares physical disks (disk_guard.py), not mount source strings`, () => {
    const text = read(name);
    assert.match(text, /disk_guard\.py/, `${name} asks disk_guard.py whether the target is on the root disk`);
    assert.doesNotMatch(text, /"\$tgt_src" != "\$root_src"/, `${name}: the source-string comparison is gone`);
  });
}

test("the root-drive guard tests pass", () => {
  const script = join(here, "linux-bench-guard.test.py");
  let r = spawnSync("python3", ["-B", script], { encoding: "utf8" });
  if (r.error) r = spawnSync("python", ["-B", script], { encoding: "utf8" });
  assert.equal(r.status, 0, `${r.stdout}\n${r.stderr}`);
});

test("the settings_line.py tests pass", () => {
  const script = join(here, "linux-bench-settings.test.py");
  let r = spawnSync("python3", ["-B", script], { encoding: "utf8" });
  if (r.error) r = spawnSync("python", ["-B", script], { encoding: "utf8" });
  assert.equal(r.status, 0, `${r.stdout}\n${r.stderr}`);
});

test("compare-reads.sh reads fio's file as an existing-file target", () => {
  const text = read("compare-reads.sh");
  assert.match(text, /--existing-file/, "MapIO is given --existing-file");
  assert.doesNotMatch(text, /mapio-bench has no existing-file target/, "the stale comment is gone");
  const mapioLine = text.split("\n").find((l) => /\$B --config/.test(l)) ?? "";
  assert.match(mapioLine, /--existing-file/, "every MapIO call reads the fio file, none prepares its own");
});

for (const name of ["compare-reads.sh", "compare-writes-burst.sh"]) {
  test(`${name}: one try per tool per round, no retry loop, every attempt recorded`, () => {
    const text = read(name);
    assert.doesNotMatch(text, /for i in \$\(seq/, `${name}: no MapIO retry loop (it hid failed attempts)`);
    assert.match(text, /attempts\.txt/, `${name}: every attempt is recorded in attempts.txt`);
    assert.match(text, /FAILED mapio/, `${name}: a failed MapIO attempt is recorded`);
    assert.match(text, /FAILED fio/, `${name}: a failed fio attempt is recorded`);
    assert.match(text, /exit 1/, `${name}: the run fails when any attempt failed`);
  });
}

test("the per-job --io_size question is decided: --io_size is not used, every steady row is time-based by --size", () => {
  // A time-based fio run ends at --io_size early, so the printed runtime
  // would not be the run length. Steady rows use --size; the Windows byte-budget rows have no Linux run.
  const matrix = join(here, "../../docs/FEATURE-PARITY.md");
  if (existsSync(matrix)) {
    const parity = readFileSync(matrix, "utf8");
    const row = parity.split("\n").find((l) => l.includes("| Tool-parity harness")) ?? "";
    assert.match(row, /--io_size/, "the tool-parity row names the --io_size decision");
    assert.match(row, /fio's `--io_size` is not used/, "the row records the decision");
    assert.doesNotMatch(row, /open decision for the owner/, "the question is no longer open");
  }
  for (const f of ["compare-reads.sh", "compare-writes-burst.sh"]) {
    const code = read(f).split("\n").filter((l) => !l.trim().startsWith("#"));
    assert.ok(!code.some((l) => /--io_size/.test(l)), `${f} passes no --io_size to fio`);
  }
});

test("compare-reads.sh turns the stall retest off in the MapIO config (no_retest true)", () => {
  assert.match(read("compare-reads.sh"), /"no_retest":true/, "the read config has no_retest true, as the write config does");
});

test("compare-reads.sh pairs rows by name with match_rows.py", () => {
  const text = read("compare-reads.sh");
  assert.match(text, /match_rows\.py/, "the report is made by the name matcher");
  assert.ok(readdirSync(benchDir).includes("match_rows.py"), "match_rows.py exists");
});

test("the Python row matcher tests pass", () => {
  const script = join(here, "linux-bench-match.test.py");
  let r = spawnSync("python3", ["-B", script], { encoding: "utf8" });
  if (r.error) r = spawnSync("python", ["-B", script], { encoding: "utf8" });
  assert.equal(r.status, 0, `${r.stdout}\n${r.stderr}`);
});
