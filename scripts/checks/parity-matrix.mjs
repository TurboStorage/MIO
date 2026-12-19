// Checks the Windows/Linux implementation matrix and its redesign inventory.
// Usage: node scripts/checks/parity-matrix.mjs [path-to-FEATURE-PARITY.md] [path-to-capability-inventory.json]
import { existsSync, readFileSync } from "node:fs";
import { dirname, resolve, isAbsolute } from "node:path";
import { fileURLToPath } from "node:url";

const STATUSES = ["done", "partial", "refused", "missing", "n.a."];
const ACCEPTANCE = ["open", "closed"];
const here = dirname(fileURLToPath(import.meta.url));
const root = resolve(here, "../..");
const args = process.argv.slice(2);
const publicExport = args[0] === "--public-export";
if (publicExport) args.shift();
const matrixFile = resolve(args[0] ?? resolve(root, "docs/FEATURE-PARITY.md"));
const inventoryFile = resolve(args[1] ?? resolve(root, "docs/capability-inventory.json"));

// The private source tree retains both records. Public exports omit both; an explicit path or a partial pair still fails.
if (publicExport && args.length === 0 && !existsSync(matrixFile) && !existsSync(inventoryFile)) {
  console.log("parity-matrix: private matrix coverage unavailable in this export; no parity validation performed");
  process.exit(0);
}

// Splits one table line into trimmed cells; `\|` stays inside a cell.
function cells(line) {
  const out = [];
  let cur = "";
  for (let i = 0; i < line.length; i++) {
    if (line[i] === "\\" && line[i + 1] === "|") { cur += "|"; i++; }
    else if (line[i] === "|") { out.push(cur); cur = ""; }
    else cur += line[i];
  }
  out.push(cur);
  if (out[0]?.trim() === "") out.shift();
  if (out.length && out.at(-1)?.trim() === "") out.pop();
  return out.map((c) => c.trim());
}

const isTableLine = (line) => line.trimStart().startsWith("|");
const isSeparator = (cells_) => cells_.length > 0 && cells_.every((x) => /^:?-{3,}:?$/.test(x));
const problems = [];

let matrix;
let inventory;
try { matrix = readFileSync(matrixFile, "utf8"); }
catch (e) { console.error(`parity-matrix: cannot read ${matrixFile}: ${e.message}`); process.exit(1); }
try { inventory = JSON.parse(readFileSync(inventoryFile, "utf8")); }
catch (e) { console.error(`parity-matrix: cannot read valid inventory ${inventoryFile}: ${e.message}`); process.exit(1); }

if (!Array.isArray(inventory.capabilities)) problems.push("inventory must contain a capabilities array");
const inventoryById = new Map();
for (const item of inventory.capabilities ?? []) {
  if (!item.id || typeof item.id !== "string") problems.push("inventory capability has no stable string id");
  else if (inventoryById.has(item.id)) problems.push(`inventory repeats id ${item.id}`);
  else inventoryById.set(item.id, item);
}

const lines = matrix.replace(/^\uFEFF/, "").split(/\r?\n/);
const count = {
  windows: Object.fromEntries(STATUSES.map((s) => [s, 0])),
  linux: Object.fromEntries(STATUSES.map((s) => [s, 0])),
  acceptance: Object.fromEntries(ACCEPTANCE.map((s) => [s, 0])),
};
const seenIds = new Set();
let tables = 0;
let rows = 0;
let section = "";

function evidenceResolves(ref) {
  if (!ref || typeof ref.path !== "string" || !ref.path.trim()) return false;
  const path = isAbsolute(ref.path) ? ref.path : resolve(root, ref.path);
  let source;
  try { source = readFileSync(path, "utf8"); }
  catch { return false; }
  if (ref.kind === "test") {
    if (typeof ref.test !== "string" || !ref.test.trim() || !source.includes(ref.test)) return false;
    if (typeof ref.resultPath !== "string" || !ref.resultPath.trim()) return false;
    const resultPath = isAbsolute(ref.resultPath) ? ref.resultPath : resolve(root, ref.resultPath);
    try {
      const result = readFileSync(resultPath, "utf8");
      return result.includes(ref.test) && /\bpass(?:ed)?\b/i.test(result);
    } catch { return false; }
  }
  if (ref.kind === "native-check") {
    const required = [ref.revision, ref.environment, ref.steps, ref.outcome];
    if (required.some((value) => typeof value !== "string" || !value.trim())) return false;
    return required.every((value) => source.includes(value));
  }
  return false;
}

