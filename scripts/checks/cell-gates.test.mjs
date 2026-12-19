// Source checks for the gates between Cell and the benchmark: an approved assistant start only opens the app's own
// confirmation, every benchmark start takes the assistant interlock first, and the accessibility tile feed is throttled.
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";

const source = (path) => readFile(new URL(path, import.meta.url), "utf8");

// The body of each `#[tauri::command]` item (from its attribute to the next one), keyed by function name.
function commandBodies(rust) {
  const bodies = new Map();
  for (const block of rust.split("#[tauri::command]").slice(1)) {
    const name = /fn\s+(\w+)\s*[(<]/.exec(block)?.[1];
    if (name) bodies.set(name, block);
  }
  return bodies;
}

test("every benchmark start command takes the assistant interlock before it spawns a run", async () => {
  const [lib, linux] = await Promise.all([
    source("../../src-tauri/src/lib.rs"),
    source("../../src-tauri/src/linux_gui.rs"),
  ]);
  const starts = [
    ["lib.rs", commandBodies(lib), ["bench_start", "bench_start_multi", "drive_profile_start"]],
    ["linux_gui.rs", commandBodies(linux), ["bench_start", "bench_start_multi", "drive_profile_start"]],
  ];
  for (const [file, bodies, names] of starts) {
    for (const name of names) {
      const body = bodies.get(name);
      if (!body) continue; // a platform may not expose every start command
      const reserve = body.indexOf("reserve_benchmark()");
      const spawn = body.indexOf("spawn(");
      assert.ok(reserve >= 0, `${file} ${name} must call reserve_benchmark() before it starts a run`);
      assert.ok(spawn < 0 || reserve < spawn, `${file} ${name} must reserve before it spawns`);
    }
  }
  // The shared fixture start takes the lease too, so a mock job also blocks generation.
  assert.match(lib, /async fn start_fixture_bench[\s\S]*?reserve_benchmark\(\)/);
});

test("a confirmed assistant start opens the app's confirmation and never starts a run itself", async () => {
  const [context, proposals, actions] = await Promise.all([
    source("../../src/AssistantContext.tsx"),
    source("../../src/assistantProposals.ts"),
    source("../../src/assistantActions.ts"),
  ]);
  const branch = /case "request_start":([\s\S]*?)case "request_stop":/.exec(context)?.[1];
  assert.ok(branch, "the request_start branch exists");
  assert.match(branch, /setStartReview\(/, "a confirmed start sets the review that the confirmation reads");
  assert.doesNotMatch(branch, /benchStart|driveProfileStart|benchStartMulti|bench_start/, "a confirmed start must not call a start command");
  assert.doesNotMatch(proposals + actions, /benchStart|driveProfileStart|bench_start/, "proposal and action code never starts a run");
});

test("the accessibility tile feed is throttled and cancelled on unmount", async () => {
  const app = await source("../../src/App.tsx");
  assert.match(app, /import \{ throttleLatest \} from "\.\/throttle"/);
  assert.match(app, /useMemo\(\(\) => throttleLatest<FNode\[\]>\(/);
  assert.doesNotMatch(app, /onTiles=\{setA11yTiles\}/, "onTiles must not write the state unthrottled");
  assert.match(app, /useEffect\(\(\) => \(\) => pushA11yTiles\.cancel\(\), \[pushA11yTiles\]\)/);
  assert.equal((app.match(/onTiles=\{\(tiles\) => pushA11yTiles\.push\(tiles\)\}/g) ?? []).length, 2);
});

test("an assistant-reviewed start sends its reviewed profile and the backend checks it before it starts", async () => {
  const [api, runner, lib, linux] = await Promise.all([
    source("../../src/api.ts"),
    source("../../src/components/BenchRunner.tsx"),
    source("../../src-tauri/src/lib.rs"),
    source("../../src-tauri/src/linux_gui.rs"),
  ]);
  assert.match(api, /benchStart: \(config, reviewedProfile\) => invoke\("bench_start", \{ config, reviewedProfile: reviewedProfile \?\? null \}\)/);
  assert.match(runner, /const reviewedProfile = startReview\.targetIdentity \? profile : undefined;/);
  assert.match(runner, /: api\.benchStart\(cfg, reviewedProfile\);/);
  for (const [file, rust] of [["lib.rs", lib], ["linux_gui.rs", linux]]) {
    const body = commandBodies(rust).get("bench_start");
    assert.ok(body, `${file} exposes bench_start`);
    assert.match(body, /reviewed_profile: Option<serde_json::Value>/, `${file} bench_start takes the reviewed profile`);
    const check = body.indexOf("reviewed_start_profile(");
    const spawn = body.indexOf("spawn(");
    assert.ok(check >= 0 && (spawn < 0 || check < spawn), `${file} bench_start checks the reviewed profile before it spawns`);
  }
});
