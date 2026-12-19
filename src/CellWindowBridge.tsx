import { createContext, useCallback, useContext, useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import { useAssistant } from "./AssistantContext";
import { defaultAssistantSettings, type AssistantSettings } from "./assistantApi";
import { initialAssistant, type AssistantState } from "./assistantState";
import type { Proposal } from "./assistantProposals";
import { useBenchmark } from "./BenchmarkContext";
import type { Profile } from "./benchProfile";
import type { Live } from "./benchState";
import { api } from "./api";

/**
 * Cell's pop-out uses one owner (the main webview) and one read/write proxy
 * (the secondary webview). Keeping the protocol here makes it impossible for
 * the pop-out to accidentally start a second assistant stream or benchmark.
 */
export const CELL_WINDOW_CHANNEL = "mapio.cell.window.v1";
export const CELL_WINDOW_PROTOCOL = 1 as const;

export interface CellWindowSnapshot {
  kind: "snapshot";
  protocol: typeof CELL_WINDOW_PROTOCOL;
  sender: "main";
  session: string;
  sequence: number;
  assistant: {
    state: AssistantState;
    draft: string;
    settings: AssistantSettings;
    history: string[];
    storageError: string | null;
    storageReady: boolean;
    settingsLoaded: boolean;
    listening: boolean;
    canceling: boolean;
    unloaded: boolean;
    unloading: boolean;
    runtimeInfo: string;
    proposals: Proposal[];
    actionNotice: string | null;
  };
  benchmark: {
    benchDrive: string | null;
    profile: Profile;
    stopRequested: boolean;
    live: Live | null;
    running: boolean;
  };
}
export type CellWindowAction =
  | { type: "setDraft"; value: string }
  | { type: "send"; draft?: string }
  | { type: "cancel" }
  | { type: "unload" }
  | { type: "saveSettings"; settings: AssistantSettings }
  | { type: "loadChat"; id: string }
  | { type: "deleteHistory" }
  | { type: "newChat" }
  | { type: "approve"; id: string }
  | { type: "dismissProposal"; id: string }
  | { type: "stopBenchmark" };

interface CellWindowHello {
  kind: "hello";
  protocol: typeof CELL_WINDOW_PROTOCOL;
  sender: "child";
  session: string;
}

interface CellWindowCommand {
  kind: "command";
  protocol: typeof CELL_WINDOW_PROTOCOL;
  sender: "child";
  session: string;
  requestId: string;
  action: CellWindowAction;
}

interface CellWindowAck {
  kind: "ack";
  protocol: typeof CELL_WINDOW_PROTOCOL;
  sender: "main";
  session: string;
  requestId: string;
  ok: boolean;
  error?: string;
}

type CellWindowMessage = CellWindowSnapshot | CellWindowHello | CellWindowCommand | CellWindowAck;

function newId(): string {
  return typeof crypto.randomUUID === "function" ? crypto.randomUUID() : `${Date.now()}-${Math.random().toString(16).slice(2)}`;
}

function isMessage(value: unknown): value is CellWindowMessage {
  if (!value || typeof value !== "object") return false;
  const message = value as Partial<CellWindowMessage>;
  return message.protocol === CELL_WINDOW_PROTOCOL && typeof message.kind === "string" && typeof message.sender === "string";
}

function makeChannel(): BroadcastChannel | null {
  return typeof BroadcastChannel === "undefined" ? null : new BroadcastChannel(CELL_WINDOW_CHANNEL);
}

/**
 * Mount this inside the existing AssistantProvider and BenchmarkProvider in
 * the main webview. It only forwards state and dispatches child commands to
 * the existing owners; it never creates another owner or invokes inference
 * from the child window.
 */
export function CellWindowMainBridge({ children }: { children?: ReactNode }) {
  const assistant = useAssistant();
  const benchmark = useBenchmark();
  const channelRef = useRef<BroadcastChannel | null>(null);
  const mainSession = useRef(newId());
  const sequence = useRef(0);
  const latest = useRef<CellWindowSnapshot | null>(null);
  const pendingSend = useRef<string | null>(null);
  const assistantRef = useRef(assistant);
  const benchmarkRef = useRef(benchmark);
  assistantRef.current = assistant;
  benchmarkRef.current = benchmark;

  const snapshot = useMemo<CellWindowSnapshot>(() => ({
    kind: "snapshot",
    protocol: CELL_WINDOW_PROTOCOL,
    sender: "main",
    session: mainSession.current,
    sequence: sequence.current,
    assistant: {
      state: assistant.state,
      draft: assistant.draft,
      settings: assistant.settings,
      history: assistant.history,
      storageError: assistant.storageError,
      storageReady: assistant.storageReady,
      settingsLoaded: assistant.settingsLoaded,
      listening: assistant.listening,
      canceling: assistant.canceling,
      unloaded: assistant.unloaded,
      unloading: assistant.unloading,
      runtimeInfo: assistant.runtimeInfo,
      proposals: assistant.proposals,
      actionNotice: assistant.actionNotice,
    },
    benchmark: {
      benchDrive: benchmark.benchDrive,
      profile: benchmark.profile,
      stopRequested: benchmark.stopRequested,
      live: benchmark.live,
      running: benchmark.running,
    },
  }), [assistant, benchmark]);

  const postSnapshot = useCallback((value: CellWindowSnapshot) => {
    latest.current = value;
    channelRef.current?.postMessage(value);
  }, []);

  useEffect(() => {
    const channel = makeChannel();
    channelRef.current = channel;
    if (!channel) return;
    const activeChannel = channel;
    const onMessage = (event: MessageEvent<unknown>) => {
      if (!isMessage(event.data) || event.data.sender !== "child") return;
      const message = event.data;
      if (message.kind === "hello") {
        if (latest.current) activeChannel.postMessage(latest.current);
        return;
      }
      if (message.kind !== "command") return;
      void handleAction(message).catch((error) => {
        const ack: CellWindowAck = { kind: "ack", protocol: CELL_WINDOW_PROTOCOL, sender: "main", session: message.session, requestId: message.requestId, ok: false, error: String(error) };
        activeChannel.postMessage(ack);
      });
    };
    channel.addEventListener("message", onMessage);
    return () => { channel.removeEventListener("message", onMessage); channel.close(); channelRef.current = null; };

    async function handleAction(message: CellWindowCommand) {
      const action = message.action;
      const currentAssistant = assistantRef.current;
      const currentBenchmark = benchmarkRef.current;
      switch (action.type) {
        case "setDraft": currentAssistant.setDraft(action.value); break;
        case "send":
          if (action.draft !== undefined && currentAssistant.draft !== action.draft) pendingSend.current = action.draft;
          if (action.draft === undefined || currentAssistant.draft === action.draft) void currentAssistant.send();
          else currentAssistant.setDraft(action.draft);
          break;
        case "cancel": await currentAssistant.cancel(); break;
        case "unload": await currentAssistant.unload(); break;
        case "saveSettings": {
          const saved = await currentAssistant.saveSettings(action.settings);
          if (!saved) throw new Error("Settings could not be saved in the main Cell window");
          break;
        }
        case "loadChat": await currentAssistant.loadChat(action.id); break;
        case "deleteHistory": await currentAssistant.deleteHistory(); break;
        case "newChat": currentAssistant.newChat(); break;
        case "approve": {
          const proposal = currentAssistant.proposals.find((item) => item.id === action.id);
          if (!proposal) throw new Error("The suggestion is no longer available");
          await currentAssistant.approve(proposal);
          break;
        }
        case "dismissProposal": currentAssistant.dismissProposal(action.id); break;
        case "stopBenchmark":
          if (currentBenchmark.running && !currentBenchmark.stopRequested) {
            currentBenchmark.setStopRequested(true);
            try { await api.benchStop(); } catch (error) { currentBenchmark.setStopRequested(false); throw error; }
          }
          break;
      }
      const ack: CellWindowAck = { kind: "ack", protocol: CELL_WINDOW_PROTOCOL, sender: "main", session: message.session, requestId: message.requestId, ok: true };
      activeChannel.postMessage(ack);
    }
  }, []);

  useEffect(() => {
    if (pendingSend.current !== null && assistant.draft === pendingSend.current) {
      pendingSend.current = null;
      void assistant.send();
    }
  }, [assistant.draft, assistant]);

  useEffect(() => {
    sequence.current += 1;
    postSnapshot({ ...snapshot, sequence: sequence.current });
  }, [postSnapshot, snapshot]);

  return <>{children}</>;
}

interface BridgeContextValue {
  snapshot: CellWindowSnapshot | null;
  send: (action: CellWindowAction) => Promise<void>;
}

const BridgeContext = createContext<BridgeContextValue | null>(null);

function useBridgeContext(): BridgeContextValue {
  const value = useContext(BridgeContext);
  if (!value) throw new Error("CellWindowProxyProvider is missing");
  return value;
}

/** Child-side transport. It retries hello messages so startup order is safe. */
export function CellWindowProxyProvider({ children }: { children: ReactNode }) {
  const [snapshot, setSnapshot] = useState<CellWindowSnapshot | null>(null);
  const channelRef = useRef<BroadcastChannel | null>(null);
  const childSession = useRef(newId());
  const mainSession = useRef<string | null>(null);
  const lastSequence = useRef(-1);
  const receivedSnapshot = useRef(false);
  const pending = useRef(new Map<string, { resolve: () => void; reject: (error: Error) => void }>());

  useEffect(() => {
    const channel = makeChannel();
    channelRef.current = channel;
    if (!channel) return;
    const hello: CellWindowHello = { kind: "hello", protocol: CELL_WINDOW_PROTOCOL, sender: "child", session: childSession.current };
    const sendHello = () => channel.postMessage(hello);
    const onMessage = (event: MessageEvent<unknown>) => {
      if (!isMessage(event.data) || event.data.sender !== "main") return;
      const message = event.data;
      if (message.kind === "snapshot") {
        if (mainSession.current !== message.session) { mainSession.current = message.session; lastSequence.current = -1; }
        if (message.sequence <= lastSequence.current) return;
        lastSequence.current = message.sequence;
        receivedSnapshot.current = true;
        setSnapshot(message);
      } else if (message.kind === "ack") {
        const waiter = pending.current.get(message.requestId);
        if (!waiter) return;
        pending.current.delete(message.requestId);
        if (message.ok) waiter.resolve(); else waiter.reject(new Error(message.error ?? "Cell action failed"));
      }
    };
    channel.addEventListener("message", onMessage);
    sendHello();
    const retry = window.setInterval(() => { if (!receivedSnapshot.current) sendHello(); }, 500);
    return () => {
      window.clearInterval(retry);
      channel.removeEventListener("message", onMessage);
      channel.close();
      channelRef.current = null;
      for (const waiter of pending.current.values()) waiter.reject(new Error("Cell window closed"));
      pending.current.clear();
    };
  }, []);

  const send = useCallback((action: CellWindowAction) => new Promise<void>((resolve, reject) => {
    const channel = channelRef.current;
    if (!channel) { reject(new Error("Cell bridge is unavailable")); return; }
    const requestId = newId();
    pending.current.set(requestId, { resolve, reject });
    const message: CellWindowCommand = { kind: "command", protocol: CELL_WINDOW_PROTOCOL, sender: "child", session: childSession.current, requestId, action };
    channel.postMessage(message);
  }), []);

  return <BridgeContext.Provider value={{ snapshot, send }}>{children}</BridgeContext.Provider>;
}

export interface CellWindowAssistantProxy {
  state: AssistantState;
  draft: string;
  setDraft: (value: string) => void;
  settings: AssistantSettings;
  saveSettings: (value: AssistantSettings) => Promise<boolean>;
  history: string[];
  loadChat: (id: string) => Promise<void>;
  deleteHistory: () => Promise<void>;
  newChat: () => void;
  storageError: string | null;
  storageReady: boolean;
  settingsLoaded: boolean;
  listening: boolean;
  send: () => Promise<void>;
  cancel: () => Promise<void>;
  canceling: boolean;
  unloaded: boolean;
  unloading: boolean;
  unload: () => Promise<void>;
  runtimeInfo: string;
  proposals: Proposal[];
  approve: (proposal: Proposal) => Promise<void>;
  actionNotice: string | null;
  dismissProposal: (id: string) => void;
}

/**
 * Proxy shape for CellAssistant. Existing CellAssistant currently imports
 * useAssistant directly; the integration step is to let it select this hook
 * when it is rendered in the child window.
 */
export function useCellWindowAssistant(): CellWindowAssistantProxy {
  const { snapshot, send } = useBridgeContext();
  const assistant = snapshot?.assistant;
  const state = assistant?.state ?? initialAssistant("cell-window-pending");
  const draft = assistant?.draft ?? "";
  return {
    state,
    draft,
    setDraft: (value) => { void send({ type: "setDraft", value }); },
    settings: assistant?.settings ?? defaultAssistantSettings,
    saveSettings: async (value) => { try { await send({ type: "saveSettings", settings: value }); return true; } catch { return false; } },
    history: assistant?.history ?? [],
    loadChat: (id) => send({ type: "loadChat", id }),
    deleteHistory: () => send({ type: "deleteHistory" }),
    newChat: () => { void send({ type: "newChat" }); },
    storageError: assistant?.storageError ?? (snapshot ? null : "Waiting for the main Cell window."),
    storageReady: assistant?.storageReady ?? false,
    settingsLoaded: assistant?.settingsLoaded ?? false,
    listening: assistant?.listening ?? false,
    send: () => send({ type: "send", draft }),
    cancel: () => send({ type: "cancel" }),
    canceling: assistant?.canceling ?? false,
    unloaded: assistant?.unloaded ?? false,
    unloading: assistant?.unloading ?? false,
    unload: () => send({ type: "unload" }),
    runtimeInfo: assistant?.runtimeInfo ?? "",
    proposals: assistant?.proposals ?? [],
    approve: (proposal) => send({ type: "approve", id: proposal.id }),
    actionNotice: assistant?.actionNotice ?? null,
    dismissProposal: (id) => { void send({ type: "dismissProposal", id }); },
  };
}

export interface CellWindowBenchmarkProxy {
  benchDrive: string | null;
  profile: Profile;
  stopRequested: boolean;
  live: Live | null;
  running: boolean;
  requestStop: () => Promise<void>;
}

/** Proxy shape for benchmark state consumed by CellAssistant and app controls. */
export function useCellWindowBenchmark(): CellWindowBenchmarkProxy {
  const { snapshot, send } = useBridgeContext();
  const benchmark = snapshot?.benchmark;
  const profile = benchmark?.profile;
  const emptyProfile: Profile = profile ?? { name: "Waiting for main Cell", size_mb: 1, secs: 1, repeat: 1, gap_ms: 0, unbuffered: false, write_through: false, pattern: "random", rows: [] };
  return {
    benchDrive: benchmark?.benchDrive ?? null,
    profile: emptyProfile,
    stopRequested: benchmark?.stopRequested ?? false,
    live: benchmark?.live ?? null,
    running: benchmark?.running ?? false,
    requestStop: () => send({ type: "stopBenchmark" }),
  };
}
