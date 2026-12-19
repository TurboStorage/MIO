import { useEffect, useRef, useState } from "react";
import { useAssistant } from "../AssistantContext";
import { useBenchmark } from "../BenchmarkContext";
import CellMascot from "./CellMascot";
import "./CellAssistant.css";
import { estimateSecs, rowName, type Profile } from "../benchProfile";
import { api } from "../api";
import { assistantApi, discoveryCanApplyDraft, isAssistantSettingsConfigured, providerModelAvailable, resolveDetectedAssistantSetup, saveCanClearDraftDirty, type AssistantProviderId, type AssistantProviderStatus } from "../assistantApi";
import { listen } from "@tauri-apps/api/event";
import type { Live } from "../benchState";
import { canSubmitQuestion, recommendedModel, runtimeRecoveryHint } from "../assistantState";
import { useCellWindowAssistant, useCellWindowBenchmark } from "../CellWindowBridge";

const phaseGuidance: Record<NonNullable<Live["phase"]>, string> = {
  quiet: "Checking host activity before the test.",
  prepare: "Preparing the test file; this can write data.",
  precondition: "Running the configured preconditioning workload.",
  warmup: "Running a warmup pass; its result is discarded.",
  measurement: "Measuring the configured workload.",
  retest: "Repeating a measurement after the self-check.",
  idle: "Waiting between workloads as configured.",
  cleanup: "Cleaning up; the test is not finished yet.",
};

function ProfilePreview({ title, profile }: { title: string; profile: Profile }) {
  return <details open className="cell-profile-preview">
    <summary>{title}: {profile.name}</summary>
    <p>{profile.size_mb} MiB test file · {profile.rows.length} rows · {profile.pts ? "at least" : "approximately"} {Math.ceil(estimateSecs(profile))} s ({profile.pts ? "lower bound, no rate measured" : "estimate"})</p>
    <p>Default {profile.secs} s · up to {profile.repeat} pass{profile.repeat === 1 ? "" : "es"} (some rows run once) · warmup {profile.warmup ? "on where supported" : "off"} · pattern {profile.pattern} · {profile.unbuffered ? "unbuffered" : "buffered"} · write-through {profile.write_through ? "on" : "off"}</p>
    {profile.sprandom && <p>Random preconditioning is enabled and can write additional data.</p>}
    <ol>{profile.rows.map((row) => <li key={row.id}>
      {row.name.trim() ? `${row.name.trim()} · ${rowName({ ...row, name: "" })}` : rowName(row)} · {row.secs ?? profile.secs} s minimum
      {row.stop === "ops" && ` · at least ${row.stopVal} requests`}
      {row.stop === "bytes" && ` · at least ${row.stopVal} MiB`}
      {row.stop === "steady" && ` · steady-state rounds of ${row.stopVal ?? 10} s`}
      {row.stop !== "time" && ` · cap ${row.cap ?? (row.stop === "ops" ? 300 : 1800)} s`}
      {!!row.ramp && ` · ${row.ramp} s ramp`}{!!row.delay_s && ` · ${row.delay_s} s idle`}{row.pre && " · conditioning row"}{row.flush && " · flush writes"}
    </li>)}</ol>
  </details>;
}

