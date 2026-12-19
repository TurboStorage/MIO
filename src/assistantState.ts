export type AssistantMessage = { role: "user" | "assistant"; text: string; incomplete?: boolean };
export interface AssistantState {
  conversationId: string;
  messages: AssistantMessage[];
  active: { requestId: string; sequence: number } | null;
  status: string;
}
export type AssistantAction =
  | { type: "reset"; conversationId: string }
  | { type: "load"; conversationId: string; messages: AssistantMessage[] }
  | { type: "begin"; conversationId: string; requestId: string; question: string }
  | { type: "event"; conversationId: string; requestId: string; sequence: number; kind: "text" | "loading" | "completion" | "cancellation" | "error"; text?: string };

export function canSubmitQuestion(state: { listening: boolean; running: boolean; active: boolean; unloading: boolean; hasQuestion: boolean; configured: boolean; fixtureMode: boolean }): boolean {
  return state.listening && !state.running && !state.active && !state.unloading && state.hasQuestion && (state.fixtureMode || state.configured);
}

/** Prefer the recommended model only when discovery found its exact filename. */
export function recommendedModel(models: { path: string }[], current: string): string {
  if (current.trim()) return current;
  return models.find(({ path }) => /(?:^|[\\/])Qwen3-8B-Q4_K_M\.gguf$/i.test(path))?.path ?? "";
}

/** Map common local-runtime failures to a concrete recovery action. */
export function runtimeRecoveryHint(status: string): string | null {
  const text = status.toLowerCase();
  if (/missing|not found|choose an existing local|does not exist/.test(text)) return "Choose an existing llama-server executable and GGUF model in Settings, or request the optional model download.";
  if (/incompatib|unsupported model|unknown model architecture|chat template/.test(text)) return "Choose a llama.cpp-compatible GGUF model with a supported chat template.";
  if (/out of memory|failed to alloc|allocation failed|cuda.*memory|memory allocation/.test(text)) return "Reduce context or GPU layers, choose CPU mode, or select a smaller model.";
  if (/timed out|timeout/.test(text)) return "Model loading timed out. Check the local server and model paths, then try a smaller model or context.";
  if (/canceled|cancelled/.test(text)) return "The response was canceled; any partial text remains marked incomplete.";
  if (/runtime exited|process exited|server exited|connection refused|worker is unavailable|crashed/.test(text)) return "The local runtime stopped. Check the executable and its diagnostic log; MapIO will start its owned server again on the next request.";
  return null;
}

export function initialAssistant(conversationId: string): AssistantState {
  return { conversationId, messages: [], active: null, status: "unavailable" };
}

export function reduceAssistant(state: AssistantState, action: AssistantAction): AssistantState {
  if (action.type === "reset") return initialAssistant(action.conversationId);
  if (action.type === "load") return { ...initialAssistant(action.conversationId), messages: action.messages };
  if (action.conversationId !== state.conversationId) return state;
  if (action.type === "begin") {
    if (state.active) return state;
    return { ...state, active: { requestId: action.requestId, sequence: 0 }, status: "Sending your message…",
      messages: [...state.messages, { role: "user", text: action.question }] };
  }
  if (!state.active || state.active.requestId !== action.requestId || action.sequence <= state.active.sequence) return state;
  const messages = state.messages.slice();
  const last = messages[messages.length - 1];
  if (!last) return state;
  if (action.kind === "loading") return { ...state, active: { ...state.active, sequence: action.sequence }, status: `Message received · ${action.text || "Preparing a response…"}` };
  if (action.kind === "text") {
    if (last.role === "assistant") messages[messages.length - 1] = { ...last, text: last.text + (action.text ?? "") };
    else messages.push({ role: "assistant", text: action.text ?? "" });
    return { ...state, messages, active: { ...state.active, sequence: action.sequence }, status: "Message received · Cell is responding…" };
  }
  const partial = last.role === "assistant" && !!last.text;
  if (action.kind === "error") {
    if (partial) messages[messages.length - 1] = { ...last, incomplete: true };
    messages.push({ role: "assistant", text: `Your message could not be completed: ${action.text || "Unknown error"}` });
  } else if (action.kind === "cancellation") {
    if (partial) messages[messages.length - 1] = { ...last, incomplete: true };
    messages.push({ role: "assistant", text: "Response canceled. Any text above is partial." });
  } else if (!partial) messages.push({ role: "assistant", text: "The request finished without a response. Please try again." });
  return { ...state, messages, active: null, status: action.kind === "error" ? `Error: ${action.text || "Unknown error"}` : action.kind === "cancellation" ? "Response canceled" : partial ? "Response complete" : "No response received" };
}
