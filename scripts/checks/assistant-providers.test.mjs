import { test } from "node:test";
import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { chooseAssistantProvider, defaultAssistantSettings, isAssistantSettingsConfigured } from "../../src/assistantApi.ts";

test("Ollama chooses a chat model instead of an embeddings-only model", async () => {
  const { resolveDetectedAssistantSetup } = await import("../../src/assistantApi.ts");
  const status = provider("ollama", true, ["nomic-embed-text:latest", "qwen3:0.6b"]);
  status.models[0].chat_capable = false;
  status.models[1].chat_capable = true;
  const empty = resolveDetectedAssistantSetup({ ...defaultAssistantSettings }, { models: [], runtimes: [] }, [status]);
  assert.equal(empty.settings.provider_model, "qwen3:0.6b");
  const saved = resolveDetectedAssistantSetup({ ...defaultAssistantSettings, provider: "ollama", provider_model: "nomic-embed-text:latest" }, { models: [], runtimes: [] }, [status]);
  assert.equal(saved.settings.provider_model, "qwen3:0.6b");
  assert.equal(saved.autoConfigured, true);
});

test("an installed offline Ollama with a known model can accept a prompt", async () => {
  const { providerModelAvailable } = await import("../../src/assistantApi.ts");
  assert.equal(typeof providerModelAvailable, "function");
  assert.equal(providerModelAvailable("ollama", "qwen3:0.6b", provider("ollama", false, ["qwen3:0.6b"], true)), true);
  assert.equal(providerModelAvailable("jan", "model", provider("jan", false, ["model"], true)), false);
});

const localModel = (name) => ({ path: `/models/${name}`, bytes: 5_000_000_000 });
const localRuntime = (path = "/bin/llama-server") => ({ path });
const provider = (kind, reachable, names = [], installed = reachable) => ({
  kind,
  endpoint: "http://127.0.0.1",
  installed,
  reachable,
  models: names.map((name) => ({ name, bytes: null, owner: null })),
  error: reachable ? null : "not running",
});

test("legacy local setup stays the default and auto-selects the recommended discovered model", () => {
  const chosen = chooseAssistantProvider(
    { ...defaultAssistantSettings },
    { models: [localModel("other.gguf"), localModel("Qwen3-8B-Q4_K_M.gguf")], runtimes: [localRuntime()] },
    [provider("ollama", true, ["qwen3:8b"])],
  );
  assert.equal(chosen.provider, "llama_cpp");
  assert.match(chosen.model, /Qwen3-8B-Q4_K_M\.gguf$/);
  assert.equal(chosen.executable, "/bin/llama-server");
  assert.equal(chosen.provider_model, "");
});

test("an incomplete GGUF setup does not hide a usable detected provider", () => {
  const chosen = chooseAssistantProvider(
    { ...defaultAssistantSettings },
    { models: [localModel("Qwen3-8B-Q4_K_M.gguf")], runtimes: [] },
    [provider("ollama", true, ["qwen3:8b"])],
  );
  assert.equal(chosen.provider, "ollama");
  assert.equal(chosen.provider_model, "qwen3:8b");
});

test("a saved projector selection is recovered to a real local provider", () => {
  const chosen = chooseAssistantProvider(
    { ...defaultAssistantSettings, executable: "C:/llama/llama-server.exe", model: "E:/models/mmproj-Gemma-4-12B-Heretic.gguf" },
    { models: [localModel("mmproj-Gemma-4-12B-Heretic.gguf")], runtimes: [localRuntime("C:/llama/llama-server.exe")] },
    [provider("ollama", true, ["qwen3.8:27b"])],
  );
  assert.equal(chosen.provider, "ollama");
  assert.equal(chosen.provider_model, "qwen3.8:27b");
  assert.equal(chosen.model, "");
  assert.equal(chosen.executable, "");
});

test("Cell does not enable sending with a saved projector path", async () => {
  const saved = { ...defaultAssistantSettings, executable: "C:/llama/llama-server.exe", model: "E:/models/mmproj-Gemma-4.gguf" };
  assert.equal(isAssistantSettingsConfigured(saved), false);
  const ui = await readFile(new URL("../../src/components/CellAssistant.tsx", import.meta.url), "utf8");
  assert.match(ui, /const savedConfigured = isAssistantSettingsConfigured\(savedSettings\)/);
  assert.match(ui, /savedProviderModelAvailable/);
  assert.match(ui, /const configuredStatus = savedConfigured/);
  assert.match(ui, /const configuredStatus = savedConfigured/);
});

test("startup can persist only a complete automatically detected setup", async () => {
  const { resolveDetectedAssistantSetup } = await import("../../src/assistantApi.ts");
  const external = resolveDetectedAssistantSetup(
    { ...defaultAssistantSettings },
    { models: [], runtimes: [] },
    [provider("ollama", true, ["qwen3:8b"])],
  );
  assert.equal(external.autoConfigured, true);
  assert.equal(external.settings.provider, "ollama");

  const incomplete = resolveDetectedAssistantSetup(
    { ...defaultAssistantSettings },
    { models: [localModel("Qwen3-8B-Q4_K_M.gguf")], runtimes: [] },
    [provider("ollama", false)],
  );
  assert.equal(incomplete.autoConfigured, false);
});

test("late discovery cannot replace settings edited after its scan began", async () => {
  const { discoveryCanApplyDraft, saveCanClearDraftDirty } = await import("../../src/assistantApi.ts");
  assert.equal(discoveryCanApplyDraft(4, 4, false), true);
  assert.equal(discoveryCanApplyDraft(4, 5, false), false);
  assert.equal(discoveryCanApplyDraft(4, 4, true), false);
  assert.equal(saveCanClearDraftDirty(5, 5), true);
  assert.equal(saveCanClearDraftDirty(5, 6), false);
});