for (let i = 0; i < lines.length; i++) {
  const heading = /^#{1,6}\s+(.*)$/.exec(lines[i]);
  if (heading) section = heading[1];
  if (!isTableLine(lines[i])) continue;
  const header = cells(lines[i]);
  const sep = i + 1 < lines.length && isTableLine(lines[i + 1]) ? cells(lines[i + 1]) : [];
  if (!isSeparator(sep)) continue;
  let end = i + 2;
  while (end < lines.length && isTableLine(lines[end])) end++;
  const win = header.findIndex((h) => h.toLowerCase() === "windows");
  const lin = header.findIndex((h) => h.toLowerCase() === "linux");
  const idIndex = header.findIndex((h) => h.toLowerCase() === "inventory id");
  const acceptanceIndex = header.findIndex((h) => h.toLowerCase() === "acceptance");
  if (win < 0 || lin < 0) { i = end - 1; continue; }
  tables++;
  if (idIndex < 0 || acceptanceIndex < 0) {
    problems.push(`line ${i + 1} [${section}]: parity table needs Inventory ID and Acceptance columns`);
    i = end - 1;
    continue;
  }
  for (let r = i + 2; r < end; r++) {
    const row = cells(lines[r]);
    const name = row[header.findIndex((h) => h.toLowerCase() === "feature")] || row[0] || "(no feature name)";
    rows++;
    if (row.length !== header.length) {
      problems.push(`line ${r + 1} [${section}] "${name}": ${row.length} cells, header has ${header.length}`);
      continue;
    }
    const id = row[idIndex];
    const acceptance = row[acceptanceIndex];
    const item = inventoryById.get(id);
    if (!id) problems.push(`line ${r + 1} [${section}] "${name}": no inventory id`);
    else if (seenIds.has(id)) problems.push(`line ${r + 1} [${section}] "${name}": duplicate matrix id ${id}`);
    else seenIds.add(id);
    if (id && !item) problems.push(`line ${r + 1} [${section}] "${name}": inventory id ${id} has no inventory entry`);
    if (item && item.capability !== name) problems.push(`line ${r + 1} [${section}] "${name}": inventory ${id} names "${item.capability}"`);
    if (!ACCEPTANCE.includes(acceptance)) problems.push(`line ${r + 1} [${section}] "${name}": unknown acceptance "${acceptance}" (use ${ACCEPTANCE.join(", ")})`);
    else count.acceptance[acceptance]++;
    if (item && item.closure !== acceptance) problems.push(`line ${r + 1} [${section}] "${name}": inventory ${id} closure "${item.closure}" does not match "${acceptance}"`);
    for (const [os, idx, platform] of [["windows", win, item?.windows], ["linux", lin, item?.linux]]) {
      const status = row[idx];
      if (status === "") problems.push(`line ${r + 1} [${section}] "${name}": no ${os} status`);
      else if (!STATUSES.includes(status)) problems.push(`line ${r + 1} [${section}] "${name}": unknown ${os} status "${status}" (use ${STATUSES.join(", ")})`);
      else if (platform && platform.state !== status) problems.push(`line ${r + 1} [${section}] "${name}": inventory ${id} ${os} state "${platform.state}" does not match "${status}"`);
      else if (status && STATUSES.includes(status)) count[os][status]++;
      if (item && platform && item.baseStates?.[os] !== undefined && status !== item.baseStates[os] && ["refused", "n.a."].includes(status)) {
        const refs = platform.proofRefs;
        if (!(platform.reason?.trim() && Array.isArray(refs) && refs.some(evidenceResolves))) {
          problems.push(`line ${r + 1} [${section}] "${name}": changed ${os} ${status} limitation needs a reason and resolvable evidence`);
        }
      }
      if (acceptance === "closed" && platform) {
        const refs = platform.proofRefs;
        if (status === "missing" || status === "partial") {
          problems.push(`line ${r + 1} [${section}] "${name}": ${os} status ${status} cannot be closed`);
        }
        if (["done", "partial"].includes(status) && (!Array.isArray(refs) || !refs.length)) {
          problems.push(`line ${r + 1} [${section}] "${name}": closed ${os} status needs at least one proof reference`);
        } else if (Array.isArray(refs) && refs.length && !refs.some(evidenceResolves)) {
          problems.push(`line ${r + 1} [${section}] "${name}": no ${os} proof reference resolves`);
        }
        if (["refused", "n.a."].includes(status) && !(platform.reason && platform.reason.trim() && Array.isArray(refs) && refs.some(evidenceResolves))) {
          problems.push(`line ${r + 1} [${section}] "${name}": closed ${os} ${status} needs a reason and evidence reference`);
        }
      }
    }
    if (acceptance === "closed" && item && !item.acceptanceCheck?.trim()) {
      problems.push(`line ${r + 1} [${section}] "${name}": closed inventory item needs an acceptance check`);
    }
    if (acceptance === "closed" && item && (!item.entryPoint?.trim() || /untraced|unknown|todo/i.test(item.entryPoint))) {
      problems.push(`line ${r + 1} [${section}] "${name}": closed inventory item needs a traced entry point`);
    }
    if (acceptance === "closed" && item && (!item.frontendCaller?.trim() || /untraced|unknown|todo/i.test(item.frontendCaller))) {
      problems.push(`line ${r + 1} [${section}] "${name}": closed inventory item needs a traced frontend caller`);
    }
    if (acceptance === "closed" && item && !item.candidateRevision?.trim()) {
      problems.push(`line ${r + 1} [${section}] "${name}": closed inventory item needs a candidate revision`);
    }
  }
  i = end - 1;
}

if (tables === 0 || rows === 0) problems.push(`no parity table found in ${matrixFile} (a table needs Windows and Linux columns and at least one row)`);
for (const id of inventoryById.keys()) if (!seenIds.has(id)) problems.push(`inventory id ${id} has no parity matrix row`);

const fmt = (values) => STATUSES.map((status) => `${status} ${values[status]}`).join(", ");
console.log(`parity-matrix: ${rows} rows in ${tables} tables; acceptance open ${count.acceptance.open}, closed ${count.acceptance.closed}`);
console.log(`  Windows: ${fmt(count.windows)}`);
console.log(`  Linux:   ${fmt(count.linux)}`);
if (problems.length) {
  console.error(`parity-matrix: ${problems.length} problem(s)`);
  for (const problem of problems) console.error(`  ${problem}`);
  process.exit(1);
}
