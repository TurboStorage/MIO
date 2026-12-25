import { groupChannel, rememberPeer } from "./groupPlan";
import { Suspense, lazy, useCallback, useEffect, useMemo, useRef, useState } from "react";
import { api, inTauri, rootLabel } from "./api";
import { listen } from "@tauri-apps/api/event";
import type { SysFrame, ChildInfo, FeedEv, FNode, PresetInfo, RankKind, Scope, Settings, Status, Totals, ViewFilters, DiskFrame, DriveInfo } from "./types";
import { DEFAULT_FILTERS } from "./types";
import { DARK, LIGHT, baseName, fmtBytes, fmtCount, fmtRate, getSpeedRange, isOpenable, parentPath, setColorMode, setSpeedMax, type ColorMode } from "./format";
import { unresolvedNodeLabel } from "./components/charts/viz/flow/shared";
const MapView = lazy(() => import("./components/MapView"));
const FlowView = lazy(() => import("./components/FlowView"));
const LiveFlowView = lazy(() => import("./components/LiveFlowView").then((m) => ({ default: m.LiveFlowView })));
import ErrorBoundary from "./components/ErrorBoundary";
import BenchSaveWarning from "./components/BenchSaveWarning";

const ThreeView = lazy(() => import("./components/ThreeView"));
import Timeline from "./components/Timeline";
import { HealthStrip } from "./components/HealthStrip";
import { shouldShowCaptureStartupAlert } from "./health";
import { settingsBlocked, settingsNoticeText } from "./health";
import { captureRefusal, containingDrive, normDrive, pathCrumbs, validDrive } from "./drivePick";
import { Feed, Tooltip } from "./components/Panels";
import { DriveStrip, RankPanel, SCOPE_LABEL } from "./components/rankings/shared";
const RankingsView = lazy(() => import("./components/Rankings").then((m) => ({ default: m.RankingsView })));
const DisksView = lazy(() => import("./components/DisksView"));
const AllDisksDetail = lazy(() => import("./components/disks/shared").then((m) => ({ default: m.AllDisksDetail })));
const BenchView = lazy(() => import("./components/BenchView"));
import { useBenchmark } from "./BenchmarkContext";
import { useAssistant } from "./AssistantContext";
import { setPendingLaunch } from "./benchLaunch";
const AnalysisView = lazy(() => import("./components/AnalysisView"));
const FilesView = lazy(() => import("./components/FilesView"));
const TuningView = lazy(() => import("./components/TuningView"));
const MemoryView = lazy(() => import("./components/MemoryView"));
const GpuView = lazy(() => import("./components/GpuView"));
const ReplayView = lazy(() => import("./components/ReplayView"));
import SystemFlowView from "./components/SystemFlowView";
import { recordDisks } from "./bench";
import { aggregateDiskSample, buildProfileFromSamples, saveBaseline, type CapturedSample, type WorkloadBaseline } from "./workloadCapture";
import { evaluateSysAlerts, loadSysAlerts } from "./sysPrefs";
import { AdminScreen, ContextMenu, FilterPanel, Palette, SettingsPanel, type MenuItem } from "./components/Overlays";
const LinuxMemoryView = lazy(() => import("./components/LinuxMemoryView"));
const LinuxGpuView = lazy(() => import("./components/LinuxGpuView"));
const LinuxDiskView = lazy(() => import("./components/LinuxDiskView"));
import { isLimitedLinux, limitedViewAvailable } from "./capabilities";
import { isMapioTab } from "./assistantActions";
import { throttleLatest } from "./throttle";
import { isAppView, LANES, laneForView, resolveRoute, type AppRoute, type LaneId } from "./navigation";
import { windowNavAction } from "./keyNav";
import { CellIcon, LaneIcon, ScreenshotIcon, SearchIcon, SettingsIcon } from "./components/Icons";
import ScreenshotDialog from "./components/ScreenshotDialog";
import { captureFullView } from "./export/screenshot";
import { pushSysFrame } from "./components/charts/live/sysFeed";
import { installFocusTrap } from "./focusTrap";
import { Layout, isFlow, LAYOUTS, is3D, SCOPES } from "./appLayout";
import { RootCb, TickCb, FeedCb, Toast, DiskReplayPresentation } from "./appTypes";
import { useMedia } from "./useMedia";
import { useTabList } from "./useTabList";
import { readPref, writePref } from "./appPrefs";
import { fmtDur, SessionStat, Rate } from "./components/SessionStat";

