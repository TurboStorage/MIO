import assert from "node:assert/strict";
import test from "node:test";
import { APP_VIEWS, LANES, laneForView, resolveRoute } from "../../src/navigation.ts";

test("the Flow view is a Live-lane view next to Live feed", () => {
  const live = LANES.find((lane) => lane.id === "live");
  assert.deepEqual(live.views.map((view) => view.id), ["visualizer", "live_drives", "feed", "flow", "memory", "gpu"]);
  assert.ok(APP_VIEWS.includes("flow"));
  assert.deepEqual(resolveRoute("flow"), { lane: "live", view: "flow" });
});

test("five primary lanes have deliberate landing views", () => {
  assert.deepEqual(LANES.map(({ id, landing }) => [id, landing]), [
    ["live", "visualizer"], ["files", "files"], ["drives", "disks"], ["benchmark", "bench"], ["results", "analysis"],
  ]);
});

test("every persisted view maps to one lane", () => {
  for (const view of APP_VIEWS) assert.ok(laneForView(view), `${view} has a lane`);
  assert.equal(laneForView("analysis"), "results");
  assert.equal(laneForView("tuning"), "drives");
  assert.equal(laneForView("replay"), "results");
  assert.equal(laneForView("live_drives"), "live");
  assert.equal(laneForView("flow"), "live");
});

test("lane, legacy and contextual routes resolve to existing destinations", () => {
  assert.deepEqual(resolveRoute("analysis"), { lane: "results", view: "analysis" });
  assert.deepEqual(resolveRoute("live"), { lane: "live", view: "visualizer" });
  assert.deepEqual(resolveRoute({ lane: "drives", view: "tuning" }), { lane: "drives", view: "tuning" });
  assert.deepEqual(resolveRoute({ lane: "drives", context: { deviceId: "nvme0n1" } }), {
    lane: "drives", view: "disks", context: { deviceId: "nvme0n1" },
  });
  assert.deepEqual(resolveRoute({ context: { runId: "run-42" } }), {
    lane: "results", view: "analysis", context: { runId: "run-42" },
  });
  assert.deepEqual(resolveRoute({ context: { path: "/mnt/data" } }), {
    lane: "files", view: "files", context: { path: "/mnt/data" },
  });
  assert.equal(resolveRoute("not-a-route"), null);
});
