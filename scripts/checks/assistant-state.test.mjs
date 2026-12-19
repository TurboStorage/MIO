import { test } from "node:test";
import assert from "node:assert/strict";
import { initialAssistant, reduceAssistant, canSubmitQuestion, recommendedModel, runtimeRecoveryHint } from "../../src/assistantState.ts";

test("fixture composer can submit canned requests without model settings", () => {
  const common = { listening: true, running: false, active: false, unloading: false, hasQuestion: true, configured: false };
  assert.equal(canSubmitQuestion({ ...common, fixtureMode: true }), true);
  assert.equal(canSubmitQuestion({ ...common, fixtureMode: false }), false);
  assert.equal(canSubmitQuestion({ ...common, fixtureMode: true, running: true }), false);
  assert.equal(canSubmitQuestion({ ...common, fixtureMode: true, active: true }), false);
  assert.equal(canSubmitQuestion({ ...common, fixtureMode: true, hasQuestion: false }), false);
});

test("model discovery selects only the exact recommended 8B file when no model is chosen", () => {
  const models = [{ path: "/models/Qwen3.8-27B.gguf" }, { path: "/models/Qwen3-8B-Q4_K_M.gguf" }];
  assert.equal(recommendedModel(models, ""), models[1].path);
  assert.equal(recommendedModel(models, models[0].path), models[0].path);
  assert.equal(recommendedModel([{ path: "/models/other-Qwen3-8B-Q4_K_M.gguf" }], ""), "");
  assert.equal(recommendedModel([{ path: "C:\\models\\Qwen3-8B-Q4_K_M.gguf" }], ""), "C:\\models\\Qwen3-8B-Q4_K_M.gguf");
});

test("local runtime failures show actionable recovery guidance", () => {
  assert.match(runtimeRecoveryHint("Choose an existing local llama-server executable and GGUF model by absolute path"), /Settings/);
  assert.match(runtimeRecoveryHint("failed to allocate CUDA buffer"), /context or GPU layers/);
  assert.match(runtimeRecoveryHint("Local model loading timed out"), /smaller model or context/);
  assert.match(runtimeRecoveryHint("unsupported model architecture"), /compatible GGUF/);
  assert.match(runtimeRecoveryHint("Local runtime exited while loading"), /diagnostic log/);
  assert.match(runtimeRecoveryHint("Canceled"), /incomplete/);
  assert.equal(runtimeRecoveryHint("Preparing the local model"), null);
});

test("reset ignores a late generation event and preserves the new conversation", () => {
  let state = initialAssistant("first");
  state = reduceAssistant(state, { type: "begin", conversationId: "first", requestId: "request", question: "hello" });
  state = reduceAssistant(state, { type: "reset", conversationId: "second" });
  state = reduceAssistant(state, { type: "event", conversationId: "first", requestId: "request", sequence: 1, kind: "text", text: "late" });
  assert.equal(state.conversationId, "second");
  assert.deepEqual(state.messages, []);
});

test("duplicate and out-of-order stream events cannot duplicate visible text", () => {
  let state = initialAssistant("chat");
  state = reduceAssistant(state, { type: "begin", conversationId: "chat", requestId: "request", question: "hello" });
  const event = { type: "event", conversationId: "chat", requestId: "request", sequence: 1, kind: "text", text: "one" };
  state = reduceAssistant(state, event);
  state = reduceAssistant(state, event);
  assert.equal(state.messages.at(-1).text, "one");
});

test("loading saved history replaces the visible conversation and rejects an earlier stream", () => {
  let state = initialAssistant("old");
  state = reduceAssistant(state, { type: "begin", conversationId: "old", requestId: "r", question: "old question" });
  state = reduceAssistant(state, { type: "load", conversationId: "saved", messages: [{ role: "user", text: "saved question" }] });
  state = reduceAssistant(state, { type: "event", conversationId: "old", requestId: "r", sequence: 1, kind: "text", text: "late" });
  assert.equal(state.conversationId, "saved");
  assert.deepEqual(state.messages, [{ role: "user", text: "saved question" }]);
});

test("loading and request failures are scoped to the active request", () => {
  let state = initialAssistant("chat");
  state = reduceAssistant(state, { type: "begin", conversationId: "chat", requestId: "r", question: "hi" });
  assert.equal(state.messages.length, 1);
  assert.match(state.status, /Sending your message/);
  state = reduceAssistant(state, { type: "event", conversationId: "chat", requestId: "r", sequence: 1, kind: "loading", text: "Loading model" });
  assert.match(state.status, /Message received.*Loading model/);
  state = reduceAssistant(state, { type: "event", conversationId: "chat", requestId: "r", sequence: 2, kind: "error", text: "Missing model" });
  assert.equal(state.status, "Error: Missing model");
  assert.equal(state.active, null);
  assert.match(state.messages.at(-1).text, /could not be completed: Missing model/);
  assert.equal(state.messages.at(-1).incomplete, undefined);
});

test("partial output is marked only after a failed response", () => {
  let state = initialAssistant("chat");
  state = reduceAssistant(state, { type: "begin", conversationId: "chat", requestId: "r", question: "hi" });
  state = reduceAssistant(state, { type: "event", conversationId: "chat", requestId: "r", sequence: 1, kind: "text", text: "First" });
  assert.equal(state.messages.at(-1).incomplete, undefined);
  state = reduceAssistant(state, { type: "event", conversationId: "chat", requestId: "r", sequence: 2, kind: "error", text: "Runtime exited" });
  assert.equal(state.messages.at(-2).incomplete, true);
  assert.match(state.messages.at(-1).text, /Runtime exited/);
});