type CellProps = { detached?: boolean; onPopOut?: () => void; onDock?: () => void };
export default function CellAssistant(props: CellProps) {
  return props.detached ? <DetachedCell {...props} /> : <MainCell {...props} />;
}
function MainCell(props: CellProps) {
  const assistant = useAssistant();
  const benchmark = useBenchmark();
  const requestStop = async () => { benchmark.setStopRequested(true); try { await api.benchStop(); } catch (error) { benchmark.setStopRequested(false); throw error; } };
  return <CellView {...props} assistant={assistant} benchmark={benchmark} requestStop={requestStop} open={assistant.panelOpen} setOpen={assistant.setPanelOpen} />;
}
function DetachedCell(props: CellProps) {
  const assistant = useCellWindowAssistant();
  const benchmark = useCellWindowBenchmark();
  return <CellView {...props} assistant={assistant} benchmark={benchmark} requestStop={benchmark.requestStop} open={true} setOpen={() => {}} />;
}
function CellView({ detached = false, onPopOut, onDock, assistant, benchmark, requestStop, open, setOpen }: CellProps & { assistant: ReturnType<typeof useCellWindowAssistant>; benchmark: Pick<ReturnType<typeof useCellWindowBenchmark>, "running" | "profile" | "benchDrive" | "live" | "stopRequested">; requestStop: () => Promise<void>; open: boolean; setOpen: (v: boolean) => void }) {
  const { state, draft, setDraft, settings: savedSettings, saveSettings, history, loadChat, deleteHistory, newChat, storageError, storageReady, settingsLoaded, listening, send, cancel, canceling, unloaded, unloading, unload, runtimeInfo, proposals, approve, actionNotice, dismissProposal } = assistant;
  const { running, profile, benchDrive, live, stopRequested } = benchmark;
  const [stopError, setStopError] = useState<string | null>(null);
  const [fixtureMode, setFixtureMode] = useState(false);
  const [settings, setSettings] = useState(false);
  const [settingsDraft, setSettingsDraft] = useState(savedSettings);
  const [modelDirectory, setModelDirectory] = useState("");
  const [models, setModels] = useState<{ path: string; bytes: number }[]>([]);
  const [runtimes, setRuntimes] = useState<{ path: string }[]>([]);
  const [providers, setProviders] = useState<AssistantProviderStatus[]>([]);
  const [providerDiscoveryComplete, setProviderDiscoveryComplete] = useState(false);
  const [discoveryNotice, setDiscoveryNotice] = useState("");
  const [destination, setDestination] = useState("");
  const [downloading, setDownloading] = useState(false);
  const [downloadNotice, setDownloadNotice] = useState("");
  const [externalQuiescenceRequired, setExternalQuiescenceRequired] = useState(false);
  const [externalSafetyLoaded, setExternalSafetyLoaded] = useState(false);
  const [externalSafetyError, setExternalSafetyError] = useState<string | null>(null);
  const [acknowledgingExternalSafety, setAcknowledgingExternalSafety] = useState(false);
  const [externalSafetyNotice, setExternalSafetyNotice] = useState("");
  const [discoveryRefresh, setDiscoveryRefresh] = useState(0);
  const draftRevision = useRef(0);
  const draftDirty = useRef(false);
  const markDraftDirty = () => { draftDirty.current = true; draftRevision.current += 1; };
  const refreshExternalSafety = () => assistantApi.externalQuiescenceRequired().then((required) => {
    setExternalQuiescenceRequired(required); setExternalSafetyLoaded(true); setExternalSafetyError(null);
  }).catch((error) => {
    setExternalSafetyLoaded(true); setExternalSafetyError(String(error));
  });
  useEffect(() => {
    if (!storageReady || !settingsLoaded || !("__TAURI_INTERNALS__" in window)) return;
    let active = true;
    const scanRevision = draftRevision.current;
    const draftWasDirty = draftDirty.current;
    setDiscoveryNotice("Finding local models and available assistant providers…");
    void Promise.all([assistantApi.discoverLocalModels(), assistantApi.discoverProviders()]).then(([catalog, available]) => {
      if (!active) return;
      setModels(catalog.models); setRuntimes(catalog.runtimes); setProviders(available);
      setProviderDiscoveryComplete(true);
      const setup = resolveDetectedAssistantSetup(savedSettings, catalog, available);
      const canApply = discoveryCanApplyDraft(scanRevision, draftRevision.current, draftWasDirty);
      if (canApply) setSettingsDraft(setup.settings);
      const reachable = available.filter((provider) => provider.reachable);
      const modelsFound = catalog.models.length + available.reduce((total, provider) => total + provider.models.length, 0);
      const offline = available.filter((provider) => provider.installed && !provider.reachable);
      const suggestion = setup.settings.provider === "llama_cpp" ? setup.settings.model.split(/[\\/]/).pop() : setup.settings.provider_model;
      setDiscoveryNotice(setup.autoConfigured && !canApply
        ? `Detected ${suggestion} on ${setup.settings.provider}; kept your in-progress settings edits. Review the detected model in Settings.`
        : setup.autoConfigured
        ? `Detected ${suggestion} on ${setup.settings.provider}; Cell configured it automatically. The model remains unloaded until you send a prompt.`
        : modelsFound
        ? `Found ${modelsFound} local model option(s); ${reachable.length} server(s) are running. Your saved choice is kept.`
        : offline.length
          ? `${offline.map((provider) => provider.kind).join(", ")} ${offline.length === 1 ? "is" : "are"} installed, but no downloaded models were found and the local API is unavailable. Start the provider to check its model list.`
          : "No local model servers or downloaded GGUF models found. Start Ollama, LM Studio, another detected local server, or use Advanced to choose llama-server.");
      if (!detached && canApply && setup.autoConfigured) void saveSettings(setup.settings);
    }).catch((error) => { if (active) { setProviderDiscoveryComplete(true); setDiscoveryNotice(String(error)); } });
    void assistantApi.modelDestination().then((path) => { if (active) setDestination(path); }).catch((error) => { if (active) setDownloadNotice(String(error)); });
    const subscription = listen<number>("cell-model-download", ({ payload }) => { if (active) setDownloadNotice(`Downloaded ${(payload / 1e9).toFixed(2)} of 5.03 GB…`); });
    return () => { active = false; void subscription.then((unlisten) => unlisten()); };
  }, [storageReady, settingsLoaded, settings, discoveryRefresh]);
  useEffect(() => { if (!draftDirty.current) setSettingsDraft(savedSettings); }, [savedSettings]);
  useEffect(() => {
    if (!("__TAURI_INTERNALS__" in window)) { setExternalQuiescenceRequired(false); setExternalSafetyLoaded(true); return; }
    let active = true;
    setExternalSafetyLoaded(false);
    const timer = window.setTimeout(() => {
      void assistantApi.externalQuiescenceRequired().then((required) => {
        if (active) { setExternalQuiescenceRequired(required); setExternalSafetyLoaded(true); setExternalSafetyError(null); }
      }).catch((error) => {
        if (active) { setExternalSafetyLoaded(true); setExternalSafetyError(String(error)); }
      });
    }, 100);
    return () => { active = false; window.clearTimeout(timer); };
  }, [settings, state.active?.requestId, state.status]);
  useEffect(() => { let active = true; void api.status().then((status) => { if (active) setFixtureMode(status.error === "fixture_mode"); }).catch(() => {}); return () => { active = false; }; }, []);
  const input = useRef<HTMLTextAreaElement>(null);
  const log = useRef<HTMLDivElement>(null);
  useEffect(() => { if (open) input.current?.focus(); }, [open]);
  useEffect(() => { if (log.current) log.current.scrollTop = log.current.scrollHeight; }, [state.messages]);
  const close = () => { setOpen(false); };
  const mascot = running || unloaded ? "sleep" : state.status === "talking" ? "talking" : state.active ? "thinking" : "idle";
  const externalSafetyBlocked = !externalSafetyLoaded || externalQuiescenceRequired || !!externalSafetyError;
  const savedProviderStatus = savedSettings.provider === "llama_cpp" ? null : providers.find((provider) => provider.kind === savedSettings.provider);
  const savedProviderModelAvailable = savedSettings.provider === "llama_cpp" || !providerDiscoveryComplete || providerModelAvailable(savedSettings.provider, savedSettings.provider_model, savedProviderStatus);
  const savedConfigured = isAssistantSettingsConfigured(savedSettings) && savedProviderModelAvailable;
  const canSend = canSubmitQuestion({ listening, running, active: !!state.active, unloading, hasQuestion: !!draft.trim(), configured: savedConfigured, fixtureMode }) && !externalSafetyBlocked;
  const recoveryHint = !storageError && !running && !unloading && !canceling && !state.active && !fixtureMode && savedSettings.provider === "llama_cpp" && savedSettings.executable && savedSettings.model && !unloaded ? runtimeRecoveryHint(state.status) : null;
  const selectedProvider = providers.find((provider) => provider.kind === settingsDraft.provider);
  const providerLabels: Record<AssistantProviderId, string> = { llama_cpp: "llama.cpp (local GGUF)", ollama: "Ollama", lm_studio: "LM Studio", jan: "Jan", localai: "LocalAI", vllm: "vLLM", gpt4all: "GPT4All" };
  const externalModelOptions = selectedProvider?.models.filter((model) => model.chat_capable !== false) ?? [];
  const configuredStatus = savedConfigured;
  const unavailableProviderMessage = savedProviderStatus && !savedProviderStatus.reachable && !(savedSettings.provider === "ollama" && savedConfigured)
    ? savedProviderStatus.installed ? `${providerLabels[savedSettings.provider]} is installed, but Cell cannot reach its local API. Start its server or select another provider in Settings.` : `${providerLabels[savedSettings.provider]} is not detected. Start it locally or select another provider in Settings.`
    : providerDiscoveryComplete && savedSettings.provider !== "llama_cpp" && !savedProviderModelAvailable
      ? savedProviderStatus ? `The saved model ${savedSettings.provider_model} is not available from ${providerLabels[savedSettings.provider]}. Choose a detected model in Settings.` : `${providerLabels[savedSettings.provider]} is not detected. Start it locally or select another provider in Settings.`
    : null;
  const acknowledgeExternalSafety = async () => {
    setAcknowledgingExternalSafety(true); setExternalSafetyNotice("");
    try {
      await assistantApi.acknowledgeExternalQuiescence();
      await refreshExternalSafety();
      setExternalSafetyNotice("Safety status refreshed. MapIO did not stop generation in the provider app.");
    } catch (error) {
      setExternalSafetyError(String(error)); setExternalSafetyNotice(`Confirmation was not accepted: ${String(error)}`);
      await refreshExternalSafety();
    } finally { setAcknowledgingExternalSafety(false); }
  };
  if (!detached && !open) return null;
  return <aside className={`cell-assistant${detached ? " cell-detached" : ""}`} aria-label="Cell, MapIO guide">
      <section className="cell-panel" role="dialog" aria-labelledby="cell-title" onKeyDown={(e) => { if (e.key === "Escape" && !detached) { e.stopPropagation(); close(); } }}>
        <header className="cell-head">
          <div className="cell-avatar"><CellMascot state={mascot} /></div>
          <div><span className="cell-role">MapIO guide</span><h2 id="cell-title">Cell</h2></div>
          <div className="cell-head-actions"><button onClick={() => setSettings((v) => !v)}>Settings</button>{detached ? <button onClick={onDock}>Dock</button> : <><button onClick={onPopOut} disabled={!onPopOut}>Pop out</button><button onClick={close} aria-label="Close Cell">×</button></>}</div>
        </header>
        {externalQuiescenceRequired && <section className="cell-safety-warning" role="alert" aria-label="External generation safety lock">
          <strong>Benchmark safety lock is active</strong>
          <p>MapIO cannot verify that generation stopped in the other app, and it cannot stop that app for you. Benchmark starts and Cell requests are disabled until you stop generation there and confirm below.</p>
          <button type="button" disabled={acknowledgingExternalSafety || running || !!state.active} onClick={() => void acknowledgeExternalSafety()}>{acknowledgingExternalSafety ? "Checking safety status…" : "I stopped generation in the other app; allow tests"}</button>
          {externalSafetyNotice && <small role="status">{externalSafetyNotice}</small>}
        </section>}
        {!externalSafetyLoaded && <p className="cell-safety-warning" role="status">Checking whether an external model may still be generating…</p>}
        {externalSafetyError && <section className="cell-safety-warning" role="alert"><strong>Safety status unavailable</strong><p>Cell and benchmark starts stay disabled until MapIO can verify the safety lock state.</p><small>{externalSafetyError}</small></section>}
        {settings && <div className="cell-settings" onChangeCapture={(event) => { if (event.target instanceof HTMLInputElement || event.target instanceof HTMLSelectElement || event.target instanceof HTMLTextAreaElement) { draftDirty.current = true; draftRevision.current += 1; } }} onClickCapture={(event) => { if (event.target instanceof HTMLButtonElement && !event.target.hasAttribute("data-discovery-refresh")) { draftDirty.current = true; draftRevision.current += 1; } }}>
          <button type="button" data-discovery-refresh onClick={() => setDiscoveryRefresh((value) => value + 1)}>Refresh local model detection</button>
          <label>Local assistant<select value={settingsDraft.provider} onChange={(e) => { const provider = e.target.value as AssistantProviderId; const first = providers.find((item) => item.kind === provider)?.models.find((model) => model.chat_capable !== false)?.name ?? ""; setSettingsDraft((current) => ({ ...current, provider, provider_model: provider === current.provider ? current.provider_model : first })); }}><option value="llama_cpp">{providerLabels.llama_cpp}{models.length ? ` · ${models.length} model${models.length === 1 ? "" : "s"}` : ""}</option>{providers.map((provider) => <option key={provider.kind} value={provider.kind} disabled={!provider.models.some((model) => model.chat_capable !== false) && !(provider.kind === "ollama" && provider.installed)}>{providerLabels[provider.kind]} · {provider.reachable ? `${provider.models.length} model${provider.models.length === 1 ? "" : "s"}` : provider.models.length ? `${provider.models.length} downloaded · server stopped` : provider.installed ? "installed · API unavailable" : "not detected"}</option>)}</select></label>
          {discoveryNotice && <small role="status">{discoveryNotice}</small>}
          {settingsDraft.provider !== "llama_cpp" && selectedProvider && <small role="status">{selectedProvider.reachable ? `${providerLabels[selectedProvider.kind]} is running locally and has ${selectedProvider.models.length} model${selectedProvider.models.length === 1 ? "" : "s"} available.` : selectedProvider.kind === "ollama" && selectedProvider.installed ? "Ollama is stopped. Cell will start its local server when you send a prompt." : selectedProvider.models.length ? `${providerLabels[selectedProvider.kind]} has ${selectedProvider.models.length} downloaded model${selectedProvider.models.length === 1 ? "" : "s"}; start its server before sending a prompt.` : selectedProvider.installed ? `${providerLabels[selectedProvider.kind]} is installed, but Cell cannot reach its local API. Start its server to list downloaded models.` : `${providerLabels[selectedProvider.kind]} was not found at its usual local address. Start it or choose another detected provider.`}</small>}
          {settingsDraft.provider === "llama_cpp" ? <>
            {runtimes.length > 0 && <label>Local runtime<select value={settingsDraft.executable} onChange={(e) => setSettingsDraft({ ...settingsDraft, executable: e.target.value })}><option value="">Choose a runtime…</option>{settingsDraft.executable && !runtimes.some((runtime) => runtime.path === settingsDraft.executable) && <option value={settingsDraft.executable}>{settingsDraft.executable}</option>}{runtimes.map((runtime) => <option key={runtime.path} value={runtime.path}>{runtime.path}</option>)}</select></label>}
            {models.length > 0 && <label>Local model<select value={settingsDraft.model} onChange={(e) => setSettingsDraft({ ...settingsDraft, model: e.target.value })}><option value="">Choose a model…</option>{settingsDraft.model && !models.some((model) => model.path === settingsDraft.model) && <option value={settingsDraft.model}>{settingsDraft.model}</option>}{models.map((model) => <option key={model.path} value={model.path}>{model.path.split(/[\\/]/).pop()} · {(model.bytes / 1e9).toFixed(2)} GB</option>)}</select></label>}
          </> : <label>Model on {providerLabels[settingsDraft.provider]}<select value={settingsDraft.provider_model} onChange={(e) => setSettingsDraft({ ...settingsDraft, provider_model: e.target.value })}><option value="">Choose a downloaded model…</option>{settingsDraft.provider_model && !externalModelOptions.some((model) => model.name === settingsDraft.provider_model) && <option value={settingsDraft.provider_model}>{settingsDraft.provider_model} · saved choice</option>}{externalModelOptions.map((model) => <option key={model.name} value={model.name}>{model.name}{model.bytes ? ` · ${(model.bytes / 1e9).toFixed(2)} GB` : ""}</option>)}</select></label>}
          {settingsDraft.provider === "llama_cpp" && <details><summary>Advanced: choose paths</summary>
          <label>llama-server executable<input value={settingsDraft.executable} onChange={(e) => setSettingsDraft({ ...settingsDraft, executable: e.target.value })} placeholder="Full path to llama-server" /></label>
          <label>Local GGUF model<input value={settingsDraft.model} onChange={(e) => setSettingsDraft({ ...settingsDraft, model: e.target.value })} placeholder="Full path to model.gguf" /></label>
          <label>Find local models<input value={modelDirectory} onChange={(e) => setModelDirectory(e.target.value)} placeholder="Absolute model folder" /></label>
          <button type="button" disabled={!modelDirectory.trim()} onClick={() => { setDiscoveryNotice("Searching the selected folder…"); void assistantApi.discoverModels(modelDirectory).then((found) => { setModels(found); markDraftDirty(); setSettingsDraft((current) => ({ ...current, model: recommendedModel(found, current.model) })); setDiscoveryNotice(found.length ? `${found.length} local model(s) found. The recommended 8B model is selected when available; save settings to use it.` : "No GGUF models found in that folder."); }).catch((error) => { setModels([]); setDiscoveryNotice(String(error)); }); }}>Find models</button>
          </details>}
          {settingsDraft.provider === "llama_cpp" && <div className="cell-model-download"><p>Optional: Qwen3-8B Q4_K_M, 5.03 GB, Apache 2.0. Source: huggingface.co/Qwen/Qwen3-8B-GGUF. MapIO verifies its pinned SHA-256 before use.</p><p>Destination: {destination || "Available in the desktop app"}</p><button type="button" disabled={!destination || downloading} onClick={() => { setDownloading(true); setDownloadNotice("Starting download…"); void assistantApi.downloadModel().then((path) => { markDraftDirty(); setSettingsDraft((current) => ({ ...current, model: path })); setDownloadNotice("Download verified. Save settings to use it."); }).catch((error) => setDownloadNotice(String(error))).finally(() => setDownloading(false)); }}>{downloading ? "Downloading…" : "Download this model"}</button>{downloadNotice && <small role="status">{downloadNotice}</small>}</div>}
          {settingsDraft.provider === "llama_cpp" && <>
            <label>Context tokens<input type="number" min={512} value={settingsDraft.context} onChange={(e) => setSettingsDraft({ ...settingsDraft, context: Number(e.target.value) })} /></label>
            <div className="cell-model-presets"><button type="button" onClick={() => setSettingsDraft((current) => ({ ...current, context: 4096, kv_cache: "q8_0" }))}>8B starting settings</button><button type="button" onClick={() => setSettingsDraft((current) => ({ ...current, context: 8192, kv_cache: "q8_0" }))}>27B quality settings</button><small>Choose a matching local model above. Qwen3-8B Q4_K_M is recommended to start; the 27B quality option is for systems with around 24–32 GB of GPU memory.</small></div>
          </>}
          {settingsDraft.provider === "llama_cpp" && <>
            <label>Acceleration<select value={settingsDraft.acceleration} onChange={(e) => setSettingsDraft({ ...settingsDraft, acceleration: e.target.value as typeof settingsDraft.acceleration })}><option value="auto">Auto</option><option value="cpu">CPU only</option><option value="layers">GPU layers</option></select></label>
            {settingsDraft.acceleration === "layers" && <label>GPU layers<input type="number" min={0} value={settingsDraft.gpu_layers} onChange={(e) => setSettingsDraft({ ...settingsDraft, gpu_layers: Number(e.target.value) })} /></label>}
            <label>KV cache<select value={settingsDraft.kv_cache} onChange={(e) => setSettingsDraft({ ...settingsDraft, kv_cache: e.target.value as typeof settingsDraft.kv_cache })}><option value="q8_0">Q8</option><option value="f16">F16</option></select></label>
            {runtimeInfo && <small>Runtime report: {runtimeInfo}</small>}
            <button type="button" disabled={unloading} onClick={() => void unload()}>{unloading ? "Unloading…" : "Unload model"}</button>
          </>}
          <button onClick={() => { const saveRevision = draftRevision.current; void saveSettings(settingsDraft).then((saved) => { if (saved && saveCanClearDraftDirty(saveRevision, draftRevision.current)) draftDirty.current = false; }); }}>Save settings</button>
        </div>}
        {running && <div className="cell-run-control">
          <span role="status">{live?.phase ? phaseGuidance[live.phase] : "Starting benchmark."}</span>
          {live?.idle && <span>Idle · {live.idle.remaining_s}s remaining</span>}
          {live?.prepare != null && (live.phase === "prepare" || live.phase === "precondition") && <span>{Math.round(live.prepare)}%</span>}
          {live?.name && (live.phase === "warmup" || live.phase === "measurement" || live.phase === "retest" || live.phase === "precondition") && <span>{live.name}</span>}
          <button disabled={stopRequested} onClick={() => { setStopError(null); void requestStop().catch((error) => setStopError(String(error))); }}>{stopRequested ? "Stop requested" : "Stop test"}</button>
          {stopError && <span role="alert">Could not request stop: {stopError}</span>}
        </div>}
        <div className="cell-log" ref={log} role="log" aria-label="Conversation" tabIndex={0}>
          <p className="cell-message">{savedConfigured ? "Hi, I’m Cell. Ask me about MapIO, your drives, or benchmarks." : "Hi, I’m Cell. I can help explain MapIO and its benchmarks once a local model is configured."}</p>
          {state.messages.map((m, i) => <p className={`cell-message cell-msg-${m.role}`} key={i}>{m.text}{m.incomplete && <small> (incomplete)</small>}</p>)}
          {state.active && <p className="cell-message cell-msg-assistant cell-pending" role="status">{state.status}</p>}
          {proposals.map((proposal) => <section className="cell-proposal" key={proposal.id} aria-label="Review suggested action">
            {proposal.action.kind === "propose_profile" ? <>
              <strong>Review suggested profile</strong>
              <p>Changes to the profile or target require a new review.</p>
              <ProfilePreview title="Current" profile={profile} />
              <ProfilePreview title="Proposed" profile={proposal.action.profile} />
              <p>Preparing the file writes data. {proposal.action.profile.rows.some((row) => row.read < 100) ? "The proposed workload includes writes." : "The proposed rows are reads."}</p>
            </> : proposal.action.kind === "request_start" ? <><strong>Review a test start</strong><p>Target: {benchDrive} · profile: {profile.name}. The next screen asks for a fresh confirmation.</p></> : proposal.action.kind === "request_stop" ? <><strong>Stop the current test?</strong><p>MapIO will keep partial results and report when cleanup finishes.</p></> : proposal.action.kind === "navigate_tab" ? <><strong>Open {proposal.action.tab}?</strong><p>MapIO will switch to this view.</p></> : <><strong>Select saved run {proposal.action.result_id}?</strong><p>This changes the selected result in the benchmark view.</p></>}
            <div className="cell-proposal-actions"><button onClick={() => dismissProposal(proposal.id)}>Dismiss</button><button onClick={() => void approve(proposal)}>{proposal.action.kind === "request_start" ? "Review start" : proposal.action.kind === "request_stop" ? "Request stop" : proposal.action.kind === "select_result" ? "Select run" : proposal.action.kind === "navigate_tab" ? "Open view" : "Apply profile"}</button></div>
          </section>)}
          {actionNotice && <p className="cell-action-notice" role="status">MapIO: {actionNotice}</p>}
        </div>
        <div className="cell-status" role="status">{storageError ? `Storage: ${storageError}` : running ? "Assistant suspended while a benchmark runs." : unloading ? "Unloading local model…" : canceling ? "Canceling response…" : state.active ? state.status : fixtureMode ? "Fixture mode: canned replies only; no model inference or benchmark I/O." : !configuredStatus ? `Choose a ${savedSettings.provider === "llama_cpp" ? "local server and GGUF model" : "downloaded provider model"} in Settings.` : unavailableProviderMessage ? unavailableProviderMessage : unloaded ? (savedSettings.provider === "llama_cpp" ? "Model unloaded; it will load when needed." : "Ready to use the selected local provider.") : state.status === "unavailable" && savedSettings.provider === "llama_cpp" ? "Ready to load the local model." : state.status}{recoveryHint && <small className="cell-recovery-hint">{recoveryHint}</small>}</div>
        <div className="cell-starters">{["Help me choose a test", "Explain queue depth"].map((text) => <button key={text} onClick={() => { setDraft(text); input.current?.focus(); }}>{text}</button>)}</div>
        <form className="cell-form" onSubmit={(e) => { e.preventDefault(); if (canSend) void send(); }}>
          <label className="cell-sr" htmlFor="cell-input">Ask Cell</label>
          <textarea id="cell-input" ref={input} rows={2} value={draft} onChange={(e) => setDraft(e.target.value)} placeholder="Ask about MapIO" onKeyDown={(e) => { if (e.key === "Enter" && !e.shiftKey && !e.nativeEvent.isComposing) { e.preventDefault(); if (canSend) void send(); } }} />
          {state.active ? <button type="button" onClick={() => void cancel()} disabled={canceling}>Cancel response</button> : <button type="submit" disabled={!canSend}>Send</button>}
        </form>
        <footer className="cell-footer">{history.length > 0 && <select disabled={!!state.active} aria-label="Saved conversations" value={history.includes(state.conversationId) ? state.conversationId : ""} onChange={(e) => { if (e.target.value) void loadChat(e.target.value); }}><option value="">Saved chats…</option>{history.map((id) => <option key={id} value={id}>{id.slice(0, 8)}</option>)}</select>}<button onClick={newChat}>New chat</button><button disabled={!storageReady || !!state.active} onClick={() => void deleteHistory()}>Delete history</button></footer>
      </section>
  </aside>;
}
