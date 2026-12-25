import { createContext, useContext, useEffect, useReducer, useRef, useState, type ReactNode } from "react";
import { initialAssistant, reduceAssistant } from "./assistantState";
import { assistantApi, defaultAssistantSettings, type AssistantSettings } from "./assistantApi";
import { listen } from "@tauri-apps/api/event";
import { useBenchmark } from "./BenchmarkContext";
import { packContext } from "./assistantReference";
import { dispatchApprovedAction, parseAssistantAction } from "./assistantActions";
import { approveProposal, createProposal, type Proposal, type ProposalState } from "./assistantProposals";
import { api } from "./api";
import { verdict, flagLines, tailValid } from "./benchValidity";

type StreamEvent = { conversation_id: string; request_id: string; sequence: number; kind: "loading" | "text" | "completion" | "cancellation" | "error" | "storage_error" | "runtime_info" | "proposal" | "proposal_error"; text: string };

function useAssistantOwner() {
  const [state, dispatch] = useReducer(reduceAssistant, undefined, () => initialAssistant(crypto.randomUUID()));
  const [draft, setDraft] = useState("");
  const [settings, setSettings] = useState<AssistantSettings>(defaultAssistantSettings);
  const [history, setHistory] = useState<string[]>([]);
  const [storageError, setStorageError] = useState<string | null>(null);
  const [storageReady, setStorageReady] = useState(false);
  const [settingsLoaded, setSettingsLoaded] = useState(false);
  const [listening, setListening] = useState(false);
  const [canceling, setCanceling] = useState(false);
  const [unloaded, setUnloaded] = useState(false);
  const [runtimeInfo, setRuntimeInfo] = useState("");
  const [unloading, setUnloading] = useState(false);
  const unloadingRef = useRef(false);
  const [proposals, setProposals] = useState<Proposal[]>([]);
  const [actionNotice, setActionNotice] = useState<string | null>(null);
  const [panelOpen, setPanelOpen] = useState(false);
  const togglePanel = () => setPanelOpen((v) => !v);
  const bench = useBenchmark();
  const benchRef = useRef(bench);
  benchRef.current = bench;
  const proposalState = (): ProposalState => {
    const b = benchRef.current;
    return { profileRevision: b.profileRevision, targetRevision: b.targetRevision, target: b.benchDrive && b.benchDrive !== "ALL" ? b.benchDrive : null, raw: !!b.rawTarget, jobId: b.jobId, resultIds: b.history.map((run) => run.id) };
  };
  const activeRequest = useRef<{ conversationId: string; requestId: string; sequence: number } | null>(null);
  const epoch = useRef(0);
  const newChat = () => { if (activeRequest.current) void assistantApi.cancel(); for (const proposal of proposals) void assistantApi.discardProposal(proposal.id).catch(() => {}); activeRequest.current = null; epoch.current++; dispatch({ type: "reset", conversationId: crypto.randomUUID() }); setDraft(""); setProposals([]); setActionNotice(null); setCanceling(false); };
  const loadChat = async (id: string) => {
    const ticket = ++epoch.current;
    try {
      const records = await assistantApi.load(id);
      if (ticket !== epoch.current) return;
      const messages: typeof state.messages = [];
      for (const { role, text, incomplete } of records) {
        const last = messages[messages.length - 1];
        if (role === "assistant" && last?.role === "assistant") { last.text += text; last.incomplete = incomplete; }
        else messages.push({ role, text, incomplete });
      }
      for (const proposal of proposals) void assistantApi.discardProposal(proposal.id).catch(() => {});
      setProposals([]); setActionNotice(null);
      dispatch({ type: "load", conversationId: id, messages });
      setStorageError(null);
    } catch (error) { if (ticket === epoch.current) setStorageError(String(error)); }
  };
  useEffect(() => {
    let alive = true;
    if (!("__TAURI_INTERNALS__" in window)) { setStorageError("Local assistant storage is available in the desktop app."); return; }
    const ticket = epoch.current;
    Promise.allSettled([assistantApi.settings(), assistantApi.list()]).then(async ([saved, ids]) => {
      if (!alive) return;
      if (saved.status === "fulfilled") { setSettings(saved.value); setSettingsLoaded(true); }
      else setStorageError(`Settings could not be loaded; changes will stay in memory: ${String(saved.reason)}`);
      if (ids.status === "fulfilled") {
        setHistory(ids.value);
        if (ids.value[0] && ticket === epoch.current) await loadChat(ids.value[0]);
      } else setStorageError(`History could not be loaded; this conversation will stay in memory: ${String(ids.reason)}`);
      setStorageReady(true);
    });
    return () => { alive = false; };
  }, []);
  useEffect(() => {
    if (!("__TAURI_INTERNALS__" in window)) return;
    let live = true;
    const subscription = listen<StreamEvent>("cell-stream", ({ payload }) => {
      const current = activeRequest.current;
      if (payload.conversation_id !== current?.conversationId || payload.request_id !== current.requestId) return;
      if (payload.sequence <= current.sequence) return;
      current.sequence = payload.sequence;
      if (payload.kind === "storage_error") { setStorageError(payload.text); return; }
      if (payload.kind === "runtime_info") { setRuntimeInfo(payload.text); return; }
      if (payload.kind === "proposal_error") { setActionNotice(`Cell's suggestion could not be reviewed: ${payload.text}`); return; }
      if (payload.kind === "proposal") {
        let issued: { id?: unknown; action?: unknown } = {};
        try { issued = JSON.parse(payload.text); } catch { /* invalid event */ }
        const action = parseAssistantAction(JSON.stringify(issued.action) ?? "");
        const proposal = action && typeof issued.id === "string" && /^[a-f0-9]{32}$/.test(issued.id) ? createProposal(action, issued.id, proposalState()) : null;
        if (proposal) setProposals((items) => [...items, proposal]);
        else { if (typeof issued.id === "string") void assistantApi.discardProposal(issued.id).catch(() => {}); setActionNotice("Cell suggested an invalid or stale action; nothing was changed."); }
        return;
      }
      dispatch({ type: "event", conversationId: payload.conversation_id, requestId: payload.request_id, sequence: payload.sequence, kind: payload.kind, text: payload.text });
      if (["completion", "cancellation", "error"].includes(payload.kind)) {
        activeRequest.current = null;
        setCanceling(false);
        void assistantApi.list().then(setHistory).catch((error) => setStorageError(String(error)));
      }
    });
    subscription.then(() => { if (live) setListening(true); }).catch((error) => { if (live) setStorageError(String(error)); });
    return () => { live = false; void subscription.then((unlisten) => unlisten()); };
  }, []);
  const saveSettings = async (value: AssistantSettings) => {
    setSettings(value); setUnloaded(true); setRuntimeInfo("");
    try { await assistantApi.saveSettings(value); setStorageError(null); return true; }
    catch (error) { setStorageError(String(error)); return false; }
  };
  const deleteHistory = async () => {
    epoch.current++;
    try { await assistantApi.deleteHistory(); setHistory([]); newChat(); setStorageError(null); }
    catch (error) { setStorageError(String(error)); }
  };
  const send = async () => {
    const question = draft.trim();
    if (!question || activeRequest.current || unloadingRef.current || bench.running || !listening) return;
    const run = typeof bench.viewId === "number" ? bench.history.find((item) => item.id === bench.viewId) : null;
    const result = bench.viewId === "live" ? bench.live?.results[bench.selTest] : run?.results[bench.selTest];
    const reviewState = proposalState();
    let formattedDrives: { drive: string; label: string; fs?: string; total: number; free: number }[] = [];
    let physicalDisks: { disk_number: number; model: string; serial: string; bus: string; size: number; letters: string[] }[] = [];
    try {
      const [vols, disks] = await Promise.all([api.drives(), api.physicalDisks()]);
      formattedDrives = vols.map((v) => ({ drive: v.d, label: v.label, fs: v.fs, total: v.total, free: v.free }));
      physicalDisks = disks.map((d) => ({ disk_number: d.n, model: d.model, serial: d.serial, bus: d.bus, size: d.size, letters: d.letters }));
    } catch { /* best-effort drive context */ }
    const snapshot = {
      tab: bench.activeTab,
      target: bench.rawTarget ? null : reviewState.target,
      selectedRawTarget: bench.rawTarget ? { disk_number: bench.rawTarget.disk_number, model: bench.rawTarget.model, serial: bench.rawTarget.serial } : null,
      formattedDrives,
      physicalDisks,
      drivePrepAvailable: true,
      profile: bench.profile,
      profileRevision: bench.profileRevision,
      jobId: bench.jobId,
      resultIds: bench.history.map((item) => item.id),
      activePhase: bench.running ? bench.live?.name || "preparing" : null,
      selectedResult: result ? { name: result.name, bytes_per_second: result.mbps, iops: result.iops, operations: result.ops_r + result.ops_w, p99_us: result.p99_us, p99_sample_sufficient: tailValid(result.ops_r + result.ops_w, 0.99), read_pct: result.read_pct, block_bytes: result.bs, queue_per_worker: result.qd, workers: result.threads, flags: result.flags ?? [], validity: verdict(result.flags, result.steady), validity_explanations: flagLines(result.flags), status: run?.status ?? "partial" } : null,
    };
    const context = packContext(question, snapshot, state.messages.filter((m) => m.text).map(({ role, text }) => ({ role, text })), Math.max(512, settings.context - 1536));
    const conversationId = state.conversationId, requestId = crypto.randomUUID();
    // A slow initial history load must not replace a conversation that has
    // already begun generating a new reply.
    epoch.current++;
    activeRequest.current = { conversationId, requestId, sequence: 0 };
    setUnloaded(false);
    dispatch({ type: "begin", conversationId, requestId, question }); setDraft("");
    try { await assistantApi.send(conversationId, requestId, question, context, reviewState, settings); }
    catch (error) { if (activeRequest.current?.requestId === requestId) activeRequest.current = null; dispatch({ type: "event", conversationId, requestId, sequence: Number.MAX_SAFE_INTEGER, kind: "error", text: String(error) }); }
  };
  const cancel = async () => { setCanceling(true); try { await assistantApi.cancel(); } catch (error) { setStorageError(String(error)); setCanceling(false); } };
  const unload = async () => {
    if (unloadingRef.current) return;
    unloadingRef.current = true; setUnloading(true);
    try { await assistantApi.unload(); setUnloaded(true); setRuntimeInfo(""); setActionNotice("Local model unloaded."); }
    catch (error) { setActionNotice(`Could not unload the local model: ${String(error)}`); }
    finally { unloadingRef.current = false; setUnloading(false); }
  };
  const approve = async (proposal: Proposal) => {
    const local = approveProposal(proposal, proposalState());
    setProposals((items) => items.filter((item) => item.id !== proposal.id));
    if (!local) { void assistantApi.discardProposal(proposal.id).catch(() => {}); setActionNotice("The target, profile, or job changed. Ask Cell to review it again."); return; }
    let confirmed: { action?: unknown; target_identity?: unknown };
    const ticket = epoch.current;
    try {
      confirmed = await assistantApi.approveProposal(proposal.id, proposalState()) as { action?: unknown; target_identity?: unknown };
      const applied = await dispatchApprovedAction(local, confirmed.action,
        () => ticket === epoch.current && !!approveProposal({ ...proposal, consumed: false }, proposalState()),
        async (action) => {
          const b = benchRef.current;
          switch (action.kind) {
            case "propose_profile": b.setProfile(action.profile); setActionNotice("Profile applied to the benchmark editor."); break;
            case "request_start":
              if (typeof confirmed.target_identity !== "string" || !confirmed.target_identity) { setActionNotice("MapIO could not bind the review to the selected target identity."); break; }
              b.setStartReview({ profileRevision: b.profileRevision, targetRevision: b.targetRevision, target: b.benchDrive, rawSignature: null, targetIdentity: confirmed.target_identity });
              try { localStorage.setItem("mapio.benchmode", "run"); } catch { /* unavailable */ }
              window.dispatchEvent(new Event("mapio-bench-run"));
              window.dispatchEvent(new Event("mapio-open-benchmark"));
              setActionNotice("Review the benchmark confirmation to start."); break;
            case "request_stop":
              b.setStopRequested(true);
              try { await api.benchStop(); setActionNotice("Stop requested."); }
              catch (error) { b.setStopRequested(false); setActionNotice(`Could not request stop: ${String(error)}`); }
              break;
            case "select_result": b.setViewId(action.result_id); b.setSelTest(0); setActionNotice("Selected the saved run."); break;
            case "navigate_tab": {
              // App owns layout state. Cell can request only one of the app's
              // closed tab IDs; App performs the final platform-availability check.
              const available = window.dispatchEvent(new CustomEvent("mapio-navigate-tab", { cancelable: true, detail: { tab: action.tab } }));
              setActionNotice(available ? `Opened ${action.tab}.` : `The ${action.tab} view is unavailable in the current capture mode.`);
              break;
            }
          }
        });
      if (!applied) throw new Error("The reviewed action or benchmark state changed");
    } catch (error) { setActionNotice(`Could not apply the suggestion: ${String(error)}`); return; }
  };
  return { state, draft, setDraft, settings, saveSettings, history, loadChat, deleteHistory, newChat, storageError, storageReady, settingsLoaded, listening, send, cancel, canceling, unloaded, unloading, unload, runtimeInfo, proposals, approve, actionNotice, panelOpen, setPanelOpen, togglePanel, dismissProposal: (id: string) => { setProposals((items) => items.filter((item) => item.id !== id)); void assistantApi.discardProposal(id).catch(() => {}); } };
}
const Context = createContext<ReturnType<typeof useAssistantOwner> | null>(null);
export function AssistantProvider({ children }: { children: ReactNode }) {
  const value = useAssistantOwner();
  return <Context.Provider value={value}>{children}</Context.Provider>;
}
export function useAssistant() {
  const value = useContext(Context);
  if (!value) throw new Error("AssistantProvider is missing");
  return value;
}