export default function App() {
  const [status, setStatus] = useState<Status | null>(null);
  const rootName = status?.platform === "linux" ? "This computer" : "This PC";
  rootLabel.name = rootName;
  const [continueWithoutCapture, setContinueWithoutCapture] = useState(false);
  const [settingsSaveError, setSettingsSaveError] = useState<string | null>(null);
  // How settings.json was found at startup, when it needs telling: unreadable (left as it is, saving is off) or
  // recovered (not valid, kept as a .bad file, defaults in use).
  const settingsNotice = useMemo(() => settingsNoticeText(status?.settings), [status]);
  const [settings, setSettings] = useState<Settings | null>(null);
  const freshAppearanceResolved = useRef(false);
  const [presets, setPresets] = useState<PresetInfo[]>([]);
  const [filters, setFilters] = useState<ViewFilters>(DEFAULT_FILTERS);
  const [focus, setFocus] = useState("");
  // Drives view: the remembered drive (mapio.drive), used only while that drive exists (see diskEff).
  const [diskDrive, setDiskDrive] = useState<string | null>(() => readPref<string>("mapio.drive", ""));
  // Session-only picks (never persisted): Replay starts on all drives, the benchmark target must be picked in this
  // session, and the Capture pop-up has its own choice that does not touch mapio.drive.
  const [replayDrive, setReplayDrive] = useState("ALL");
  const {
    benchDrive, setBenchDrive, setActiveTab,
    running: benchRunning, runDrive, live: benchLive, jobStartedAt, stopRequested, stopError, requestStop,
    dpRunning, dpTarget, dpStartedAt, dpLive,
    lastFinishedJob, dismissFinishedJob, history: benchHistory, setSelectedRunId,
  } = useBenchmark();
  const anyStorageJobRunning = benchRunning || dpRunning;
  const [jobNow, setJobNow] = useState(() => Date.now());
  useEffect(() => {
    if (!anyStorageJobRunning) return;
    setJobNow(Date.now());
    const id = setInterval(() => setJobNow(Date.now()), 1000);
    return () => clearInterval(id);
  }, [anyStorageJobRunning]);
  const { panelOpen: cellOpen, togglePanel: toggleCell } = useAssistant();
  const [capDrive, setCapDrive] = useState("ALL");
  const [capErr, setCapErr] = useState<string | null>(null);
  const [driveList, setDriveList] = useState<DriveInfo[]>([]);
  useEffect(() => {
    let alive = true;
    const load = () => api.drives().then((d) => alive && setDriveList(d)).catch(() => {});
    load();
    const id = setInterval(load, 15000);
    return () => {
      alive = false;
      clearInterval(id);
    };
  }, []);
  // The remembered Drives choice is checked once, when the drive list first loads: a letter that is gone is ignored
  // (shown as all drives; the remembered value is not rewritten). Until then the view shows all drives.
  const [driveChecked, setDriveChecked] = useState(false);
  useEffect(() => {
    if (driveChecked || !driveList.length) return;
    setDriveChecked(true);
    if (diskDrive && diskDrive !== "ALL" && validDrive(diskDrive, driveList) === "ALL") setDiskDrive("ALL");
  }, [driveList, driveChecked, diskDrive]);
  const diskEff = driveChecked ? diskDrive || "ALL" : "ALL";
  const [layout, setLayout] = useState<Layout>(() => {
    const l = readPref<Layout>("mapio.layout", "visualizer");
    return LAYOUTS.includes(l) ? l : "visualizer";
  });
  const lastViewByLane = useRef<Record<LaneId, Layout>>({ live: "visualizer", files: "files", drives: "disks", benchmark: "bench", results: "analysis" });
  const navigateToRef = useRef<(target: string | { lane?: string; view?: string; context?: AppRoute["context"] }, options?: { persist?: boolean }) => boolean>(() => false);
  useEffect(() => { setActiveTab(layout); }, [layout, setActiveTab]);
  useEffect(() => { const lane = laneForView(layout); if (lane) lastViewByLane.current[lane] = layout; }, [layout]);
  useEffect(() => {
    const openBenchmark = () => { navigateToRef.current("bench"); };
    const groups = typeof BroadcastChannel !== "undefined" ? new BroadcastChannel(groupChannel) : null;
    if (groups) groups.onmessage = event => { if (rememberPeer(event.data)) openBenchmark(); };
    window.addEventListener("mapio-open-benchmark", openBenchmark);
    return () => { groups?.close(); window.removeEventListener("mapio-open-benchmark", openBenchmark); };
  }, []);
  useEffect(() => {
    const navigate = (event: Event) => {
      const tab = (event as CustomEvent<{ tab?: unknown }>).detail?.tab;
      if (!isMapioTab(tab)) return;
      if (isLimitedLinux(status?.error, continueWithoutCapture) && !limitedViewAvailable(tab)) { event.preventDefault(); return; }
      navigateToRef.current(tab);
    };
    window.addEventListener("mapio-navigate-tab", navigate);
    return () => window.removeEventListener("mapio-navigate-tab", navigate);
  }, [status?.error, continueWithoutCapture]);
  // mapio.exe --run-config <file>: open Benchmark and start that run there (BenchRunner starts it on mount).
  useEffect(() => {
    api
      .benchLaunchConfig()
      .then((cfg) => {
        console.warn(`launch run: ${cfg ? `starting "${cfg.label}"` : "none given"}`);
        if (cfg) {
          setPendingLaunch(cfg);
          setLayout("bench");
        }
      })
      .catch((e) => {
        setLayout("bench");
        toast(`Run from the command line not started: ${String(e)}`, "warn");
      });
  }, []);
  const [scope, setScope] = useState<Scope>(() => readPref<Scope>("mapio.scope", "session"));
  const [rankTab, setRankTab] = useState<RankKind>(() => readPref<RankKind>("mapio.rank", "folders"));
  const [drop, setDrop] = useState<{ idx: number; path: string; x: number; y: number; items: ChildInfo[] | null } | null>(null);
  const [, setNavTick] = useState(0);
  const hist = useRef<{ stack: string[]; idx: number }>({ stack: [""], idx: 0 });
  const [selected, setSelected] = useState<string | null>(null);
  const [hover, setHover] = useState<{ node: FNode; x: number; y: number } | null>(null);
  const [feed, setFeed] = useState<FeedEv[]>([]);
  const [paused, setPaused] = useState(false);
  const [totals, setTotals] = useState<Totals | null>(null);
  const [playhead, setPlayhead] = useState<number | null>(null);
  const [menu, setMenu] = useState<{ x: number; y: number; title: string; items: MenuItem[] } | null>(null);
  const [palette, setPalette] = useState(false);
  const [showSettings, setShowSettings] = useState(false);
  const [showFilters, setShowFilters] = useState(false);
  const [toasts, setToasts] = useState<Toast[]>([]);
  const [a11yTiles, setA11yTiles] = useState<FNode[]>([]);
  // The accessible tile that has keyboard focus: its folder's 3D name pill is shown, as on hover.
  const [focusTile, setFocusTile] = useState<string | null>(null);
  // ThreeView reports its tiles as the view changes; the accessibility list needs only the latest set, at most ten times a second.
  const pushA11yTiles = useMemo(() => throttleLatest<FNode[]>(100, setA11yTiles, () => performance.now(), {
    set: (fn, ms) => window.setTimeout(fn, ms),
    clear: (handle) => window.clearTimeout(handle as number),
  }), []);
  useEffect(() => () => pushA11yTiles.cancel(), [pushA11yTiles]);
  const [empty, setEmpty] = useState(true);
  const [range, setRange] = useState<[number, number]>(getSpeedRange());
  const [motionPref, setMotionPref] = useState<"system" | "on" | "off">(() => readPref("mapio.motion", "system"));
  const [colorMode, setColorModeState] = useState<ColorMode>(() => {
    const m = readPref<ColorMode>("mapio.color", "speed");
    setColorMode(m);
    return m;
  });

  const sysDark = useMedia("(prefers-color-scheme: dark)");
  const sysReduce = useMedia("(prefers-reduced-motion: reduce)");
  const rawTheme = settings?.theme;
  const theme: "dark" | "light" = rawTheme === "light" || rawTheme === "multiverse" ? "light" : rawTheme === "dark" || rawTheme === "glacier" || rawTheme === "quartz" || !settings ? "dark" : sysDark ? "dark" : "light";
  // glacier, quartz and multiverse each have their own :root[data-theme] block; the others use the light or dark base.
  const rootTheme = rawTheme === "glacier" || rawTheme === "quartz" || rawTheme === "multiverse" ? rawTheme : theme;
  const reducedMotion = motionPref === "on" || (motionPref === "system" && sysReduce);
  const pal = theme === "light" ? LIGHT : DARK;

  useEffect(() => {
    document.documentElement.dataset.theme = rootTheme;
    document.documentElement.dataset.motion = reducedMotion ? "reduce" : "full";
  }, [rootTheme, reducedMotion]);

  // ---------- buses ----------
  const rootSubs = useRef(new Set<RootCb>());
  const tickSubs = useRef(new Set<TickCb>());
  const [disks, setDisks] = useState<DiskFrame[]>([]);
  const [diskReplay, setDiskReplay] = useState<DiskReplayPresentation>({ status: "idle" });
  const [sys, setSys] = useState<SysFrame[]>([]);
  const [wlOpen, setWlOpen] = useState(false);
  const [wlRec, setWlRec] = useState<{ drive: string; name: string; startedAt: number; bytes: number; secs: number } | null>(null);
  const [wlName, setWlName] = useState("");
  const wlSamplesRef = useRef<CapturedSample[]>([]);
  const wlRecRef = useRef(wlRec);
  wlRecRef.current = wlRec;
  const wlPopRef = useRef<HTMLDivElement>(null);
  const lastRoot = useRef<FNode | null>(null);
  const emitRoot = useCallback((r: FNode | null) => {
    lastRoot.current = r;
    let mx = 0;
    const walk = (n: FNode, d: number) => {
      if (d > 0 && !n.o) mx = Math.max(mx, n.hr + n.hw);
      if (d < 3) n.c?.forEach((k) => walk(k, d + 1));
    };
    if (r) walk(r, 0);
    setSpeedMax(mx);
    rootSubs.current.forEach((cb) => cb(r));
  }, []);
  const subscribeRoot = useCallback((cb: RootCb) => {
    rootSubs.current.add(cb);
    if (lastRoot.current) cb(lastRoot.current);
    return () => void rootSubs.current.delete(cb);
  }, []);
  const feedSubs = useRef(new Set<FeedCb>());
  const subscribeFeed = useCallback((cb: FeedCb) => {
    feedSubs.current.add(cb);
    return () => void feedSubs.current.delete(cb);
  }, []);
  const volTickStore = useRef(new Map<string, { r: number[]; w: number[]; tr: number; tw: number }>());
  const subscribeTicks = useCallback((cb: TickCb) => {
    tickSubs.current.add(cb);
    return () => void tickSubs.current.delete(cb);
  }, []);

  const focusRef = useRef(focus);
  focusRef.current = focus;
  const playRef = useRef(playhead);
  playRef.current = playhead;
  const pausedRef = useRef(paused);
  pausedRef.current = paused;
  const feedBuf = useRef<FeedEv[]>([]);
  const feedSeq = useRef(0);
  const totalsRef = useRef<Totals | null>(null);
  const sysRef = useRef<SysFrame[]>([]);
  const hasFrameRef = useRef(false);
  const dropRef = useRef<HTMLDivElement>(null);
  const modalOpenRef = useRef(false);
  modalOpenRef.current = !!(palette || showFilters || showSettings || menu);

  const toast = useCallback((text: string, kind: Toast["kind"] = "info") => {
    const id = Date.now() + Math.random();
    setToasts((t) => [...t.slice(-3), { id, text, kind }]);
    setTimeout(() => setToasts((t) => t.filter((x) => x.id !== id)), 6000);
  }, []);

  useEffect(() => {
    const state = status?.settings?.status;
    if (!settings || !state || freshAppearanceResolved.current) return;
    freshAppearanceResolved.current = true;
    if ((state === "missing" || state === "recovered") && settings.theme === "system") {
      const next = { ...settings, theme: "dark" as const };
      setSettings(next);
      // New/recovered profiles should keep Graphite on next launch. Read-only settings remain untouched.
      api.setSettings(next).then(() => setSettingsSaveError(null)).catch((e) => setSettingsSaveError(`Graphite default could not be saved: ${e}`));
    } else if (state === "unreadable" && settings.theme === "system") {
      setSettings({ ...settings, theme: "dark" });
    }
  }, [settings, status?.settings?.status]);
  // ---------- startup ----------
  useEffect(() => {
    api.status().then(setStatus).catch(() => {});
    api.getSettings().then(setSettings).catch(() => {});
    api.noisePresets().then(setPresets).catch(() => {});
    api.getFilters().then(setFilters).catch(() => {});
    const unl: Promise<() => void>[] = [];
    unl.push(
      api.onFrame((f) => {
        if (playRef.current != null) return;
        totalsRef.current = f.totals;
        if (f.focus !== focusRef.current) return;
        hasFrameRef.current = true;
        emitRoot(f.root);
        if (f.feed.length) feedSubs.current.forEach((cb) => cb(f.feed));
        if (!pausedRef.current && f.feed.length) {
          for (const e of f.feed) feedBuf.current.push({ ...e, k: ++feedSeq.current });
          if (feedBuf.current.length > 400) feedBuf.current.splice(0, feedBuf.current.length - 400);
        }
      }),
    );
    unl.push(
      api.onTicks((ticks) => {
        const store = volTickStore.current;
        for (const [, per] of ticks) {
          const seen = new Set<string>();
          for (const t of per) {
            const k = normDrive(t.d);
            seen.add(k);
            const e = store.get(k) ?? { r: [], w: [], tr: 0, tw: 0 };
            e.r.push(t.r);
            e.w.push(t.w);
            e.tr += t.r;
            e.tw += t.w;
            if (e.r.length > 180) {
              e.r.shift();
              e.w.shift();
            }
            store.set(k, e);
          }
          for (const [k, e] of store) {
            if (!seen.has(k)) {
              e.r.push(0);
              e.w.push(0);
              if (e.r.length > 180) {
                e.r.shift();
                e.w.shift();
              }
            }
          }
        }
        tickSubs.current.forEach((cb) => cb(ticks));
      }),
    );
    unl.push(
      api.onDisks((d) => {
        if (playRef.current != null) return;
        setDisks(d);
        setSpeedMax(Math.max(0, ...d.map((x) => x.now.r_bps + x.now.w_bps)));
        recordDisks(d);
        const rec = wlRecRef.current;
        if (rec) {
          const sample = aggregateDiskSample(d, rec.drive);
          wlSamplesRef.current.push(sample);
          setWlRec((cur) =>
            cur
              ? {
                  ...cur,
                  secs: wlSamplesRef.current.length,
                  bytes: cur.bytes + sample.r_bps + sample.w_bps,
                }
              : null,
          );
        }
      }),
    );
    const alertCool = new Map<string, number>();
    const raise = (active: { id: string; text: string }[], toToast: boolean) => {
      const now = Date.now();
      for (const a of active) {
        if (now - (alertCool.get(a.id) ?? 0) >= 60_000) {
          alertCool.set(a.id, now);
          toast(a.text, "warn");
          if (toToast) api.notify("MapIO alert", a.text).catch(() => {});
        }
      }
    };
    unl.push(
      api.onSys((f) => {
        pushSysFrame(f);
        const prev = sysRef.current;
        const next = prev.length >= 600 ? [...prev.slice(prev.length - 599), f] : [...prev, f];
        sysRef.current = next;
        setSys(next);
        const cfg = loadSysAlerts();
        if (cfg.enabled) raise(evaluateSysAlerts(next, cfg), cfg.toast);
      }),
    );
    unl.push(api.onSysAlerts((active) => raise(active, loadSysAlerts().toast)));
    unl.push(api.onAlert((a) => toast(`Burst of writes: ${a.files} files changed in ${a.path} within ${a.window_s} s`, "warn")));
    // Errors show as a toast instead of failing silently.
    let lastErr = 0;
    const onErr = (e: Event) => {
      if (Date.now() - lastErr < 10000) return;
      lastErr = Date.now();
      toast("Something went wrong drawing the view: " + String((e as CustomEvent).detail).slice(0, 160), "warn");
    };
    window.addEventListener("mapio-error", onErr);
    unl.push(Promise.resolve(() => window.removeEventListener("mapio-error", onErr)));
    // Test hook from ui-cmd.txt: "layout:<name>" switches view and logs a snapshot; "snap" logs one now.
    // Only in a dev build or with VITE_UI_TEST_HOOK=1: the Rust side emits ui_cmd only with the ui-test-hook feature.
    if (inTauri && (import.meta.env.DEV || import.meta.env.VITE_UI_TEST_HOOK === "1")) {
      unl.push(
        listen<string>("ui_cmd", (ev) => {
          const cmd = ev.payload;
          const snap = (tag: string) => (window as unknown as { __snap?: (t: string) => void }).__snap?.(tag);
          if (cmd.startsWith("layout:")) {
            const l = cmd.slice(7);
            if (LAYOUTS.includes(l)) {
              navigateTo(l);
              setTimeout(() => snap(cmd), 3500);
            }
          } else if (cmd === "snap") snap("cmd");
          else if (cmd.startsWith("scope:")) setScope(cmd.slice(6) as Scope);
          else if (cmd.startsWith("focus:")) cmdRef.current.goTo(cmd.slice(6), false);
          else if (cmd === "back") cmdRef.current.back();
          else if (cmd === "fwd") cmdRef.current.fwd();
          else if (cmd === "up") cmdRef.current.up();
          else if (cmd.startsWith("rankpanel:")) {
            const rk = cmd.slice(10) as RankKind;
            setRankTab(rk);
            writePref("mapio.rank", rk);
          } else if (cmd.startsWith("play:")) {
            const ts = Number(cmd.slice(5));
            if (Number.isFinite(ts) && ts > 0) setPlayhead(Math.min(ts, Date.now() - 1000));
          } else if (cmd === "live") setPlayhead(null);
          else if (cmd.startsWith("crumbmenu:") || cmd.startsWith("crumbdrop:")) {
            const i = cmd.slice(10);
            const el = document.querySelector<HTMLElement>(cmd.startsWith("crumbmenu:") ? `[data-crumb="${i}"]` : `[data-crumbdrop="${i}"]`);
            if (el) {
              const r = el.getBoundingClientRect();
              if (cmd.startsWith("crumbmenu:")) el.dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, clientX: r.left + 8, clientY: r.bottom }));
              else el.click();
            }
          }
          if (!cmd.startsWith("layout:") && cmd !== "snap") setTimeout(() => snap(cmd), 2500);
        }),
      );
    }
    let prevTotals: Totals | null = null;
    const id = setInterval(() => {
      if (feedBuf.current.length) {
        // Keep the feed readable under heavy load: show the newest few per refresh.
        const add = feedBuf.current.splice(0).slice(-8).reverse();
        setFeed((prev) => [...add, ...prev].slice(0, 200));
      }
      if (totalsRef.current && totalsRef.current !== prevTotals) {
        prevTotals = totalsRef.current;
        setTotals(totalsRef.current);
      }
      const r = lastRoot.current;
      if (hasFrameRef.current || r) setEmpty(!r || !r.c || r.c.length === 0);
      const nextRange = getSpeedRange();
      setRange((prev) => (prev[0] === nextRange[0] && prev[1] === nextRange[1] ? prev : nextRange));
    }, 150);
    const sid = setInterval(() => api.status().then(setStatus).catch(() => {}), 5000);
    return () => {
      clearInterval(id);
      clearInterval(sid);
      unl.forEach((p) => p.then((f) => f()));
    };
  }, [emitRoot, toast]);

  // The backend slows down while the window cannot be seen, except for what these two need.
  const recordingLoad = wlRec != null;
  useEffect(() => {
    const send = () => void api.setBackgroundNeeds(recordingLoad, loadSysAlerts()).catch(() => {});
    send();
    window.addEventListener("mapio-sys-alerts", send);
    return () => window.removeEventListener("mapio-sys-alerts", send);
  }, [recordingLoad]);

  useEffect(() => {
    api.setScope(scope).catch(() => {});
    writePref("mapio.scope", scope);
  }, [scope]);

  // ---------- view + playback ----------
  const prevPlayheadRef = useRef<number | null>(null);
  useEffect(() => {
    // The 3D network shows three levels (single-folder chains folded).
    if (playRef.current == null) {
      lastRoot.current = null;
      hasFrameRef.current = false;
      setEmpty(false);
    }
    api.setView(focus, is3D(layout) ? 3 : 2).catch(() => {});
    setHover(null);
  }, [focus, layout]);

  useEffect(() => {
    const wasReplay = prevPlayheadRef.current != null;
    prevPlayheadRef.current = playhead;
    if (playhead == null) {
      setDiskReplay({ status: "idle" });
      if (wasReplay) {
        setFeed([]);
        feedBuf.current = [];
        lastRoot.current = null;
        hasFrameRef.current = false;
        api.setView(focusRef.current, is3D(layout) ? 3 : 2).catch(() => {});
      }
      return;
    }
    let cancelled = false;
    setDiskReplay({ status: "loading" });
    setDisks([]);
    const targetPlayhead = Math.round(playhead);
    const id = setTimeout(() => {
      api
        .historyFrame(targetPlayhead, focusRef.current)
        .then((h) => {
          if (cancelled || playRef.current == null) return;
          hasFrameRef.current = true;
          emitRoot(h.root);
          if (!pausedRef.current) setFeed(h.feed.map((e) => ({ ...e, k: ++feedSeq.current })));
          api
            .diskHistory(targetPlayhead)
            .then((result) => {
              if (cancelled || playRef.current == null) return;
              // Unsupported, successful-empty, and failed queries have distinct native contracts.
              if (result.status === "unsupported") {
                setDisks([]);
                setDiskReplay({ status: "unsupported", reason: result.reason });
              } else {
                const samples = result.samples;
                setDisks(samples);
                setDiskReplay(samples.length
                  ? { status: "samples", count: samples.length, source: result.source, unavailableMetrics: result.unavailable_metrics }
                  : { status: "empty", source: result.source, unavailableMetrics: result.unavailable_metrics });
              }
            })
            .catch((e) => {
              if (cancelled || playRef.current == null) return;
              setDiskReplay({ status: "error", source: "disk", message: String(e) });
            });
          if (h.truncated) toast(`That moment had a lot of activity. Showing ${h.rows.toLocaleString()} of ${(h.total_rows ?? h.rows).toLocaleString()} rows.`, "info");
        })
        .catch((e) => {
          if (cancelled) return;
          setDiskReplay({ status: "error", source: "history", message: String(e) });
          toast(`Could not load history: ${e}`, "error");
        });
    }, 140);
    return () => {
      cancelled = true;
      clearTimeout(id);
    };
  }, [playhead, focus, layout, emitRoot, toast]);

  useEffect(() => {
    if (!drop) return;
    const close = (e: MouseEvent) => {
      if (!dropRef.current?.contains(e.target as Node)) setDrop(null);
    };
    window.addEventListener("mousedown", close);
    return () => window.removeEventListener("mousedown", close);
  }, [drop]);

  // ---------- settings ----------
  const saveTimer = useRef<number | undefined>(undefined);
  const saveSettings = useCallback(
    (s: Settings) => {
      setSettings(s);
      clearTimeout(saveTimer.current);
      saveTimer.current = window.setTimeout(() => {
        api
          .setSettings(s)
          .then((reset) => reset && toast("Map restarted so the noise settings apply."))
          .then(() => setSettingsSaveError(null))
          .catch((e) => {
            // Refused: show what is really in effect again, and one alert (no toast per keystroke).
            setSettingsSaveError(`Settings change not applied: ${e}`);
            api
              .getSettings()
              .then(setSettings)
              .catch(() => {});
          });
      }, 250);
    },
    [toast],
  );

  const applyFilters = useCallback(
    (f: ViewFilters) => {
      setFilters(f);
      setFeed([]);
      feedBuf.current = [];
      api
        .setFilters(f)
        .then(() => toast("Filters applied. The map restarted to count only matching activity."))
        .catch((e) => toast(`Could not apply filters: ${e}`, "error"));
    },
    [toast],
  );

  // ---------- navigation (with back / forward history) ----------
  const nav = useCallback((path: string) => {
    if (path === focusRef.current) return;
    const h = hist.current;
    h.stack = h.stack.slice(0, h.idx + 1);
    h.stack.push(path);
    if (h.stack.length > 200) h.stack.shift();
    h.idx = h.stack.length - 1;
    setNavTick((t) => t + 1);
    setDrop(null);
    setFocus(path);
  }, []);
  const goTo = useCallback(
    (path: string, isFile: boolean) => {
      if (isFile) {
        nav(parentPath(path));
        setSelected(path);
      } else {
        nav(path);
        setSelected(null);
      }
    },
    [nav],
  );
  const navigateTo = useCallback((target: string | { lane?: string; view?: string; context?: AppRoute["context"] }, options: { persist?: boolean } = {}) => {
    const route = resolveRoute(target);
    if (!route) return false;
    const requestedLane = typeof target === "string"
      ? (!isAppView(target) ? LANES.find((lane) => lane.id === target)?.id : undefined)
      : target.view
        ? undefined
        : target.lane as LaneId | undefined;
    const context = typeof target === "string" ? undefined : target.context;
    const contextView: Layout | undefined = context?.runId ? "analysis" : context?.deviceId ? "disks" : context?.path !== undefined ? "files" : undefined;
    const limited = status?.platform === "linux" && isLimitedLinux(status.error, continueWithoutCapture);
    const rememberedView = requestedLane ? lastViewByLane.current[requestedLane] : undefined;
    const usableRememberedView = rememberedView && (!limited || limitedViewAvailable(rememberedView)) ? rememberedView : undefined;
    const supportedLaneView = requestedLane && limited ? LANES.find((lane) => lane.id === requestedLane)?.views.find((item) => limitedViewAvailable(item.id))?.id : undefined;
    const view = contextView || usableRememberedView || supportedLaneView || route.view;
    if (limited && !limitedViewAvailable(view)) return false;
    if (context?.path !== undefined) goTo(context.path, false);
    if (context?.deviceId) {
      setDiskDrive(context.deviceId);
      writePref("mapio.drive", context.deviceId);
    }
    const lane = laneForView(view);
    if (lane) lastViewByLane.current[lane] = view;
    setLayout(view);
    if (options.persist !== false) writePref("mapio.layout", view);
    if (context?.runId) {
      const numericId = Number(context.runId);
      if (Number.isFinite(numericId) && numericId > 0) setSelectedRunId(numericId);
      window.setTimeout(() => window.dispatchEvent(new CustomEvent("mapio-open-run", { detail: { runId: context.runId } })), 0);
    }
    return true;
  }, [goTo, setSelectedRunId, status?.platform, status?.error, continueWithoutCapture]);
  navigateToRef.current = navigateTo;
  const up = useCallback(() => {
    const f = focusRef.current;
    if (!f) return;
    setSelected(f);
    nav(parentPath(f));
  }, [nav]);
  const back = useCallback(() => {
    const h = hist.current;
    if (h.idx <= 0) return;
    setSelected(focusRef.current || null);
    h.idx--;
    setNavTick((t) => t + 1);
    setDrop(null);
    setFocus(h.stack[h.idx]);
  }, []);
  const fwd = useCallback(() => {
    const h = hist.current;
    if (h.idx >= h.stack.length - 1) return;
    h.idx++;
    setNavTick((t) => t + 1);
    setDrop(null);
    setFocus(h.stack[h.idx]);
  }, []);
  const cmdRef = useRef({ goTo, back, fwd, up });
  cmdRef.current = { goTo, back, fwd, up };
  const canBack = hist.current.idx > 0;
  const canFwd = hist.current.idx < hist.current.stack.length - 1;

  const safe = useCallback((p: Promise<unknown>) => p.catch((e) => toast(String(e), "error")), [toast]);

  const menuFor = useCallback(
    (path: string, isFile: boolean, procs: string[], x: number, y: number) => {
      const can = isOpenable(path);
      const items: MenuItem[] = [
        { label: isFile ? "Open" : "Open in Explorer", hint: isFile ? "Dbl-click" : undefined, disabled: !can, run: () => safe(api.openPath(path)) },
        { label: "Open containing folder", disabled: !can, run: () => safe(api.revealPath(path)) },
        { label: "Copy path", run: () => navigator.clipboard.writeText(path).then(() => toast("Path copied.")) },
        { label: "Properties", disabled: !can, run: () => safe(api.showProperties(path)) },
        { label: "", sep: true },
        isFile ? { label: "Show on the map", run: () => goTo(path, true) } : { label: "Go into this folder", run: () => goTo(path, false) },
        ...(path ? [{ label: "Go up", hint: "Backspace", run: () => goTo(parentPath(path), false) }] : []),
        { label: "Filter to this path", run: () => applyFilters({ ...filters, pattern: path }) },
        ...procs.slice(0, 2).map((p) => ({ label: `Filter to ${p}`, run: () => applyFilters({ ...filters, procs: [p] }) })),
        {
          label: "Hide this path",
          disabled: !settings,
          run: () => settings && saveSettings({ ...settings, hidden_paths: [...new Set([...settings.hidden_paths, path])] }),
        },
      ];
      setMenu({ x, y, title: path || rootName, items });
    },
    [applyFilters, filters, goTo, safe, saveSettings, settings, toast],
  );

  // One focus trap for every modal dialog (src/focusTrap.ts): Tab stays inside the topmost one; focus returns on close.
  useEffect(() => installFocusTrap(document), []);
  // ---------- screenshot ----------
  const [shot, setShot] = useState<{ blob: Blob; name: string } | null>(null);
  // Full-page capture of the current view; the dialog offers Save and Copy. Ctrl+Shift+S and the top bar button both call this.
  const takeScreenshot = () =>
    captureFullView(1)
      .then((blob) => setShot({ blob, name: `mapio-screenshot-${new Date().toISOString().replace(/[:.]/g, "-").slice(0, 19)}.png` }))
      .catch((error: unknown) => console.error("Screenshot failed", error));
  // ---------- keys ----------
  useEffect(() => {
    const k = (e: KeyboardEvent) => {
      if ((e.ctrlKey || e.metaKey) && e.shiftKey && e.key.toLowerCase() === "s") {
        e.preventDefault();
        void takeScreenshot();
      } else if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "k") {
        e.preventDefault();
        setPalette(true);
      } else if (e.key === "Escape") {
        setMenu(null);
        setPalette(false);
        setShowFilters(false);
        setShowSettings(false);
        setDrop(null);
      } else {
        if (modalOpenRef.current) return;
        const t = e.target as HTMLElement | null;
        const typing = !!t && (t.tagName === "INPUT" || t.tagName === "TEXTAREA" || t.isContentEditable);
        if (typing) return;
        // A focused view that already took Backspace or Alt+Up (the map) makes this key a no-op here, so it goes up once.
        const act = windowNavAction(e, false);
        if (act === "back") {
          e.preventDefault();
          back();
        } else if (act === "forward") {
          e.preventDefault();
          fwd();
        } else if (act === "up") {
          e.preventDefault();
          up();
        }
      }
    };
    // Mouse back / forward buttons; stop WebView2 from navigating the page itself.
    const md = (e: MouseEvent) => {
      if (e.button === 3 || e.button === 4) e.preventDefault();
    };
    const mu = (e: MouseEvent) => {
      if (e.button === 3) {
        e.preventDefault();
        back();
      } else if (e.button === 4) {
        e.preventDefault();
        fwd();
      }
    };
    window.addEventListener("keydown", k);
    window.addEventListener("mousedown", md);
    window.addEventListener("mouseup", mu);
    return () => {
      window.removeEventListener("keydown", k);
      window.removeEventListener("mousedown", md);
      window.removeEventListener("mouseup", mu);
    };
  }, [back, fwd, up]);

  const openDrop = useCallback((idx: number, path: string, el: HTMLElement) => {
    const r = el.getBoundingClientRect();
    setDrop({ idx, path, x: r.left, y: r.bottom + 6, items: null });
    api
      .children(path)
      .then((items) => setDrop((d) => (d && d.path === path ? { ...d, items } : d)))
      .catch(() => setDrop((d) => (d && d.path === path ? { ...d, items: [] } : d)));
  }, []);
  const crumbMenu = useCallback(
    (path: string, x: number, y: number) => menuFor(path, false, [], x, y),
    [menuFor],
  );

  const crumbs = useMemo(() => {
    const out: { label: string; path: string }[] = [{ label: rootName, path: "" }];
    if (focus) out.push(...pathCrumbs(focus));
    return out;
  }, [focus]);

  const filterCount =
    (filters.procs.length ? 1 : 0) + (filters.exts.length ? 1 : 0) + (filters.pattern ? 1 : 0) + (filters.min_io ? 1 : 0) + (Object.values(filters.ops).some((v) => !v) ? 1 : 0);

  const limitedLinux = isLimitedLinux(status?.error, continueWithoutCapture);
  useEffect(() => {
    if (limitedLinux && !limitedViewAvailable(layout)) navigateTo("memory", { persist: false });
  }, [limitedLinux, layout, navigateTo]);
  const needsScreen = shouldShowCaptureStartupAlert(status, limitedLinux)
    && !(status?.error === "needs_admin" && continueWithoutCapture);
  const activeLane = LANES.find((lane) => lane.id === laneForView(layout)) || LANES[0];
  const usesPathNav = activeLane.id === "files";
  const showTimeline = !limitedLinux && (activeLane.id === "live" || activeLane.id === "files" || layout === "replay");
  const showContextRow = usesPathNav || activeLane.id === "live" || activeLane.id === "drives" || layout === "replay";
  // The drive strip is the only drive picker. What it picks depends on where it is used: the Capture pop-up (its own
  // session choice), the benchmark target (session only, no default), Drives (mapio.drive), Replay (session only)
  // or the File tree (it navigates; the selection follows the focus drive).
  const focusDrive = containingDrive(focus, driveList);
  const stripMode = wlOpen && !wlRec ? "capture" : layout === "disks" && status?.platform !== "linux" ? "disks" : layout === "replay" ? "replay" : layout === "files" ? "files" : null;
  const usesDriveStrip = stripMode != null;
  const stripSelected = stripMode === "capture" ? capDrive : stripMode === "disks" ? diskEff : stripMode === "replay" ? replayDrive : focusDrive;
  const onStripDrive = (d: string) => {
    if (stripMode === "capture") {
      setCapDrive(d);
      setCapErr(null);
    } else if (stripMode === "disks") {
      setDiskDrive(d);
      writePref("mapio.drive", d);
    } else if (stripMode === "replay") setReplayDrive(d);
    else goTo(d === "ALL" ? "" : d, false);
  };
  const showRankSidebar = ["treemap", "sunburst", "routes", "river", "map3d"].includes(layout);
  useEffect(() => {
    if (!wlOpen) return;
    const close = (e: MouseEvent) => {
      const t = e.target as Element;
      // Picking the drive in the drive strip is part of the Capture pop-up.
      if (!wlPopRef.current?.contains(t) && !t.closest?.(".drive-strip")) setWlOpen(false);
    };
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") setWlOpen(false);
    };
    window.addEventListener("mousedown", close);
    window.addEventListener("keydown", onKey);
    return () => {
      window.removeEventListener("mousedown", close);
      window.removeEventListener("keydown", onKey);
    };
  }, [wlOpen]);

  const startWorkloadCapture = useCallback(() => {
    // Refuse a letter that maps to no physical disk: the recording would stay empty.
    const why = captureRefusal(capDrive, disks);
    if (why) {
      setCapErr(why);
      return;
    }
    wlSamplesRef.current = [];
    setWlRec({ drive: capDrive, name: wlName.trim(), startedAt: Date.now(), bytes: 0, secs: 0 });
    setWlOpen(false);
    toast(`Recording workload baseline (${capDrive === "ALL" ? "All physical drives" : capDrive}). Run your app or workload, then click Stop.`, "info");
  }, [capDrive, disks, wlName, toast]);

  const stopWorkloadCapture = useCallback(() => {
    const rec = wlRecRef.current;
    if (!rec) return;
    const samples = wlSamplesRef.current.slice();
    wlSamplesRef.current = [];
    setWlRec(null);
    if (!samples.length) {
      toast("No drive I/O samples captured yet — wait a couple seconds while recording.", "warn");
      return;
    }
    const baseline: WorkloadBaseline = buildProfileFromSamples(rec.name, rec.drive, samples);
    saveBaseline(baseline);
    navigateTo("bench");
    setWlName("");
    toast(`Saved "${baseline.name}" (${baseline.profile.rows.length} phases, ${baseline.durationS}s). Pick a target drive in Benchmark and click Start!`, "info");
  }, [navigateTo, toast]);

  const openSettings = useCallback(() => {
    if (settings) {
      setShowSettings(true);
      return;
    }
    api
      .getSettings()
      .then((s) => {
        setSettings(s);
        setShowSettings(true);
      })
      .catch(() => toast("Settings are not available right now.", "warn"));
  }, [settings, toast]);

  // MAPIO_START_VIEW opens one view at launch (Linux; used for screenshots and kiosk setups).
  const startApplied = useRef(false);
  useEffect(() => {
    const v = status?.start_view;
    if (startApplied.current || !v) return;
    startApplied.current = true;
    if (LAYOUTS.includes(v)) navigateTo(v, { persist: false });
  }, [navigateTo, status?.start_view]);

  // Linux host view-only display (MAPIO_DISPLAY_MODE=1): cycle through read-only views, no input.
  const displayMode = !!status?.display_mode;
  useEffect(() => {
    if (!displayMode) return;
    const views: Layout[] = ["treemap", "rankings", "feed", "river"];
    let i = 0;
    const t = window.setInterval(() => { i = (i + 1) % views.length; navigateTo(views[i], { persist: false }); }, Math.max(5, status?.rotation_secs ?? 30) * 1000);
    return () => window.clearInterval(t);
  }, [displayMode, navigateTo, status?.rotation_secs]);

  const laneTabs = useTabList({
    count: activeLane.views.length,
    selected: activeLane.views.findIndex((v) => v.id === layout),
    disabled: (i) => limitedLinux && !limitedViewAvailable(activeLane.views[i].id),
    onSelect: (i) => navigateTo({ view: activeLane.views[i].id }),
  });

  return (
    <div className={"app" + (limitedLinux ? " limited-linux" : "") + (displayMode ? " display-mode" : "")}>
      <div className="ambient" aria-hidden />
      <aside className="lane-rail" aria-label="Primary lanes">
        <div className="rail-brand" title="MapIO">
          <span className="logo" aria-hidden />
        </div>
        <div className="rail-lanes">
        {LANES.map((lane) => {
          const active = lane.id === activeLane.id;
          const unavailable = limitedLinux && !lane.views.some((view) => limitedViewAvailable(view.id));
          return <button
            key={lane.id}
            className={active ? "lane-button active" : "lane-button"}
            type="button"
            aria-label={lane.label}
            aria-current={active ? "page" : undefined}
            aria-disabled={unavailable || undefined}
            disabled={unavailable}
            title={unavailable ? `${lane.label} needs live file activity; the Linux collector is unavailable.` : lane.label}
            onClick={() => navigateTo(lane.id)}
          ><span className="lane-icon" aria-hidden="true"><LaneIcon id={lane.id} /></span><span className="lane-name">{lane.label}</span></button>;
        })}
        </div>
        <div className="rail-footer">
          <button className="lane-button rail-util" type="button" onClick={() => setPalette(true)} title="Jump to… (Ctrl+K)">
            <span className="lane-icon" aria-hidden="true"><SearchIcon /></span>
            <span className="lane-name">Search</span>
          </button>
          <button className="lane-button rail-util" type="button" onClick={openSettings} aria-label="Settings" title="Settings">
            <span className="lane-icon" aria-hidden="true"><SettingsIcon /></span>
            <span className="lane-name">Settings</span>
          </button>
        </div>
      </aside>
      <div className={"app-main" + (showTimeline ? " has-timeline" : " no-timeline") + (limitedLinux ? " limited-linux" : "")}>
      <header className="topbar glass">
        <h1 className="sr-only">{activeLane.label}: {activeLane.views.find((v) => v.id === layout)?.label ?? activeLane.label}</h1>
        <div className="tb-row tb-primary">
          <div className="tb-current" aria-live="polite">
            <strong className="brand-name">MapIO</strong>
            <span className="tb-sep" aria-hidden>/</span>
            <span>{activeLane.label}</span>
          </div>
          <nav className="lane-view-nav" role="tablist" aria-label={activeLane.label + " views"}>
            {activeLane.views.map((view, i) => {
              const unavailable = limitedLinux && !limitedViewAvailable(view.id);
              return <button
                key={view.id}
                type="button"
                role="tab"
                aria-controls="view-panel"
                {...laneTabs.tab(i)}
                aria-selected={layout === view.id}
                aria-disabled={unavailable || undefined}
                title={unavailable ? `${view.label} needs live file activity; the Linux collector is unavailable.` : view.label}
                className={layout === view.id ? "on" : ""}
                disabled={unavailable}
                onClick={() => navigateTo({ view: view.id })}
              >{view.label}{unavailable && <span className="availability-tag">Unavailable</span>}</button>;
            })}
          </nav>
          <div className="tb-actions">
            {!limitedLinux && (wlRec || activeLane.id === "live" || activeLane.id === "files" || activeLane.id === "drives") && <div className="wl-wrap" ref={wlPopRef}>
              {wlRec ? (
                <button
                  className="btn danger wl-rec"
                  onClick={stopWorkloadCapture}
                  title="Stop capturing and open this workload baseline in Benchmark"
                >
                  <span className="wl-dot" aria-hidden />
                  REC {Math.floor(wlRec.secs / 60)}:{String(wlRec.secs % 60).padStart(2, "0")} · {fmtBytes(wlRec.bytes)} · Stop
                </button>
              ) : (
                <button
                  className={"btn" + (wlOpen ? " active" : "")}
                  onClick={() => {
                    setCapErr(null);
                    setWlOpen((o) => !o);
                  }}
                  title="Passively capture a workload profile to use in Benchmark"
                >
                  <span className="wl-dot idle" aria-hidden />
                  Capture workload
                </button>
              )}
              {wlOpen && !wlRec && (
                <div className="wl-pop glass strong" role="dialog" aria-label="Capture workload baseline">
                  <b>Capture workload baseline</b>
                  <p className="dim small" style={{ margin: "var(--sp-1) 0 var(--sp-2)", lineHeight: 1.4 }}>
                    Passively monitors drive I/O (block sizes, seq/random mix, read/write %, queue depth) without writing anything. When stopped, builds a replayable benchmark you can run on any drive.
                  </p>
                  <div className="field">
                    <span>Monitor drive</span>
                    <b className="mono">{capDrive === "ALL" ? "All physical drives" : capDrive}</b>
                    <span className="dim small">Pick it in the drive strip above (this choice is only for the capture).</span>
                  </div>
                  {capErr && (
                    <p className="small hs-bad-text" role="alert">
                      {capErr}
                    </p>
                  )}
                  <label className="field" style={{ marginTop: "var(--sp-2)" }}>
                    <span>Baseline name (optional)</span>
                    <input value={wlName} onChange={(e) => setWlName(e.target.value)} placeholder="e.g. Lightroom export, Game load" />
                  </label>
                  <div className="row-end" style={{ marginTop: "var(--sp-3)" }}>
                    <button className="btn ghost" onClick={() => setWlOpen(false)}>
                      Cancel
                    </button>
                    <button className="btn primary" onClick={startWorkloadCapture}>
                      Start recording
                    </button>
                  </div>
                </div>
              )}
            </div>}
            {!limitedLinux && (activeLane.id === "live" || activeLane.id === "files") && <button className={"btn" + (filterCount ? " active" : "")} onClick={() => setShowFilters(true)}>
              Filters{filterCount ? <span className="count">{filterCount}</span> : null}
            </button>}
            <button className="btn search" onClick={() => setPalette(true)} title="Jump to a lane, drive, run, path or process">
              <span>Jump to…</span> <kbd>Ctrl K</kbd>
            </button>
            <button className="btn tb-shot-btn" type="button" onClick={() => void takeScreenshot()} aria-label="Screenshot" title="Screenshot of this view (Ctrl+Shift+S)">
              <ScreenshotIcon />
            </button>
            <button className={"btn tb-cell-btn" + (cellOpen ? " active" : "")} onClick={toggleCell} aria-expanded={cellOpen} aria-label="Cell assistant" title="Open Cell, MapIO guide">
              <CellIcon size={14} />
              Cell
            </button>
            <span className={"mode " + (limitedLinux || playhead != null ? "hist" : "live")}>{limitedLinux ? "Capture unavailable" : playhead == null ? (inTauri ? "Live" : "Preview data") : "Replay"}</span>
          </div>
        </div>

        {layout === "disks" && playhead != null && diskReplay.status !== "idle" && (
          <section className={`disk-replay-status ${diskReplay.status}`} role={diskReplay.status === "error" ? "alert" : "status"} aria-live="polite">
            {diskReplay.status === "loading" && "Loading disk replay…"}
            {diskReplay.status === "unsupported" && `Disk replay unavailable: ${diskReplay.reason}`}
            {diskReplay.status === "empty" && `No disk samples were recorded for this time window (${diskReplay.source}).`}
            {diskReplay.status === "samples" && `Showing ${diskReplay.count} disk replay sample${diskReplay.count === 1 ? "" : "s"} from ${diskReplay.source}.`}
            {diskReplay.status === "error" && `${diskReplay.source === "disk" ? "Disk replay query failed" : "Activity history failed"}: ${diskReplay.message}`}
            {(diskReplay.status === "empty" || diskReplay.status === "samples") && diskReplay.unavailableMetrics.length > 0 && <span> Missing metrics: {diskReplay.unavailableMetrics.join(", ")}.</span>}
          </section>
        )}
        {showContextRow && <div className="tb-row tb-context">
          {usesPathNav ? (
            <div className="tb-nav-group">
              <div className="navbtns" role="group" aria-label="Navigation">
                <button className="icon-btn" onClick={back} disabled={!canBack} title="Back (Alt+←, mouse back button)" aria-label="Back">
                  <span aria-hidden="true">←</span>
                </button>
                <button className="icon-btn" onClick={fwd} disabled={!canFwd} title="Forward (Alt+→, mouse forward button)" aria-label="Forward">
                  <span aria-hidden="true">→</span>
                </button>
                <button className="icon-btn" onClick={up} disabled={!focus} title="Up one level (Backspace)" aria-label="Up">
                  <span aria-hidden="true">↑</span>
                </button>
                <button className="icon-btn" onClick={() => goTo("", false)} disabled={!focus} title={rootName} aria-label="Home">
                  <span aria-hidden="true">⌂</span>
                </button>
              </div>
              <nav className="crumbs" aria-label="Location">
                {crumbs.map((c, i) => (
                  <span key={c.path} className="crumb-wrap">
                    <button
                      className={"crumb" + (i === crumbs.length - 1 ? " cur" : "")}
                      data-crumb={i}
                      onClick={() => goTo(c.path, false)}
                      onContextMenu={(e) => {
                        e.preventDefault();
                        crumbMenu(c.path, e.clientX, e.clientY);
                      }}
                      title={(c.path || rootName) + " · right-click for Open in Explorer and more"}
                      aria-current={i === crumbs.length - 1 ? "location" : undefined}
                    >
                      {c.label}
                    </button>
                    <button
                      className={"sep" + (drop?.idx === i ? " on" : "")}
                      data-crumbdrop={i}
                      onClick={(e) => (drop?.idx === i ? setDrop(null) : openDrop(i, c.path, e.currentTarget))}
                      title={`Folders in ${c.label}`}
                      aria-label={`Folders in ${c.label}`}
                    >
                      ›
                    </button>
                  </span>
                ))}
              </nav>
              <div className="seg scope-seg" role="group" aria-label="Time window" title="What sizes count: speed right now (Live), or data moved in a time window">
                {SCOPES.map(([k, l]) => (
                  <button key={k} className={scope === k ? "on" : ""} onClick={() => setScope(k)}>
                    {l}
                  </button>
                ))}
              </div>
            </div>
          ) : (
            <div className="tb-nav-group">
              <span className="tb-view-hint dim">
                {layout === "visualizer"
                  ? "Live hardware data-flow across Storage, PCIe/USB buses, System RAM, CPU processes, and GPU"
                  : layout === "live_drives"
                    ? "Live aggregate throughput, IOPS, queue depth, and active callers across all physical drives"
                    : layout === "replay"
                    ? "Synchronized multi-graph replay across Drives, Memory, GPU, and historical activity with CSV export"
                    : layout === "disks"
                      ? status?.platform === "linux" ? "Linux device and partition counters" : "Select a drive below to inspect queue depth, IOPS, latency, and health"
                      : layout === "bench"
                        ? "Select a drive below or configure a custom storage benchmark profile"
                        : layout === "memory"
                          ? status?.platform === "linux" ? "System memory and per-process resident footprint" : "System physical memory, commit charge, paging, and per-process footprint"
                          : layout === "gpu"
                            ? status?.platform === "linux" ? "Readable Linux DRM client counters" : "GPU adapter engines, VRAM allocation, thermals, and active processes"
                            : layout === "flow"
                              ? "Where file and process I/O goes now: process to folder to drive, every event, who loads each drive, and session activity by minute"
                            : layout === "feed"
                              ? "Real-time stream of file reads, writes, creates, renames, and deletes"
                              : status?.platform === "linux" ? "Read-only Linux storage stack settings" : "Read-only Windows storage stack diagnostics"}
              </span>
            </div>
          )}

          {!limitedLinux && <div className="stats" aria-live="off">
            <Rate value={totals?.r_bps ?? 0} kind="read" reducedMotion={reducedMotion} />
            <Rate value={totals?.w_bps ?? 0} kind="write" reducedMotion={reducedMotion} />
            <SessionStat s={totals?.session} disks={disks} onReset={() => safe(api.resetSession())} />
            <span className="stat dim mono" title="Kernel file events per second">
              {fmtCount(totals?.eps ?? 0)} ev/s
            </span>
            {totals?.sampling && (
              <span className="badge warn" title="Events arrive faster than they can be processed; some are skipped.">
                sampling
              </span>
            )}
          </div>}
        </div>}

        {usesDriveStrip && (
          <DriveStrip
            benchRunning={benchRunning}
            theme={theme}
            disks={disks}
            subscribeTicks={subscribeTicks}
            showAll={true}
            allLabel={stripMode === "capture" ? "All physical drives" : undefined}
            selected={stripSelected}
            onDrive={onStripDrive}
            onContext={(d, x, y) => crumbMenu(d, x, y)}
          />
        )}
        {(anyStorageJobRunning || lastFinishedJob) && (
          <div className={`job-bar${anyStorageJobRunning ? " active" : ""}`} role="status" aria-live="polite">
            {benchRunning ? (
              <>
                <span className="job-dot" aria-hidden />
                <strong>Benchmark running</strong>
                <span className="mono">{runDrive || benchDrive || "target"}</span>
                <span className="dim">· {benchLive?.phase || benchLive?.name || "preparing"}</span>
                {jobStartedAt != null && <span className="mono dim">· {fmtDur(jobNow - jobStartedAt)}</span>}
                {stopError && <span className="hs-bad-text">Stop failed: {stopError}</span>}
                <div className="job-bar-actions">
                  {activeLane.id !== "benchmark" && <button type="button" className="btn ghost" onClick={() => navigateTo("bench")}>View live</button>}
                  <button type="button" className="btn danger" disabled={stopRequested} onClick={() => void requestStop()}>
                    {stopRequested ? "Stopping…" : "Stop"}
                  </button>
                </div>
              </>
            ) : dpRunning ? (
              <>
                <span className="job-dot" aria-hidden />
                <strong>Drive profile running</strong>
                <span className="mono">{dpTarget || "drive"}</span>
                <span className="dim">· {dpLive.length} samples</span>
                {dpStartedAt != null && <span className="mono dim">· {fmtDur(jobNow - dpStartedAt)}</span>}
                {stopError && <span className="hs-bad-text">Stop failed: {stopError}</span>}
                <div className="job-bar-actions">
                  {activeLane.id !== "drives" && <button type="button" className="btn ghost" onClick={() => navigateTo("disks")}>View profile</button>}
                  <button type="button" className="btn danger" disabled={stopRequested} onClick={() => void requestStop()}>
                    {stopRequested ? "Stopping…" : "Stop"}
                  </button>
                </div>
              </>
            ) : lastFinishedJob ? (
              <>
                <span className={`bw-pill ${lastFinishedJob.outcome === "Complete" ? "ok" : lastFinishedJob.outcome === "Not saved" || lastFinishedJob.outcome === "Failed" ? "err" : ""}`}>{lastFinishedJob.outcome}</span>
                <strong>{lastFinishedJob.label}</strong>
                <span className="mono dim">{lastFinishedJob.target}</span>
                {lastFinishedJob.reason && <span className="dim small">· {lastFinishedJob.reason}</span>}
                <div className="job-bar-actions">
                  {lastFinishedJob.runId != null && (
                    <button
                      type="button"
                      className="btn primary"
                      onClick={() => {
                        const id = lastFinishedJob.runId!;
                        dismissFinishedJob();
                        navigateTo({ lane: "results", context: { runId: String(id) } });
                      }}
                    >
                      Open result
                    </button>
                  )}
                  <button type="button" className="btn ghost" onClick={dismissFinishedJob} aria-label="Dismiss run status">✕</button>
                </div>
              </>
            ) : null}
          </div>
        )}
        {limitedLinux && <div className="notice-bar" role="status">Live file capture is unavailable. Disk counters, memory, GPU client data, file browsing, tuning and benchmark configuration remain available.</div>}
        <BenchSaveWarning />
      </header>
      {(settingsNotice || settingsSaveError) && (
        <div className="notice-bar" role="alert">
          {settingsNotice && <span>{settingsNotice}</span>}
          {settingsSaveError && <span>{settingsSaveError}</span>}
          {settingsSaveError && (
            <button className="btn ghost" onClick={() => setSettingsSaveError(null)}>
              Dismiss
            </button>
          )}
        </div>
      )}
      {drop && (
        <div
          ref={dropRef}
          className="crumb-drop glass strong"
          style={{
            left: Math.max(8, Math.min(drop.x, window.innerWidth - 330)),
            top: Math.max(8, Math.min(drop.y, window.innerHeight - 280)),
          }}
          role="menu"
        >
          <div className="cd-head dim">Folders in {drop.path || "This PC"} · {SCOPE_LABEL[scope]}</div>
          {drop.items == null && <div className="empty">Loading…</div>}
          {drop.items?.length === 0 && <div className="empty">No sub-folders seen yet.</div>}
          {drop.items?.map((it) => (
            <button
              key={it.p}
              className="cd-row"
              role="menuitem"
              onClick={() => goTo(it.p, false)}
              onContextMenu={(e) => {
                e.preventDefault();
                crumbMenu(it.p, e.clientX, e.clientY);
              }}
            >
              <span className="cd-name">{it.n}</span>
              <span className="mono dim">{fmtBytes(it.total)}</span>
              <span className={"mono cd-rate" + (it.rate > 1024 ? " hot" : "")}>{it.rate > 1024 ? fmtRate(it.rate) : ""}</span>
            </button>
          ))}
        </div>
      )}

      <main id="view-panel" className={"body" + (showRankSidebar ? "" : " full-stage")}>
        <ul className="sr-only" aria-label="Tiles at this level">
          {a11yTiles
            .filter((t) => !t.o)
            .map((t) => (
              <li key={t.p}>
                <button
                  onFocus={() => setFocusTile(t.p)}
                  onBlur={() => setFocusTile((cur) => (cur === t.p ? null : cur))}
                  onClick={() => (t.f ? setSelected(t.p) : goTo(t.p, false))}
                >
                  {unresolvedNodeLabel(t.n, t.p)}, {t.f ? "file" : "folder"}, reading {fmtRate(t.hr)}, writing {fmtRate(t.hw)}
                </button>
              </li>
            ))}
        </ul>
        <section className={"map-panel glass" + (layout === "tuning" ? " map-hug" : "")} aria-label={layout === "memory" && status?.platform === "linux" ? "Linux memory panel" : "Heat map"}>
          <ErrorBoundary key={layout} name={layout}>
          {/* The fallback fills the panel, so a view that is still loading takes the same box as the view that replaces it. */}
          <Suspense fallback={<div className="view-loading" aria-busy="true" />}>
          {layout === "visualizer" ? (
            <SystemFlowView
              disks={disks}
              sys={sys}
              totals={totals}
              theme={theme}
              reducedMotion={reducedMotion}
              subscribeFeed={subscribeFeed}
              onJumpDisk={(d) => {
                setDiskDrive(d);
                writePref("mapio.drive", d);
                navigateTo("disks");
              }}
              onJumpView={(v) => {
                navigateTo(v);
              }}
              onProc={(n) => {
                applyFilters({ ...filters, procs: [n] });
                navigateTo("treemap");
              }}
            />
          ) : layout === "live_drives" && status?.platform === "linux" ? (
            <LinuxDiskView />
          ) : layout === "live_drives" ? (
            <div className="dk-view solo" role="region" aria-label="All drives">
              <div className="dk-main">
                {disks.length ? (
                  <AllDisksDetail
                    disks={disks}
                    replay={playhead}
                    onPick={(d) => {
                      setDiskDrive(d);
                      writePref("mapio.drive", d);
                      navigateTo("disks");
                    }}
                  />
                ) : (
                  <div className="dk-empty">
                    <p>Waiting for drive activity…</p>
                    <p className="dim">Drive-level data needs MapIO running as administrator.</p>
                  </div>
                )}
              </div>
            </div>
          ) : layout === "replay" ? (
            <ReplayView
              drive={replayDrive}
              playhead={playhead}
              onScrub={(ms) => setPlayhead(Math.min(ms, Date.now() - 1000))}
              onJumpPath={(p, isFile) => {
                goTo(p, isFile);
                navigateTo("treemap");
              }}
            />
          ) : layout === "disks" && status?.platform === "linux" ? (
            <LinuxDiskView />
          ) : layout === "disks" ? (
            <DisksView
              disks={disks}
              replay={playhead}
              subscribeTicks={subscribeTicks}
              subscribeFeed={subscribeFeed}
              volHist={volTickStore.current}
              drive={diskEff}
              onSelectDrive={(d) => {
                setDiskDrive(d);
                writePref("mapio.drive", d);
              }}
              onUseInBenchmark={(target) => {
                setBenchDrive(target);
                navigateTo("bench");
              }}
            />
          ) : layout === "memory" && status?.platform === "linux" ? (
            <LinuxMemoryView />
          ) : layout === "memory" ? (
            <MemoryView sys={sys} />
          ) : layout === "gpu" && status?.platform === "linux" ? (
            <LinuxGpuView />
          ) : layout === "gpu" ? (
            <GpuView sys={sys} />
          ) : layout === "tuning" ? (
            <TuningView />
          ) : layout === "bench" ? (
            <BenchView disks={disks} drive={benchDrive && benchDrive !== "ALL" ? benchDrive : null} drives={driveList} subscribeTicks={subscribeTicks} />
          ) : layout === "analysis" ? (
            <AnalysisView onOpenBenchmark={() => navigateTo("bench")} />
          ) : layout === "files" ? (
            <FilesView scope={scope} focus={focus} onPath={goTo} onContext={(p, isFile, x, y) => menuFor(p, isFile, [], x, y)} />
          ) : layout === "flow" ? (
            <LiveFlowView
              subscribeRoot={subscribeRoot}
              subscribeFeed={subscribeFeed}
              feed={feed}
              totals={totals}
              paused={paused}
              playhead={playhead}
              focus={focus}
            />
          ) : layout === "feed" ? (
            <Feed
              items={feed}
              paused={paused}
              onPause={() => setPaused((v) => !v)}
              onPath={(p) => {
                goTo(p, true);
                navigateTo("treemap");
              }}
              onContext={(p, x, y) => menuFor(p, true, [], x, y)}
              sampling={!!totals?.sampling}
              fullView
            />
          ) : layout === "rankings" ? (
            <RankingsView
              scope={scope}
              focus={focus}
              onPath={goTo}
              onProc={(n) => applyFilters({ ...filters, procs: [n] })}
              onContext={(p, isFile, x, y) => menuFor(p, isFile, [], x, y)}
            />
          ) : is3D(layout) ? (
            <Suspense fallback={null}>
              <ThreeView
                mode="map3d"
                disks={disks}
                theme={theme}
                reducedMotion={reducedMotion}
                focus={focus}
                selected={selected}
                subscribe={subscribeRoot}
                subscribeFeed={subscribeFeed}
                onProc={(n) => applyFilters({ ...filters, procs: [n] })}
                onHover={(n, x, y) => setHover(n ? { node: n, x, y } : null)}
                onSelect={(n) => setSelected(n?.p ?? null)}
                onActivate={(n) => goTo(n.p, false)}
                onOpen={(n) => isOpenable(n.p) && safe(api.openPath(n.p))}
                onContext={(n, x, y) => menuFor(n.p, n.f, n.pr.map((p) => p[0]), x, y)}
                onEmptyContext={(x, y) => crumbMenu(focus, x, y)}
                onUp={up}
                onTiles={(tiles) => pushA11yTiles.push(tiles)}
                focusPath={focusTile}
                keyInfo={{
                  sizeText: scope === "live" ? "size: speed now" : `size: data moved, ${SCOPE_LABEL[scope]}`,
                  colorMode,
                  range,
                }}
              />
            </Suspense>
          ) : isFlow(layout) ? (
            <FlowView
              mode={layout}
              theme={theme}
              reducedMotion={reducedMotion}
              focus={focus}
              selected={selected}
              subscribe={subscribeRoot}
              subscribeFeed={subscribeFeed}
              onHover={(n, x, y) => setHover(n ? { node: n, x, y } : null)}
              onSelect={(n) => setSelected(n?.p ?? null)}
              onActivate={(n) => goTo(n.p, false)}
              onOpen={(n) => isOpenable(n.p) && safe(api.openPath(n.p))}
              onContext={(n, x, y) => menuFor(n.p, n.f, n.pr.map((p) => p[0]), x, y)}
              onEmptyContext={(x, y) => crumbMenu(focus, x, y)}
              onUp={up}
              scope={scope}
              since={totals?.session.since ?? Date.now()}
              onProc={(n) => applyFilters({ ...filters, procs: [n] })}
            />
          ) : (
          <MapView
            layout={layout}
            theme={theme}
            reducedMotion={reducedMotion}
            focus={focus}
            selected={selected}
            subscribe={subscribeRoot}
            subscribeFeed={subscribeFeed}
            onProc={(n) => applyFilters({ ...filters, procs: [n] })}
            onHover={(n, x, y) => setHover(n ? { node: n, x, y } : null)}
            onSelect={(n) => setSelected(n?.p ?? null)}
            onActivate={(n) => goTo(n.p, false)}
            onOpen={(n) => isOpenable(n.p) && safe(api.openPath(n.p))}
            onContext={(n, x, y) => menuFor(n.p, n.f, n.pr.map((p) => p[0]), x, y)}
            onUp={up}
            onEmptyContext={(x, y) => crumbMenu(focus, x, y)}
            onTiles={(tiles) => pushA11yTiles.push(tiles)}
          />
          )}
          </Suspense>
          </ErrorBoundary>

          {isFlow(layout) && (
            <div className="hint3d flow-hint">
              {layout === "routes"
                ? "Left: folders here · right: programs · cyan dots: reads flowing to a program · amber dots: writes flowing back to drive · ▲▼: speed rising or falling · double-click a folder to go in"
                : "Each row is a folder, ranked by data moved · reads up, writes down, one shared scale · hover for values · double-click a row to go in"}
            </div>
          )}
          {empty && layout !== "visualizer" && layout !== "live_drives" && layout !== "replay" && layout !== "river" && layout !== "rankings" && layout !== "feed" && layout !== "flow" && layout !== "files" && layout !== "disks" && layout !== "bench" && layout !== "tuning" && layout !== "memory" && layout !== "gpu" && (
            <div className="empty-map">
              <div className="pulse-orb" aria-hidden />
              <p>{playhead != null ? "No activity was recorded around this moment." : focus ? `No recent activity in ${baseName(focus)}.` : "Listening for drive activity…"}</p>
              {focus && (
                <button className="btn" onClick={up}>
                  Go up
                </button>
              )}
            </div>
          )}
          <div className="legend" aria-hidden hidden={["visualizer", "live_drives", "replay", "river", "rankings", "feed", "flow", "files", "disks", "bench", "analysis", "tuning", "memory", "gpu", "map3d"].includes(layout)}>
            {!["visualizer", "live_drives", "replay", "rankings", "feed", "flow", "river", "files", "disks", "bench", "analysis", "tuning", "memory", "gpu"].includes(layout) && (
              <span className="lg dim">
                {scope === "live" ? "size: speed now ·" : `size: data moved, ${SCOPE_LABEL[scope]} ·`} colour: {colorMode === "rw" ? "reads vs writes" : "speed now"}
              </span>
            )}
            {colorMode === "speed" ? (
              <>
                <span className="lg mono">{fmtRate(range[0])}</span>
                <span className="lg-bar speed" />
                <span className="lg mono">{fmtRate(range[1])}</span>
              </>
            ) : (
              <>
                <span className="lg read">reads</span>
                <span className="lg-bar" />
                <span className="lg write">writes</span>
              </>
            )}
          </div>
        </section>

        {showRankSidebar && (
          <aside className="side rank-only">
            <RankPanel
              scope={scope}
              focus={focus}
              tab={rankTab}
              onTab={(k) => {
                setRankTab(k);
                writePref("mapio.rank", k);
              }}
              onPath={goTo}
              onProc={(n) => applyFilters({ ...filters, procs: [n] })}
              onContext={(p, isFile, x, y) => menuFor(p, isFile, [], x, y)}
              onOpenFull={() => {
                navigateTo("rankings");
              }}
            />
          </aside>
        )}
      </main>

      {showTimeline && <Timeline pal={pal} playhead={playhead} onScrub={(ms) => setPlayhead(Math.min(ms, Date.now() - 1000))} onLive={() => setPlayhead(null)} subscribeTicks={subscribeTicks} />}
      <HealthStrip statusError={status?.error} benchActive={layout === "bench"} platform={status?.platform} paused={status?.paused} />
      </div>

      {hover && !menu && <Tooltip node={hover.node} x={hover.x} y={hover.y} />}
      {menu && <ContextMenu {...menu} onClose={() => setMenu(null)} />}
      {shot && <ScreenshotDialog blob={shot.blob} name={shot.name} onClose={() => setShot(null)} />}
      {palette && (
        <Palette
          onClose={() => setPalette(false)}
          onRoute={(target) => navigateTo(target)}
          drives={driveList}
          runs={benchHistory}
          onPath={(p) => {
            const clean = p.startsWith("/") ? p.replace(/\/+$/, "") || "/" : p.replace(/\\+$/, "");
            const last = baseName(clean);
            const looksLikeFile = !/^[A-Za-z]:$/.test(clean) && /\.[^.\s\\]+$/.test(last);
            goTo(clean, looksLikeFile);
          }}
          onProc={(n) => applyFilters({ ...filters, procs: [n] })}
        />
      )}
      {showFilters && <FilterPanel value={filters} onApply={applyFilters} onClose={() => setShowFilters(false)} />}
      {showSettings && settings && (
        <SettingsPanel
          settings={settings}
          locked={settingsBlocked(status?.settings)}
          presets={presets}
          status={status}
          reduceMotion={motionPref}
          colorMode={colorMode}
          onColorMode={(m) => {
            setColorMode(m);
            setColorModeState(m);
            writePref("mapio.color", m);
            if (lastRoot.current) emitRoot({ ...lastRoot.current });
          }}
          onReduceMotion={(v) => {
            setMotionPref(v);
            writePref("mapio.motion", v);
          }}
          onSave={saveSettings}
          onClose={() => setShowSettings(false)}
        />
      )}
      <div className="toasts" role="status" aria-live="polite">
        {toasts.map((t) => (
          <div key={t.id} className={"toast glass strong " + t.kind}>
            {t.text}
          </div>
        ))}
      </div>
      {needsScreen && <AdminScreen status={status!} onContinue={() => {
        setContinueWithoutCapture(true);
        navigateTo(status?.error === "needs_admin" ? "bench" : "memory", { persist: false });
      }} />}
    </div>
  );
}
