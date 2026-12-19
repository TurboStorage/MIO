import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { copyFileSync, mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import test from "node:test";

const checker = fileURLToPath(new URL("./parity-matrix.mjs", import.meta.url));
const sourceFile = fileURLToPath(import.meta.url);
const inventoryId = "CAP-TEST-001";
// These fixtures are small JSON and Markdown files, not drive I/O, so they never need a test drive. MAPIO_TEST_DIR wins
// when set; otherwise the OS temp folder is used.
function fixtureRoot() {
  if (process.env.MAPIO_TEST_DIR) return process.env.MAPIO_TEST_DIR;
  return join(tmpdir(), "mapio-checks");
}
const testRoot = fixtureRoot();
const matrixText = `| Inventory ID | Feature | Windows | Linux | Acceptance |\n| --- | --- | --- | --- | --- |\n| ${inventoryId} | test capability | done | done | closed |\n`;

function withFixture(callback) {
  mkdirSync(testRoot, { recursive: true });
  const dir = mkdtempSync(join(testRoot, "parity-matrix-"));
  try {
    return callback(dir);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
}

test("an export without both private records reports unavailable; a partial pair or explicit missing path fails", () => {
  withFixture((dir) => {
    const scripts = join(dir, "scripts", "checks");
    mkdirSync(scripts, { recursive: true });
    const copy = join(scripts, "parity-matrix.mjs");
    copyFileSync(checker, copy);
    const run = (...args) => spawnSync(process.execPath, [copy, ...args], { encoding: "utf8" });
    assert.notEqual(run().status, 0, "private default fails when both records are missing");
    const missing = run("--public-export");
    assert.equal(missing.status, 0);
    assert.match(missing.stdout, /private matrix coverage unavailable.*no parity validation performed/);
    assert.notEqual(run(join(dir, "missing.md")).status, 0);
    mkdirSync(join(dir, "docs"));
    writeFileSync(join(dir, "docs", "FEATURE-PARITY.md"), matrixText);
    assert.notEqual(run().status, 0, "one missing record is an error");
    assert.notEqual(run("--public-export").status, 0, "a partial pair fails in public mode too");
  });
});

function testProof(dir, platform, { savedResult = true } = {}) {
  const test = `${platform}-proof-token`;
  const proof = { kind: "test", path: sourceFile, test };
  if (savedResult) {
    proof.resultPath = join(dir, `${platform}-test-result.txt`);
    writeFileSync(proof.resultPath, `PASS ${test}\n`);
  }
  return proof;
}

function runGate({ linuxProof = true, linuxReason = null, linuxResult = true } = {}) {
  return withFixture((dir) => {
    const matrix = join(dir, "FEATURE-PARITY.md");
    const inventoryFile = join(dir, "inventory.json");
    const capability = {
      id: inventoryId,
      capability: "test capability",
      closure: "closed",
      candidateRevision: "test-revision-1",
      entryPoint: "Benchmark > review and start.",
      frontendCaller: "src/components/BenchRunner.tsx",
      acceptanceCheck: "Run the capability through its actual entry point.",
      windows: {
        state: "done",
        proofRefs: [testProof(dir, "windows")],
      },
      linux: {
        state: "done",
        proofRefs: linuxProof ? [testProof(dir, "linux", { savedResult: linuxResult })] : [],
        reason: linuxReason,
      },
    };
    writeFileSync(matrix, matrixText);
    writeFileSync(inventoryFile, JSON.stringify({ capabilities: [capability] }));
    return spawnSync(process.execPath, [checker, matrix, inventoryFile], { encoding: "utf8" });
  });
}

test("closed parity rows need matching resolvable proof on Windows and Linux", () => {
  const result = runGate();
  assert.equal(result.status, 0, result.stderr);
});

test("a closed row with an unproven platform fails", () => {
  const result = runGate({ linuxProof: false });
  assert.equal(result.status, 1);
  assert.match(result.stderr, /closed linux status needs at least one proof reference/);
});

test("a source-code test name without a saved run result cannot close a row", () => {
  const result = runGate({ linuxResult: false });
  assert.equal(result.status, 1);
  assert.match(result.stderr, /no linux proof reference resolves/);
});

test("native-check evidence must resolve the recorded revision, environment, steps, and outcome", () => {
  withFixture((dir) => {
    const matrix = join(dir, "FEATURE-PARITY.md");
    const inventoryFile = join(dir, "inventory.json");
    const record = join(dir, "native-check.txt");
    const fields = {
      kind: "native-check",
      path: record,
      revision: "candidate-abc123",
      environment: "Windows 11 build 26100",
      steps: "Launch installed app and query disk history",
      outcome: "PASS: three history states observed",
    };
    writeFileSync(record, Object.values(fields).join("\n"));
    const capability = {
      id: inventoryId,
      capability: "test capability",
      closure: "closed",
      candidateRevision: fields.revision,
      entryPoint: "Live > disk history",
      frontendCaller: "src/App.tsx",
      acceptanceCheck: "Observe the three query states in the installed app.",
      windows: { state: "done", proofRefs: [fields] },
      linux: { state: "done", proofRefs: [fields] },
    };
    writeFileSync(matrix, matrixText);
    writeFileSync(inventoryFile, JSON.stringify({ capabilities: [capability] }));
    const result = spawnSync(process.execPath, [checker, matrix, inventoryFile], { encoding: "utf8" });
    assert.equal(result.status, 0, result.stderr);

    capability.linux.proofRefs[0] = { ...fields, environment: "" };
    writeFileSync(inventoryFile, JSON.stringify({ capabilities: [capability] }));
    const incomplete = spawnSync(process.execPath, [checker, matrix, inventoryFile], { encoding: "utf8" });
    assert.equal(incomplete.status, 1);
    assert.match(incomplete.stderr, /no linux proof reference resolves/);
  });
});

test("a closed refusal needs a reason and resolvable evidence", () => {
  withFixture((dir) => {
    const matrix = join(dir, "FEATURE-PARITY.md");
    const inventoryFile = join(dir, "inventory.json");
    writeFileSync(matrix, `| Inventory ID | Feature | Windows | Linux | Acceptance |\n| --- | --- | --- | --- | --- |\n| ${inventoryId} | test capability | done | refused | closed |\n`);
    const capability = {
      id: inventoryId,
      capability: "test capability",
      closure: "closed",
      candidateRevision: "test-revision-1",
      entryPoint: "Benchmark > review and start.",
      frontendCaller: "src/components/BenchRunner.tsx",
      acceptanceCheck: "Verify the platform's native refusal.",
      windows: { state: "done", proofRefs: [testProof(dir, "windows")] },
      linux: { state: "refused", proofRefs: [], reason: "" },
    };
    writeFileSync(inventoryFile, JSON.stringify({ capabilities: [capability] }));
    const result = spawnSync(process.execPath, [checker, matrix, inventoryFile], { encoding: "utf8" });
    assert.equal(result.status, 1);
    assert.match(result.stderr, /closed linux refused needs a reason and evidence reference/);
  });
});

test("changing an open platform row to a refusal requires a rationale and proof", () => {
  withFixture((dir) => {
    const matrix = join(dir, "FEATURE-PARITY.md");
    const inventoryFile = join(dir, "inventory.json");
    writeFileSync(matrix, `| Inventory ID | Feature | Windows | Linux | Acceptance |\n| --- | --- | --- | --- | --- |\n| ${inventoryId} | test capability | done | refused | open |\n`);
    const capability = {
      id: inventoryId,
      capability: "test capability",
      closure: "open",
      baseStates: { windows: "done", linux: "done" },
      windows: { state: "done", proofRefs: [] },
      linux: { state: "refused", proofRefs: [], reason: "" },
    };
    writeFileSync(inventoryFile, JSON.stringify({ capabilities: [capability] }));
    const result = spawnSync(process.execPath, [checker, matrix, inventoryFile], { encoding: "utf8" });
    assert.equal(result.status, 1);
    assert.match(result.stderr, /changed linux refused limitation needs a reason and resolvable evidence/);
  });
});

// Stable substrings resolved by the test runner above.
void "windows-proof-token";
void "linux-proof-token";
