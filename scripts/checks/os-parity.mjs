// Fails when something works on one operating system only and is not in the frozen list (os-parity-known.json).
// Two sources: the app commands lib.rs (Windows) and linux_gui.rs (Linux) register, and the rows of docs/FEATURE-PARITY.md.
// The list only gets shorter: LIMIT is its length on the day it was made, and an entry whose gap is closed has to go.
// Usage: node scripts/checks/os-parity.mjs [root folder]
import { existsSync, readFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

export const LIMIT = 29;

/** The command names inside a source file's `generate_handler![...]`. */
export function commands(source) {
  const body = /generate_handler!\[([\s\S]*?)\n\s*\]\)/.exec(source)?.[1];
  if (!body) throw new Error("no generate_handler![...] list found");
  return new Set(body.replace(/\/\/.*$/gm, "").replace(/#\[[^\]]*\]/g, "").split(",").map((x) => x.trim().split("::").pop()).filter(Boolean));
}

/** The matrix rows that exist on one system only: [id, windows, linux]. A partial feature exists; missing, refused and n.a. do not. */
export function oneSided(matrix) {
  const has = (s) => s === "done" || s === "partial";
  const out = [];
  let win = -1, lin = -1;
  for (const line of matrix.split(/\r?\n/)) {
    if (!line.startsWith("|")) { win = lin = -1; continue; }
    const cells = line.split(/(?<!\\)\|/).slice(1, -1).map((c) => c.trim());
    if (cells.includes("Windows") && cells.includes("Linux")) { win = cells.indexOf("Windows"); lin = cells.indexOf("Linux"); continue; }
    if (win < 0 || !/^CAP-/.test(cells[0] ?? "")) continue;
    if (has(cells[win]) !== has(cells[lin])) out.push([cells[0], cells[win], cells[lin]]);
  }
  return out;
}

/** Every problem, as text. `matrix` is null where the tree has none (the public copy). */
export function check({ windows, linux, matrix, known, limit = LIMIT }) {
  const w = commands(windows), l = commands(linux);
  const gaps = new Map();
  const twin = known.sameFeature ?? {};
  for (const c of w) if (!l.has(c)) gaps.set(c, `the app command ${c} is registered on Windows only`);
  for (const c of l) if (!w.has(c) && !(twin[c] && w.has(twin[c]))) gaps.set(c, `the app command ${c} is registered on Linux only`);
  if (matrix != null) for (const [id, a, b] of oneSided(matrix)) gaps.set(id, `${id} is ${a} on Windows and ${b} on Linux`);
  const problems = [];
  for (const [id, text] of gaps) if (!(id in known.gaps)) problems.push(`${text}. Build it on the other system in the same change; a feature is not done on one system.`);
  for (const [id, why] of Object.entries(known.gaps)) {
    if (typeof why !== "string" || !why.trim()) problems.push(`${id} is in the known list without a reason`);
    if (!gaps.has(id) && (matrix != null || !id.startsWith("CAP-"))) problems.push(`${id} is no longer one-sided: take it out of os-parity-known.json and lower LIMIT`);
  }
  const n = Object.keys(known.gaps).length;
  if (n > limit) problems.push(`the known list has ${n} entries, more than ${limit}: it only gets shorter`);
  return problems;
}

if (process.argv[1] && import.meta.url === pathToFileURL(resolve(process.argv[1])).href) {
  const here = dirname(fileURLToPath(import.meta.url));
  const root = resolve(process.argv[2] ?? join(here, "../.."));
  const read = (p) => readFileSync(join(root, p), "utf8");
  const matrix = existsSync(join(root, "docs/FEATURE-PARITY.md")) ? read("docs/FEATURE-PARITY.md") : null;
  const known = JSON.parse(read("scripts/checks/os-parity-known.json"));
  const problems = check({ windows: read("src-tauri/src/lib.rs"), linux: read("src-tauri/src/linux_gui.rs"), matrix, known });
  if (problems.length) {
    console.error(`os-parity: ${problems.length} problem(s)`);
    for (const p of problems) console.error(`  ${p}`);
    process.exit(1);
  }
  console.log(`os-parity: every app command and feature is on both systems, except ${Object.keys(known.gaps).length} known gaps`);
}
