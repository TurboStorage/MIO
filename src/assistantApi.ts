import { invoke } from "@tauri-apps/api/core";
import type { AssistantMessage } from "./assistantState";
import type { ProposalState } from "./assistantProposals";

export interface AssistantSettings {
  provider: AssistantProviderId;
  provider_model: string;
  executable: string;
  model: string;
  context: number;
  kv_cache: "q8_0" | "f16";
  acceleration: "auto" | "cpu" | "layers";
  gpu_layers: number;
}
export type AssistantProviderId = "llama_cpp" | "ollama" | "lm_studio" | "jan" | "localai" | "vllm" | "gpt4all";
export interface AssistantProviderModel { name: string; bytes: number | null; owner: string | null; chat_capable?: boolean | null }
export interface AssistantProviderStatus { kind: Exclude<AssistantProviderId, "llama_cpp">; endpoint: string; installed: boolean; reachable: boolean; models: AssistantProviderModel[]; error: string | null }
export interface LocalModelCatalog { models: { path: string; bytes: number }[]; runtimes: { path: string }[] }
export const defaultAssistantSettings: AssistantSettings = { provider: "llama_cpp", provider_model: "", executable: "", model: "", context: 4096, kv_cache: "q8_0", acceleration: "auto", gpu_layers: 0 };

function isProjectorModel(path: string): boolean {
  const name = path.split(/[\\/]/).pop() ?? path;
  return /(?:^|[._-])(?:mmproj|projector)(?:[._-]|$)/i.test(name);
}

export function isAssistantSettingsConfigured(settings: AssistantSettings): boolean {
  return settings.provider === "llama_cpp"
    ? !!settings.executable && !!settings.model && !isProjectorModel(settings.model)
    : !!settings.provider_model;
}

export function discoveryCanApplyDraft(scanRevision: number, currentRevision: number, wasDirtyAtStart: boolean): boolean {
  return !wasDirtyAtStart && scanRevision === currentRevision;
}

export function saveCanClearDraftDirty(saveRevision: number, currentRevision: number): boolean {
  return saveRevision === currentRevision;
}

export function providerModelAvailable(provider: AssistantProviderId, model: string, status?: AssistantProviderStatus | null): boolean {
  if (!status || !(status.reachable || (provider === "ollama" && status.installed))) return false;
  const item = status.models.find((candidate) => candidate.name === model);
  return !!model && (item ? item.chat_capable !== false : provider === "ollama" && !status.reachable);
}

/** Keep a user's saved choice; otherwise choose a detected local model automatically. */
export function chooseAssistantProvider(settings: AssistantSettings, local: LocalModelCatalog, providers: AssistantProviderStatus[]): AssistantSettings {
  const selected = { ...settings };
  if (selected.provider !== "llama_cpp") {
    const status = providers.find((item) => item.kind === selected.provider);
    const saved = status?.models.find((item) => item.name === selected.provider_model);
    if (!selected.provider_model || saved?.chat_capable === false) {
      selected.provider_model = status?.models.find((item) => item.chat_capable !== false)?.name ?? "";
    }
    return selected;
  }
  const runtime = selected.executable || local.runtimes[0]?.path || "";
  const savedModelIsProjector = isProjectorModel(selected.model);
  const discoveredModels = local.models.filter(({ path }) => !isProjectorModel(path));
  const model = (savedModelIsProjector ? "" : selected.model) || discoveredModels.find(({ path }) => /(?:^|[\\/])Qwen3-8B-Q4_K_M\.gguf$/i.test(path))?.path || discoveredModels[0]?.path || "";
  if (runtime && model) return { ...selected, executable: runtime, model };
  // A discovered GGUF is not usable by itself. Prefer a working local server
  // rather than filling half a llama.cpp configuration that cannot run.
  if ((settings.executable || settings.model) && !savedModelIsProjector) return selected;
  const available = providers.find((item) => item.reachable && item.models.some((model) => model.chat_capable !== false))
    ?? providers.find((item) => item.installed && item.models.some((model) => model.chat_capable !== false));
  if (available) {
    selected.provider = available.kind;
    selected.provider_model = available.models.find((model) => model.chat_capable !== false)!.name;
    selected.executable = "";
    selected.model = "";
  }
  return selected;
}

/** Resolve a setup suggestion and whether it is safe to persist automatically. */
export function resolveDetectedAssistantSetup(settings: AssistantSettings, local: LocalModelCatalog, providers: AssistantProviderStatus[]) {
  const detected = chooseAssistantProvider(settings, local, providers);
  const invalidSavedModel = providers.find((item) => item.kind === settings.provider)?.models
    .some((model) => model.name === settings.provider_model && model.chat_capable === false) ?? false;
  return { settings: detected, autoConfigured: (!isAssistantSettingsConfigured(settings) || invalidSavedModel) && isAssistantSettingsConfigured(detected) };
}
type StoredRecord = AssistantMessage & { conversation_id: string };
export const assistantApi = {
  discoverModels: (directory: string) => invoke<{ path: string; bytes: number }[]>("assistant_discover_models", { directory }),
  discoverLocalModels: () => invoke<{ models: { path: string; bytes: number }[]; runtimes: { path: string }[] }>("assistant_discover_local_models"),
  discoverProviders: () => invoke<AssistantProviderStatus[]>("assistant_discover_providers"),
  externalQuiescenceRequired: () => invoke<boolean>("assistant_external_quiescence_required"),
  acknowledgeExternalQuiescence: () => invoke<void>("assistant_ack_external_quiescence"),
  modelDestination: () => invoke<string>("assistant_model_destination"),
  downloadModel: () => invoke<string>("assistant_download_model"),
  settings: () => invoke<AssistantSettings>("assistant_settings"),
  saveSettings: (settings: AssistantSettings) => invoke<void>("assistant_save_settings", { settings }),
  list: () => invoke<string[]>("assistant_history_list"),
  load: (conversationId: string) => invoke<StoredRecord[]>("assistant_history_load", { conversationId }),
  deleteHistory: () => invoke<void>("assistant_history_delete"),
  send: (conversationId: string, requestId: string, question: string, context: string, snapshot: ProposalState, settings: AssistantSettings) => invoke<void>("assistant_send", { conversationId, requestId, question, context, snapshot, settings }),
  approveProposal: (id: string, current: ProposalState) => invoke<unknown>("assistant_proposal_approve", { id, current }),
  discardProposal: (id: string) => invoke<void>("assistant_proposal_discard", { id }),
  cancel: () => invoke<boolean>("assistant_cancel"),
  unload: () => invoke<void>("assistant_unload"),
};