test("explicit provider and model selections survive refreshed discovery", () => {
  const selected = { ...defaultAssistantSettings, provider: "ollama", provider_model: "qwen3:8b" };
  const chosen = chooseAssistantProvider(selected, { models: [], runtimes: [] }, [
    provider("ollama", true, ["llama3.2:3b", "qwen3:8b"]),
    provider("lm_studio", true, ["other/model"]),
  ]);
  assert.equal(chosen.provider, "ollama");
  assert.equal(chosen.provider_model, "qwen3:8b");
});

test("an empty setup auto-selects the first reachable detected provider model", () => {
  const chosen = chooseAssistantProvider({ ...defaultAssistantSettings }, { models: [], runtimes: [] }, [
    provider("ollama", false),
    provider("lm_studio", true, ["qwen/qwen3-8b"]),
  ]);
  assert.equal(chosen.provider, "lm_studio");
  assert.equal(chosen.provider_model, "qwen/qwen3-8b");
});

test("an empty setup selects an installed Ollama model even while its server is stopped", () => {
  const chosen = chooseAssistantProvider({ ...defaultAssistantSettings }, { models: [], runtimes: [] }, [
    provider("ollama", false, ["qwen3.8:27b"], true),
  ]);
  assert.equal(chosen.provider, "ollama");
  assert.equal(chosen.provider_model, "qwen3.8:27b");
});

test("a chosen provider with no model picks its first discovered model; no discovery preserves an empty local setup", () => {
  const selectedProvider = chooseAssistantProvider(
    { ...defaultAssistantSettings, provider: "jan" },
    { models: [], runtimes: [] },
    [provider("jan", true, ["jan-model"])],
  );
  assert.equal(selectedProvider.provider, "jan");
  assert.equal(selectedProvider.provider_model, "jan-model");

  const empty = chooseAssistantProvider({ ...defaultAssistantSettings }, { models: [], runtimes: [] }, [provider("ollama", false)]);
  assert.equal(empty.provider, "llama_cpp");
  assert.equal(empty.model, "");
  assert.equal(empty.executable, "");
});

test("provider settings show discovery status and model choices without asking users for endpoint URLs", async () => {
  const api = await readFile(new URL("../../src/assistantApi.ts", import.meta.url), "utf8");
  const ui = await readFile(new URL("../../src/components/CellAssistant.tsx", import.meta.url), "utf8");
  const context = await readFile(new URL("../../src/AssistantContext.tsx", import.meta.url), "utf8");
  const bridge = await readFile(new URL("../../src/CellWindowBridge.tsx", import.meta.url), "utf8");
  const store = await readFile(new URL("../../src-tauri/src/assistant_store.rs", import.meta.url), "utf8");
  assert.match(api, /assistant_discover_providers/);
  assert.match(ui, /provider\.reachable/);
  assert.match(ui, /resolveDetectedAssistantSetup/);
  assert.match(ui, /configured it automatically/);
  assert.match(ui, /Refresh local model detection/);
  assert.match(ui, /discoveryCanApplyDraft/);
  assert.match(ui, /saveCanClearDraftDirty\(saveRevision, draftRevision\.current\)/);
  assert.match(ui, /discoverModels\(modelDirectory\)\.then\(\(found\) => \{ setModels\(found\); markDraftDirty\(\); setSettingsDraft/);
  assert.match(ui, /downloadModel\(\)\.then\(\(path\) => \{ markDraftDirty\(\); setSettingsDraft/);
  assert.match(ui, /!detached && canApply && setup\.autoConfigured/);
  assert.match(ui, /!settingsLoaded/);
  assert.match(context, /saved\.status === "fulfilled"\) \{ setSettings\(saved\.value\); setSettingsLoaded\(true\); \}/);
  assert.match(bridge, /settingsLoaded: assistant\.settingsLoaded/);
  assert.match(bridge, /if \(!saved\) throw new Error\("Settings could not be saved in the main Cell window"\)/);
  assert.match(ui, /not detected/);
  assert.match(ui, /installed.*API unavailable/i);
  assert.match(ui, /provider_model/);
  assert.match(ui, /Choose a downloaded model/);
  assert.match(ui, /Ollama/);
  assert.match(ui, /LM Studio/);
  assert.match(store, /serde\(default = "default_provider"\)/);
  assert.match(store, /fn default_provider\(\) -> String \{ "llama_cpp"\.into\(\) \}/);
  assert.doesNotMatch(ui, /Provider endpoint|Server URL|Base URL/i);
});

test("Cell mascot keeps the Eyes on Flash brand colors across MapIO themes", async () => {
  const mascot = await readFile(new URL("../../src/components/CellMascot.css", import.meta.url), "utf8");
  assert.match(mascot, /--cell-ink:\s*#13242b/i);
  assert.match(mascot, /--cell-ink-soft:\s*#334b53/i);
  assert.match(mascot, /--cell-paper:\s*#f5f6f3/i);
  assert.match(mascot, /--cell-teal:\s*#0c7065/i);
  assert.match(mascot, /--cell-copper:\s*#b87333/i);
  assert.match(mascot, /\.gate\s*\{\s*fill:\s*var\(--cell-teal\)/);
  assert.doesNotMatch(mascot, /\.gate\s*\{\s*fill:\s*var\(--read\)/);
});
