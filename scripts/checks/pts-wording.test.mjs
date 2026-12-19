import assert from "node:assert/strict";
import test from "node:test";
import { readdir, readFile } from "node:fs/promises";
import { fileURLToPath } from "node:url";
import path from "node:path";

// Wording rules: no "PTS-like", no "Swordfish" label (a management API, not a test), and no
// "-style" / "-like" tool names on benchmark presets or UI copy. Patterns are narrow on purpose: CSS font-style and
// code identifiers such as sweep-like are not user copy.
const SRC = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../../src");
const FORBIDDEN = [
  { name: "PTS-like", re: /PTS-like/i },
  { name: "Swordfish label", re: /Swordfish/ },
  { name: "tool-style or -like copy", re: /\b(IOMeter|Iometer|fio|CDM|checkpoint|mmap|ransomware|llama\.cpp mmap)-(style|like)\b/i },
];

async function sourceFiles(dir) {
  const out = [];
  for (const entry of await readdir(dir, { withFileTypes: true })) {
    const full = path.join(dir, entry.name);
    if (entry.isDirectory()) out.push(...(await sourceFiles(full)));
    else if (/\.(ts|tsx)$/.test(entry.name)) out.push(full);
  }
  return out;
}

test("src/ carries no PTS-like, Swordfish label or tool-style preset wording", async () => {
  const hits = [];
  for (const file of await sourceFiles(SRC)) {
    const lines = (await readFile(file, "utf8")).split("\n");
    lines.forEach((line, i) => {
      for (const rule of FORBIDDEN) if (rule.re.test(line)) hits.push(`${path.relative(SRC, file)}:${i + 1} [${rule.name}] ${line.trim().slice(0, 140)}`);
    });
  }
  assert.deepEqual(hits, [], "forbidden wording found");
});

test("the Swordfish preset has MapIO's own name and id", async () => {
  const { BENCHMARKS } = await import("../../src/benchmarks/index.ts");
  const mixed = BENCHMARKS.find((b) => b.id === "mapio-service-class-mixed");
  assert.ok(mixed, "mapio-service-class-mixed is a catalog preset");
  assert.equal(mixed.name, "MapIO Mixed Service-Class Profile (32 GiB span)");
  assert.equal(BENCHMARKS.some((b) => b.id === "swordfish-mixed"), false, "old id is gone");
});
