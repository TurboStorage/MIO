import { test } from "node:test";
import assert from "node:assert/strict";
import { retrieveSections, packContext } from "../../src/assistantReference.ts";
import { BUILTIN } from "../../src/benchProfile.ts";

test("profile reference follows the app's current built-in catalog", () => {
  const reference = retrieveSections("choose profiles", 4).find((s) => s.id === "profiles");
  assert.ok(reference);
  for (const profile of BUILTIN) assert.ok(reference.text.includes(profile.name));
});

test("retrieval prioritizes the requested benchmark concept", () => {
  const sections = retrieveSections("How does queue depth per worker relate to threads?", 2);
  assert.equal(sections[0].id, "queue-depth");
});

test("method and phase questions retrieve grounded guidance", () => {
  assert.ok(retrieveSections("recommend a sustained method for cache behavior", 4).some((s) => s.id === "methods"));
  assert.ok(retrieveSections("which phases include cleanup and idle?", 4).some((s) => s.id === "phases"));
});

test("context reports missing results rather than inventing measurements", () => {
  const context = packContext("explain results", { tab: "bench", target: null, profile: null, activePhase: null, selectedResult: null }, [], 1000);
  assert.match(context, /No result is selected/);
  assert.match(context, /No file target is selected/);
});

test("context publishes only the app-owned navigation IDs", () => {
  const context = packContext("open benchmark", { tab: "treemap", target: null, profile: null, activePhase: null, selectedResult: null }, [], 1200);
  assert.match(context, /Available MapIO tab IDs: .*bench/);
  assert.doesNotMatch(context, /https?:\/\//);
});

test("context tells the model when older turns were omitted", () => {
  const turns = Array.from({ length: 30 }, (_, i) => ({ role: "user", text: `turn ${i} ${"detail ".repeat(50)}` }));
  const context = packContext("queue depth", { tab: "bench", target: null, profile: null, activePhase: null, selectedResult: null }, turns, 800);
  assert.match(context, /older conversation.*omitted/i);
  assert.ok(context.length <= 3200);
});
