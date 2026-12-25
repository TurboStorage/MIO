import { fsPx } from "../uiTokens";
import { useEffect, useRef, useState } from "react";
import type { FNode, FeedEv, Scope, SeriesSet } from "../types";
import { api } from "../api";
import { isUnresolvedPath, unresolvedNodeLabel } from "./charts/viz/flow/shared";
import { ChartExport } from "./ChartExport";
import { csvCell, type ChartRows } from "../export/chartRows";
import { DARK, LIGHT, baseName, fmtBytes, fmtRate, heatColor, mixRGB, rgbCss, speedLevel, type Palette, type RGB } from "../format";
import { RIVER_BLOCK_GAP, RIVER_INSET, RIVER_LANE_GAP, RIVER_SUMMARY_H, bucketSpan, cumulate, heightOf, indexAt, lanes, markGaps, planRows, rankRows, rowBox, runs, sharedScale, xAt, xForTime, type RiverLanes } from "../riverLayout";

/**
 * Two live 2D views drawn with Canvas 2D:
 *  - routes: where data is moving. Folders here on the left, programs on the right; reads stream
 *    from the folder to the program, writes stream from the program back to the folder.
 *  - river: how each folder's reads (up) and writes (down) changed over the last minutes, from history.
 */
export type FlowMode = "routes" | "river";

export interface FlowProps {
  mode: FlowMode;
  theme: "dark" | "light";
  reducedMotion: boolean;
  focus: string;
  selected: string | null;
  subscribe: (cb: (root: FNode | null) => void) => () => void;
  subscribeFeed: (cb: (evs: FeedEv[]) => void) => () => void;
  onHover: (n: FNode | null, x: number, y: number) => void;
  onSelect: (n: FNode | null) => void;
  onActivate: (n: FNode) => void;
  onOpen: (n: FNode) => void;
  onContext: (n: FNode, x: number, y: number) => void;
  onProc: (name: string) => void;
  onEmptyContext: (x: number, y: number) => void;
  onUp: () => void;
  scope: Scope;
  /** Session start (ms), for the Session window. */
  since: number;
}

/** Window length in seconds for a scope (Live shows the last 5 minutes of history behind the live motion). */
export function scopeSpan(scope: Scope, since: number): number {
  const now = Date.now() / 1000;
  switch (scope) {
    case "live":
    case "5m":
      return 300;
    case "1h":
      return 3600;
    case "24h":
      return 86400;
    default:
      return Math.min(86400, Math.max(300, Math.round(now - since / 1000)));
  }
}

const HIST = 120; // samples per folder sparkline (4 per second = 30 s)
const SAMPLE_MS = 250;
const MAX_PROCS = 12;
const MAX_PARTICLES = 1600;
const EDGE_HL = 2.5; // s, half-life of per-edge activity from the feed

interface Folder {
  node: FNode;
  y: number;
  h: number;
  ty: number;
  th: number;
  alpha: number;
  hr: number;
  hw: number;
  histR: Float32Array;
  histW: Float32Array;
  hi: number;
  seen: number;
}
interface Proc {
  name: string;
  y: number;
  h: number;
  ty: number;
  th: number;
  alpha: number;
  r: number;
  w: number;
  pulse: number;
}
interface Edge {
  f: string;
  p: string;
  accR: number;
  accW: number;
  r: number;
  w: number;
  // bytes read / written by this program in this folder during the window (from the frame)
  hR: number;
  hW: number;
  // stacking slots, recomputed each frame
  fy: number;
  py: number;
  th: number;
}
interface Particle {
  e: string;
  t: number;
  dir: 1 | -1; // 1 read: folder -> program, -1 write: program -> folder
  v: number;
  off: number;
  size: number;
}

/** The child of `focus` that `path` lies under (matches history::child_of). */
export function childOf(path: string, focus: string): string | null {
  if (!focus) {
    const i = path.indexOf("\\");
    return i < 0 ? path : path.slice(0, i);
  }
  if (path.length <= focus.length || path[focus.length] !== "\\") return null;
  if (path.slice(0, focus.length).toLowerCase() !== focus.toLowerCase()) return null;
  const j = path.indexOf("\\", focus.length + 1);
  return j < 0 ? path : path.slice(0, j);
}

function bez(t: number, a: number, b: number, c: number, d: number) {
  const u = 1 - t;
  return u * u * u * a + 3 * u * u * t * b + 3 * u * t * t * c + t * t * t * d;
}

function roundRect(g: CanvasRenderingContext2D, x: number, y: number, w: number, h: number, r: number) {
  if (w <= 0 || h <= 0) {
    g.beginPath();
    return;
  }
  const rr = Math.max(0, Math.min(r, w / 2, h / 2));
  g.beginPath();
  g.moveTo(x + rr, y);
  g.arcTo(x + w, y, x + w, y + h, rr);
  g.arcTo(x + w, y + h, x, y + h, rr);
  g.arcTo(x, y + h, x, y, rr);
  g.arcTo(x, y, x + w, y, rr);
  g.closePath();
}

/** "↓126 KB/s" -> "↓126K/s": the unit letter stays, the word "B/s" becomes "/s" (plain bytes keep "B/s"). */
function shortRate(s: string): string {
  return s.replace(/ ([KMGT])B\/s$/, "$1/s").replace(/ B\/s$/, "B/s");
}
function ellipsize(g: CanvasRenderingContext2D, s: string, w: number) {
  if (g.measureText(s).width <= w) return s;
  let lo = 0;
  let hi = s.length;
  while (lo < hi) {
    const m = (lo + hi + 1) >> 1;
    if (g.measureText(s.slice(0, m) + "…").width <= w) lo = m;
    else hi = m - 1;
  }
  return s.slice(0, lo) + "…";
}


export default function FlowView(props: FlowProps) {
  const host = useRef<HTMLDivElement>(null);
  const cvRef = useRef<HTMLCanvasElement>(null);
  const p = useRef(props);
  p.current = props;
  const [growth, setGrowth] = useState<boolean>(() => {
    try {
      return localStorage.getItem("mapio.river.growth") === "1";
    } catch {
      return false;
    }
  });
  const growthRef = useRef(growth);
  growthRef.current = growth;
  const [riverInfo, setRiverInfo] = useState<string>("");
  const exportRef = useRef<() => ChartRows | null>(() => null);

  useEffect(() => {
    const el = host.current!;
    const cv = cvRef.current!;
    const g = cv.getContext("2d")!;
    let W = 0;
    let H = 0;
    let dpr = 1;
    const resize = () => {
      const r = el.getBoundingClientRect();
      dpr = Math.min(2, window.devicePixelRatio || 1);
      W = Math.max(50, r.width);
      H = Math.max(50, r.height);
      cv.width = Math.round(W * dpr);
      cv.height = Math.round(H * dpr);
      cv.style.width = W + "px";
      cv.style.height = H + "px";
    };
    resize();
    const ro = new ResizeObserver(resize);
    ro.observe(el);
    const pal = (): Palette => (p.current.theme === "light" ? LIGHT : DARK);

    // ---------------- shared live state ----------------
    let root: FNode | null = null;
    let focus = p.current.focus;
    const folders = new Map<string, Folder>();
    const procs = new Map<string, Proc>();
    const edges = new Map<string, Edge>();
    const parts: Particle[] = [];
    let lastSample = 0;
    const liveBuf = new Map<number, Map<string, { r: number; w: number }>>();
    let hover: { kind: "folder" | "proc" | "band"; key: string } | null = null;
    let mouse: { x: number; y: number } | null = null;

    const resetForFocus = () => {
      folders.clear();
      procs.clear();
      edges.clear();
      parts.length = 0;
      river = null;
      liveBuf.clear();
    };

    const recordLiveSample = (r: FNode | null) => {
      if (!r?.c?.length) return;
      const sec = Math.floor(Date.now() / 1000);
      let secMap = liveBuf.get(sec);
      if (!secMap) {
        secMap = new Map();
        liveBuf.set(sec, secMap);
        const cutoff = sec - 300;
        for (const k of liveBuf.keys()) if (k < cutoff) liveBuf.delete(k);
      }
      for (const c of r.c) {
        if (c.hr <= 0 && c.hw <= 0) continue;
        const prev = secMap.get(c.p);
        if (!prev || c.hr + c.hw > prev.r + prev.w) secMap.set(c.p, { r: c.hr, w: c.hw });
      }
    };

    const unsub = p.current.subscribe((r) => {
      root = r;
      recordLiveSample(r);
    });
    const unsubFeed = p.current.subscribeFeed((evs) => {
      if (p.current.mode !== "routes") return;
      let spawned = 0;
      for (const ev of evs) {
        const c = childOf(ev.p, focus);
        if (!c) continue;
        const key = c + "|" + ev.pr;
        let e = edges.get(key);
        if (!e) {
          e = { f: c, p: ev.pr, accR: 0, accW: 0, r: 0, w: 0, hR: 0, hW: 0, fy: 0, py: 0, th: 0 };
          edges.set(key, e);
        }
        const isRead = ev.op === "read";
        const b = Math.max(ev.b, 512);
        if (isRead) e.accR += b;
        else e.accW += b;
        const pr = procs.get(ev.pr);
        if (pr) pr.pulse = 1;
        if (spawned < 40 && parts.length < MAX_PARTICLES && folders.has(c)) {
          spawned++;
          parts.push({ e: key, t: isRead ? 0 : 1, dir: isRead ? 1 : -1, v: 0.35 + Math.min(0.9, Math.log10(b) / 9), off: Math.random() * 2 - 1, size: 1.2 + Math.min(3.2, Math.log10(b) / 2.4) });
        }
      }
    });

    // ---------------- river data ----------------
    let cancelled = false;
    let river: SeriesSet | null = null;
    let fetching = false;
    let lastFetch = -1e9;
    let yScale = 0;

    const buildLiveSeries = (from: number, to: number, step: number, top: number): SeriesSet => {
      const n = Math.max(1, Math.floor((to - from) / step) + 1);
      const map = new Map<string, { r: number[]; w: number[]; total: number }>();
      for (const [sec, secMap] of liveBuf) {
        if (sec < from || sec > to) continue;
        const b = Math.min(n - 1, Math.max(0, Math.floor((sec - from) / step)));
        for (const [path, v] of secMap) {
          let e = map.get(path);
          if (!e) {
            e = { r: new Array(n).fill(0), w: new Array(n).fill(0), total: 0 };
            map.set(path, e);
          }
          e.r[b] = Math.max(e.r[b], v.r);
          e.w[b] = Math.max(e.w[b], v.w);
          e.total += v.r + v.w;
        }
      }
      // A bucket with no sampled second at all is unobserved, not idle: it becomes a gap.
      const sampled = new Set<number>();
      for (const [sec] of liveBuf) if (sec >= from && sec <= to) sampled.add(Math.min(n - 1, Math.max(0, Math.floor((sec - from) / step))));
      for (const e of map.values()) {
        for (let i = 0; i < n; i++) {
          if (!sampled.has(i)) {
            e.r[i] = NaN;
            e.w[i] = NaN;
          }
        }
      }
      const list = [...map.entries()]
        .map(([p, v]) => ({ p, r: v.r, w: v.w, total: v.total }))
        .sort((a, b) => b.total - a.total);
      if (list.length > top) {
        const rest = list.splice(top);
        const o = { p: "…other", r: new Array(n).fill(0), w: new Array(n).fill(0), total: 0 };
        for (const s of rest) {
          for (let i = 0; i < n; i++) {
            o.r[i] += s.r[i];
            o.w[i] += s.w[i];
          }
          o.total += s.total;
        }
        list.push(o);
      }
      return { from, step, n, series: list, truncated: false };
    };
    // Per-folder sparklines for Routes, from history for the window.
    let spark = new Map<string, { r: number[]; w: number[] }>();
    let sparkAt = 0;
    let sparkBusy = false;
    const fetchSpark = async () => {
      if (sparkBusy || cancelled) return;
      sparkBusy = true;
      const span = scopeSpan(p.current.scope, p.current.since);
      const step = Math.max(1, Math.round(span / 60));
      const to = Math.floor(Date.now() / 1000) - 1;
      const f = focus;
      try {
        const s = await api.series(f, to - span, to, step, 80);
        if (!cancelled && f === focus) spark = new Map(s.series.map((x) => [x.p, { r: x.r, w: x.w }]));
      } catch {
        /* keep the last ones */
      } finally {
        sparkBusy = false;
        if (!cancelled && f === focus) sparkAt = performance.now();
      }
    };

    const fetchRiver = async () => {
      if (fetching || cancelled) return;
      fetching = true;
      const span = scopeSpan(p.current.scope, p.current.since);
      const step = Math.max(1, Math.round(span / 200));
      const to = Math.floor(Date.now() / 1000);
      const from = to - span;
      const f = focus;
      try {
        const s = await api.series(f, from, to, step, 10);
        if (!cancelled && f === focus) {
          const out = s.series.length ? s : buildLiveSeries(from, to, step, 10);
          river = out;
          const total = out.series.reduce((a, se) => a + se.total, 0);
          setRiverInfo(out.series.length ? `${fmtBytes(total)} moved in this window` : "");
        }
      } catch (e) {
        console.warn("series failed", e);
        if (!cancelled && f === focus) {
          const out = buildLiveSeries(from, to, step, 10);
          river = out;
          const total = out.series.reduce((a, se) => a + se.total, 0);
          setRiverInfo(out.series.length ? `${fmtBytes(total)} moved in this window` : "");
        }
      } finally {
        fetching = false;
        if (!cancelled && f === focus) lastFetch = performance.now();
      }
    };

    // ---------------- geometry helpers ----------------
    const HEAD = 34;
    const geo = () => {
      const pad = W < 420 ? Math.max(6, Math.floor(W * 0.025)) : 14;
      const minGap = Math.max(24, W * 0.18);
      const maxCols = Math.max(40, W - pad * 2 - minGap);
      let colW = W < 420 ? Math.min(150, maxCols * 0.56) : Math.max(150, Math.min(300, W * 0.24));
      let procW = W < 420 ? Math.min(120, maxCols * 0.44) : Math.max(120, Math.min(220, W * 0.17));
      if (colW + procW > maxCols) {
        const sc = maxCols / (colW + procW);
        colW *= sc;
        procW *= sc;
      }
      const x0 = pad;
      const xL = x0 + colW;
      const xR = W - pad - procW;
      return { colW, procW, x0, xL, xR, top: HEAD + 6, bot: Math.max(HEAD + 46, H - 96) };
    };

    const hitRoutes = (x: number, y: number) => {
      const G = geo();
      if (x >= G.x0 && x <= G.xL) {
        for (const [k, f] of folders) if (f.alpha > 0.3 && y >= f.y && y <= f.y + f.h) return { kind: "folder" as const, key: k };
      }
      if (x >= G.xR && x <= G.xR + G.procW) {
        for (const [k, pr] of procs) if (pr.alpha > 0.3 && y >= pr.y && y <= pr.y + pr.h) return { kind: "proc" as const, key: k };
      }
      return null;
    };

    // ---------------- routes update + draw ----------------
    const updateRoutes = (now: number, dt: number) => {
      const G = geo();
      const kids = root?.c ?? [];
      // Folders: stable order by name ("N more" last), height by long-term bytes plus a little live boost.
      const live = new Set<string>();
      for (const n of kids) {
        live.add(n.p);
        let f = folders.get(n.p);
        if (!f) {
          f = { node: n, y: 0, h: 0, ty: 0, th: 0, alpha: 0, hr: 0, hw: 0, histR: new Float32Array(HIST), histW: new Float32Array(HIST), hi: 0, seen: now };
          folders.set(n.p, f);
        }
        f.node = n;
      }
      for (const [k, f] of folders) {
        if (!live.has(k)) {
          f.alpha -= dt / 400;
          f.node = { ...f.node, hr: 0, hw: 0 };
          if (f.alpha <= 0) folders.delete(k);
        } else f.alpha = Math.min(1, f.alpha + dt / 300);
      }
      const order = [...folders.values()].sort((a, b) => (a.node.o ? 1 : 0) - (b.node.o ? 1 : 0) || a.node.n.localeCompare(b.node.n, undefined, { sensitivity: "base", numeric: true }));
      const weights = order.map((f) => {
        const mass = Math.sqrt(Math.max(0, f.node.rb + f.node.wb) / (4 << 20));
        return (0.7 + Math.min(5, mass) + 1.6 * speedLevel(f.hr + f.hw)) * (live.has(f.node.p) ? 1 : 0.4);
      });
      const gap = 4;
      const avail = Math.max(40, G.bot - G.top - gap * Math.max(0, order.length - 1));
      const wsum = weights.reduce((a, b) => a + b, 0) || 1;
      let y = G.top;
      order.forEach((f, i) => {
        const h = Math.max(14, (weights[i] / wsum) * avail);
        f.ty = y;
        f.th = h;
        y += h + gap;
      });
      // Shrink to fit if min heights overflowed.
      const over = y - gap - G.bot;
      if (over > 0 && order.length) {
        const k = (G.bot - G.top) / (y - gap - G.top);
        order.forEach((f) => {
          f.ty = G.top + (f.ty - G.top) * k;
          f.th *= k;
        });
      }
      const kk = p.current.reducedMotion ? 1 : 1 - Math.exp(-dt / 160);
      const kh = 1 - Math.exp(-dt / 220);
      for (const f of folders.values()) {
        if (f.h === 0) {
          f.y = f.ty;
          f.h = f.th;
        }
        f.y += (f.ty - f.y) * kk;
        f.h += (f.th - f.h) * kk;
        f.hr += (f.node.hr - f.hr) * kh;
        f.hw += (f.node.hw - f.hw) * kh;
      }
      if (now - lastSample >= SAMPLE_MS) {
        lastSample = now;
        for (const f of folders.values()) {
          f.histR[f.hi] = f.node.hr;
          f.histW[f.hi] = f.node.hw;
          f.hi = (f.hi + 1) % HIST;
        }
      }

      // Edges: decay feed activity, then scale so each folder's edges add up to its measured read/write speed.
      const dec = Math.exp((-dt / 1000) * (Math.LN2 / EDGE_HL));
      const sums = new Map<string, { r: number; w: number }>();
      for (const e of edges.values()) {
        e.accR *= dec;
        e.accW *= dec;
        const s = sums.get(e.f) ?? { r: 0, w: 0 };
        s.r += e.accR;
        s.w += e.accW;
        sums.set(e.f, s);
      }
      // History links: each folder's top programs with what they read and wrote in the window,
      // so routes show at once. Busy folders with no feed rows also lean on these for live speed.
      for (const e of edges.values()) {
        e.hR = 0;
        e.hW = 0;
      }
      for (const f of folders.values()) {
        const s = sums.get(f.node.p);
        const noFeed = f.node.hr + f.node.hw > 4096 && (!s || s.r + s.w < 1);
        const tot = f.node.pr.reduce((a, x) => a + x[1] + x[2], 0) || 1;
        for (const [name, rb, wb] of f.node.pr) {
          if (rb + wb <= 0 && !noFeed) continue;
          const key = f.node.p + "|" + name;
          let e = edges.get(key);
          if (!e) {
            e = { f: f.node.p, p: name, accR: 0, accW: 0, r: 0, w: 0, hR: 0, hW: 0, fy: 0, py: 0, th: 0 };
            edges.set(key, e);
          }
          e.hR = rb;
          e.hW = wb;
          if (noFeed) {
            const share = (rb + wb) / tot;
            const wf = f.node.hw / (f.node.hr + f.node.hw);
            e.accR += share * (1 - wf) * 2;
            e.accW += share * wf * 2;
          }
        }
      }
      const span = scopeSpan(p.current.scope, p.current.since);
      const sums2 = new Map<string, { r: number; w: number }>();
      for (const e of edges.values()) {
        const s = sums2.get(e.f) ?? { r: 0, w: 0 };
        s.r += e.accR;
        s.w += e.accW;
        sums2.set(e.f, s);
      }
      const ke = 1 - Math.exp(-dt / 250);
      for (const [k, e] of edges) {
        const f = folders.get(e.f);
        const s = sums2.get(e.f)!;
        const tr = f && s.r > 0 ? f.node.hr * (e.accR / s.r) : 0;
        const tw = f && s.w > 0 ? f.node.hw * (e.accW / s.w) : 0;
        e.r += (tr - e.r) * ke;
        e.w += (tw - e.w) * ke;
        if (!f || (e.accR + e.accW < 0.5 && e.r + e.w < 64 && e.hR + e.hW <= 0)) edges.delete(k);
      }

      // Programs: the busiest MAX_PROCS by speed now plus average speed over the window, stable order by name.
      const ptot = new Map<string, { r: number; w: number; s: number }>();
      for (const e of edges.values()) {
        const t = ptot.get(e.p) ?? { r: 0, w: 0, s: 0 };
        t.r += e.r;
        t.w += e.w;
        t.s += e.r + e.w + (e.hR + e.hW) / span;
        ptot.set(e.p, t);
      }
      const top = [...ptot.entries()].filter(([, t]) => t.s > 32).sort((a, b) => b[1].s - a[1].s).slice(0, MAX_PROCS);
      const keep = new Set(top.map(([n]) => n));
      for (const [n, t] of top) {
        let pr = procs.get(n);
        if (!pr) {
          pr = { name: n, y: 0, h: 0, ty: 0, th: 0, alpha: 0, r: 0, w: 0, pulse: 0.6 };
          procs.set(n, pr);
        }
        pr.r = t.r;
        pr.w = t.w;
      }
      for (const [n, pr] of procs) {
        if (!keep.has(n)) {
          pr.alpha -= dt / 500;
          pr.r *= 0.9;
          pr.w *= 0.9;
          if (pr.alpha <= 0) procs.delete(n);
        } else pr.alpha = Math.min(1, pr.alpha + dt / 300);
        pr.pulse = Math.max(0, pr.pulse - dt / 700);
      }
      const plist = [...procs.values()].sort((a, b) => a.name.localeCompare(b.name, undefined, { sensitivity: "base" }));
      const pw = plist.map((pr) => (0.8 + 2.2 * speedLevel((ptot.get(pr.name)?.s ?? 0) + pr.r + pr.w)) * (keep.has(pr.name) ? 1 : 0.3));
      const pgap = 6;
      const pav = Math.max(40, G.bot - G.top - pgap * Math.max(0, plist.length - 1));
      const psum = pw.reduce((a, b) => a + b, 0) || 1;
      let py = G.top;
      plist.forEach((pr, i) => {
        const h = Math.max(18, Math.min(120, (pw[i] / psum) * pav));
        pr.ty = py;
        pr.th = h;
        py += h + pgap;
      });
      // Shrink to fit if min heights overflowed, otherwise centre vertically.
      const used = py - pgap - G.top;
      if (used > G.bot - G.top && plist.length) {
        const k = (G.bot - G.top) / used;
        plist.forEach((pr) => {
          pr.ty = G.top + (pr.ty - G.top) * k;
          pr.th *= k;
        });
      }
      const shift = Math.max(0, (G.bot - G.top - used) / 2);
      for (const pr of plist) {
        pr.ty += shift;
        if (pr.h === 0) {
          pr.y = pr.ty;
          pr.h = pr.th;
        }
        pr.y += (pr.ty - pr.y) * kk;
        pr.h += (pr.th - pr.h) * kk;
      }

      // Ribbon thickness and stacking at both ends.
      let maxT = 1;
      for (const e of edges.values()) if (procs.has(e.p)) maxT = Math.max(maxT, e.r + e.w + (e.hR + e.hW) / span);
      const byF = new Map<string, Edge[]>();
      const byP = new Map<string, Edge[]>();
      for (const e of edges.values()) {
        if (!procs.has(e.p) || !folders.has(e.f)) {
          e.th = 0;
          continue;
        }
        const f = folders.get(e.f)!;
        const pr = procs.get(e.p)!;
        const tot = e.r + e.w + (e.hR + e.hW) / span;
        e.th = tot < 16 ? 0 : Math.max(1.2, Math.sqrt(tot / maxT) * Math.min(f.h * 0.85, pr.h * 0.85, 46));
        (byF.get(e.f) ?? byF.set(e.f, []).get(e.f)!).push(e);
        (byP.get(e.p) ?? byP.set(e.p, []).get(e.p)!).push(e);
      }
      for (const [k, list] of byF) {
        const f = folders.get(k)!;
        list.sort((a, b) => (procs.get(a.p)!.y - procs.get(b.p)!.y));
        const total = list.reduce((a, e) => a + e.th, 0);
        const sc = total > f.h * 0.9 ? (f.h * 0.9) / total : 1;
        let yy = f.y + f.h / 2 - (total * sc) / 2;
        for (const e of list) {
          e.th *= sc;
          e.fy = yy + e.th / 2;
          yy += e.th;
        }
      }
      for (const [k, list] of byP) {
        const pr = procs.get(k)!;
        list.sort((a, b) => folders.get(a.f)!.y - folders.get(b.f)!.y);
        const total = list.reduce((a, e) => a + e.th, 0);
        const sc = total > pr.h * 0.9 ? (pr.h * 0.9) / total : 1;
        let yy = pr.y + pr.h / 2 - (total * sc) / 2;
        for (const e of list) {
          e.py = yy + (e.th * sc) / 2;
          yy += e.th * sc;
        }
      }

      // Steady stream of particles on every live ribbon so movement shows even when the feed is sampled.
      if (!p.current.reducedMotion) {
        for (const [k, e] of edges) {
          if (e.th <= 0) continue;
          // Quiet links that moved data in the window keep a slow trickle in their main direction.
          if (e.r + e.w < 64 && e.hR + e.hW > 0 && Math.random() < (dt / 1000) * 0.6 && parts.length < MAX_PARTICLES) {
            const dir = e.hR >= e.hW ? 1 : -1;
            parts.push({ e: k, t: dir === 1 ? 0 : 1, dir, v: 0.18, off: Math.random() * 2 - 1, size: 1 });
          }
          for (const [rate, dir] of [
            [e.r, 1],
            [e.w, -1],
          ] as const) {
            if (rate < 64) continue;
            const lam = (dt / 1000) * (1.5 + 14 * speedLevel(rate));
            let n = Math.floor(lam) + (Math.random() < lam % 1 ? 1 : 0);
            while (n-- > 0 && parts.length < MAX_PARTICLES) {
              parts.push({ e: k, t: dir === 1 ? 0 : 1, dir, v: 0.25 + 0.6 * speedLevel(rate), off: Math.random() * 2 - 1, size: 1 + 2.2 * speedLevel(rate) });
            }
          }
        }
      }
      for (let i = parts.length - 1; i >= 0; i--) {
        const q = parts[i];
        q.t += q.dir * q.v * (dt / 1000) * (p.current.reducedMotion ? 0 : 1);
        const e = edges.get(q.e);
        if (!e || e.th <= 0 || q.t < 0 || q.t > 1 || p.current.reducedMotion) {
          parts[i] = parts[parts.length - 1];
          parts.pop();
        }
      }
    };

    const drawRoutes = (now: number) => {
      const P = pal();
      const G = geo();
      const dark = P.additive;
      const hf = hover?.kind === "folder" ? hover.key : null;
      const hp = hover?.kind === "proc" ? hover.key : null;

      // Column titles and the direction key.
      g.font = `600 ${fsPx("xs")}px Inter, Segoe UI, sans-serif`;
      g.fillStyle = rgbCss(P.textDim, 0.9);
      g.textBaseline = "middle";
      const mid = (G.xL + G.xR) / 2;
      const readTxt = "reads  ━━▶";
      const writeTxt = "◀━━  writes";
      const readW = g.measureText(readTxt).width;
      const writeW = g.measureText(writeTxt).width;
      const dirGap = 54;
      const dirLeft = mid - dirGap - readW / 2;
      const dirRight = mid + dirGap + writeW / 2;
      const showDir = dirLeft - (G.x0 + 2) >= 70 && G.xR + G.procW - 2 - dirRight >= 70;
      g.textAlign = "left";
      const whereMax = Math.max(20, (showDir ? dirLeft - 10 : mid - 6) - (G.x0 + 2));
      g.fillText(ellipsize(g, ("WHERE · " + (focus ? baseName(focus) : "This PC")).toUpperCase(), whereMax), G.x0 + 2, 16);
      g.textAlign = "right";
      // The Export control sits over the header row's right end: the program heading stops before it.
      const ctlNode = el.querySelector<HTMLElement>(".river-ctl");
      const whoRight = Math.min(G.xR + G.procW - 2, ctlNode ? ctlNode.offsetLeft - 8 : Infinity);
      const whoMax = Math.max(20, whoRight - (showDir ? dirRight + 10 : mid + 6));
      // The full heading, then the short one; a heading that fits neither is left out rather than cut to a stub.
      const whoText = ["WHO · PROGRAMS", "PROGRAMS"].find((t) => g.measureText(t).width <= whoMax);
      if (whoText) g.fillText(whoText, whoRight, 16);
      if (showDir) {
        g.textAlign = "center";
        g.fillStyle = rgbCss(P.read, 0.95);
        g.fillText(readTxt, mid - dirGap, 16);
        g.fillStyle = rgbCss(P.write, 0.95);
        g.fillText(writeTxt, mid + dirGap, 16);
      }

      // Ribbons.
      g.globalCompositeOperation = dark ? "lighter" : "source-over";
      const xm1 = G.xL + (G.xR - G.xL) * 0.42;
      const xm2 = G.xL + (G.xR - G.xL) * 0.58;
      for (const e of edges.values()) {
        if (e.th <= 0) continue;
        const f = folders.get(e.f)!;
        const pr = procs.get(e.p)!;
        const tot = e.r + e.w;
        const wf = tot > 0 ? e.w / tot : 0;
        const col = heatColor(P, wf, tot);
        const dim = (hf && hf !== e.f) || (hp && hp !== e.p) ? 0.25 : 1;
        const a = (0.1 + 0.32 * speedLevel(tot)) * dim * Math.min(f.alpha, pr.alpha);
        const half = e.th / 2;
        const gr = g.createLinearGradient(G.xL, 0, G.xR, 0);
        gr.addColorStop(0, rgbCss(mixRGB(col, P.read, 0.35), a));
        gr.addColorStop(1, rgbCss(mixRGB(col, P.write, wf * 0.5), a * 0.8));
        g.fillStyle = gr;
        g.beginPath();
        g.moveTo(G.xL, e.fy - half);
        g.bezierCurveTo(xm1, e.fy - half, xm2, e.py - half, G.xR, e.py - half);
        g.lineTo(G.xR, e.py + half);
        g.bezierCurveTo(xm2, e.py + half, xm1, e.fy + half, G.xL, e.fy + half);
        g.closePath();
        g.fill();
      }
      // Particles: cyan reads heading right, amber writes heading left.
      for (const q of parts) {
        const e = edges.get(q.e);
        if (!e || e.th <= 0) continue;
        const dim = (hf && hf !== e.f) || (hp && hp !== e.p) ? 0.2 : 1;
        const x = bez(q.t, G.xL, xm1, xm2, G.xR);
        const yc = bez(q.t, e.fy, e.fy, e.py, e.py);
        const y = yc + q.off * e.th * 0.38;
        const fade = Math.min(1, q.t * 8, (1 - q.t) * 8);
        const c = q.dir === 1 ? P.read : P.write;
        g.fillStyle = rgbCss(c, 0.85 * fade * dim);
        g.beginPath();
        g.arc(x, y, q.size, 0, Math.PI * 2);
        g.fill();
        if (dark && q.size > 1.8) {
          g.fillStyle = rgbCss(c, 0.18 * fade * dim);
          g.beginPath();
          g.arc(x, y, q.size * 3, 0, Math.PI * 2);
          g.fill();
        }
      }
      g.globalCompositeOperation = "source-over";

      // Folder bars with a 30 s read/write sparkline inside.
      for (const f of folders.values()) {
        const heat = f.hr + f.hw;
        const lv = speedLevel(heat);
        const wf = heat > 0 ? f.hw / heat : 0;
        const col = heatColor(P, wf, heat);
        const sel = p.current.selected === f.node.p;
        g.globalAlpha = f.alpha;
        roundRect(g, G.x0, f.y, G.colW, f.h, 6);
        g.fillStyle = dark ? `rgba(20,30,48,${0.55 + lv * 0.2})` : `rgba(255,255,255,${0.7})`;
        g.fill();
        if (heat > 256) {
          const gr = g.createLinearGradient(G.x0, 0, G.xL, 0);
          gr.addColorStop(0, rgbCss(col, 0.05));
          gr.addColorStop(1, rgbCss(col, 0.12 + lv * 0.45));
          g.fillStyle = gr;
          g.fill();
        }
        g.strokeStyle = sel ? rgbCss(P.accent, 0.95) : hf === f.node.p ? rgbCss(P.text, 0.6) : rgbCss(heat > 256 ? col : P.edge, heat > 256 ? 0.35 + lv * 0.5 : P.edgeAlpha * 2);
        g.lineWidth = sel ? 2 : 1;
        g.stroke();
        // Sparkline: the window's history from disk (reads up, writes down); live samples until it loads.
        if (f.h >= 22) {
          const hs = spark.get(f.node.p);
          const N = hs ? hs.r.length : HIST;
          const at = (arr: "r" | "w", i: number) => (hs ? hs[arr][i] : (arr === "r" ? f.histR : f.histW)[(f.hi + i) % HIST]);
          let mx = 1;
          for (let i = 0; i < N; i++) mx = Math.max(mx, at("r", i), at("w", i));
          const sx = G.x0 + 6;
          const sw = G.colW - 12;
          const my = f.y + f.h * 0.62;
          const amp = f.h * 0.3;
          for (const [arr, c, sgn] of [
            ["r", P.read, -1],
            ["w", P.write, 1],
          ] as const) {
            g.beginPath();
            g.moveTo(sx, my);
            for (let i = 0; i < N; i++) {
              const v = at(arr, i);
              g.lineTo(sx + (i / Math.max(1, N - 1)) * sw, my + sgn * Math.sqrt(v / mx) * amp);
            }
            g.lineTo(sx + sw, my);
            g.closePath();
            g.fillStyle = rgbCss(c, 0.28);
            g.fill();
          }
        }
        // Label, speed and trend.
        g.textBaseline = "middle";
        g.textAlign = "left";
        g.font = `${f.h >= 22 ? 600 : 500} ${f.h >= 22 ? fsPx("sm") : fsPx("xs")}px Inter, Segoe UI, sans-serif`;
        g.fillStyle = rgbCss(P.text, heat > 256 ? 1 : 0.7);
        const ly = f.h >= 22 ? f.y + Math.min(13, f.h * 0.3) : f.y + f.h / 2;
        const tot = f.node.rb + f.node.wb;
        const rateTxt = heat > 512 ? fmtRate(heat) : tot > 0 ? fmtBytes(tot) : "";
        g.font = `600 ${fsPx("xs")}px Cascadia Mono, Consolas, monospace`;
        const rw = rateTxt ? g.measureText(rateTxt).width + 22 : 0;
        g.font = `${f.h >= 22 ? 600 : 500} ${f.h >= 22 ? fsPx("sm") : fsPx("xs")}px Inter, Segoe UI, sans-serif`;
        // An unresolved I/O group reads as its process → volume not read .
        const unresolved = isUnresolvedPath(f.node.p ?? "");
        const folderText = unresolved ? unresolvedNodeLabel(f.node.n, f.node.p) : (f.node.f ? "" : "▸ ") + f.node.n;
        g.fillText(ellipsize(g, folderText, G.colW - 14 - rw), G.x0 + 7, ly);
        if (rateTxt && heat <= 512) {
          g.textAlign = "right";
          g.font = `500 ${fsPx("xs")}px Cascadia Mono, Consolas, monospace`;
          g.fillStyle = rgbCss(P.textDim, 0.9);
          g.fillText(rateTxt, G.xL - 8, ly);
        }
        if (rateTxt && heat > 512) {
          // Trend: last 2 s against 8-10 s ago (live samples).
          const avg = (a: number, b: number) => {
            let s = 0;
            for (let i = a; i < b; i++) {
              const j = (f.hi - 1 - i + HIST * 2) % HIST;
              s += f.histR[j] + f.histW[j];
            }
            return s / (b - a);
          };
          const recent = avg(0, 8);
          const old = avg(32, 40);
          const trend = recent > old * 1.3 ? "▲" : recent < old * 0.7 ? "▼" : "•";
          g.textAlign = "right";
          g.font = `600 ${fsPx("xs")}px Cascadia Mono, Consolas, monospace`;
          g.fillStyle = rgbCss(col, 1);
          g.fillText(rateTxt, G.xL - 20, ly);
          g.fillStyle = rgbCss(trend === "▲" ? P.write : trend === "▼" ? P.read : P.textDim, 0.95);
          g.fillText(trend, G.xL - 6, ly);
        }
        g.globalAlpha = 1;
      }

      // Program nodes.
      for (const pr of procs.values()) {
        const tot = pr.r + pr.w;
        const lv = speedLevel(tot);
        const wf = tot > 0 ? pr.w / tot : 0;
        const col = heatColor(P, wf, tot);
        const x = G.xR;
        g.globalAlpha = pr.alpha;
        if (pr.pulse > 0 && dark) {
          roundRect(g, x - 3 * pr.pulse, pr.y - 3 * pr.pulse, G.procW + 6 * pr.pulse, pr.h + 6 * pr.pulse, 9);
          g.strokeStyle = rgbCss(col, 0.35 * pr.pulse);
          g.lineWidth = 2;
          g.stroke();
        }
        roundRect(g, x, pr.y, G.procW, pr.h, 8);
        g.fillStyle = dark ? `rgba(20,30,48,${0.6 + lv * 0.2})` : "rgba(255,255,255,0.75)";
        g.fill();
        const gr = g.createLinearGradient(x, 0, x + G.procW, 0);
        gr.addColorStop(0, rgbCss(col, 0.15 + lv * 0.45));
        gr.addColorStop(1, rgbCss(col, 0.03));
        g.fillStyle = gr;
        g.fill();
        g.strokeStyle = hp === pr.name ? rgbCss(P.text, 0.7) : rgbCss(col, 0.3 + lv * 0.5);
        g.lineWidth = 1;
        g.stroke();
        // Read/write split bar along the bottom.
        if (tot > 0) {
          const bw = G.procW - 12;
          const rr = (pr.r / tot) * bw;
          g.fillStyle = rgbCss(P.read, 0.85);
          g.fillRect(x + 6, pr.y + pr.h - 4, rr, 2);
          g.fillStyle = rgbCss(P.write, 0.85);
          g.fillRect(x + 6 + rr, pr.y + pr.h - 4, bw - rr, 2);
        }
        g.textAlign = "left";
        g.textBaseline = "middle";
        g.font = `600 ${fsPx("sm")}px Inter, Segoe UI, sans-serif`;
        g.fillStyle = rgbCss(P.text, 0.95);
        const cy = pr.h >= 34 ? pr.y + pr.h / 2 - 7 : pr.y + pr.h / 2 - 1;
        g.fillText(ellipsize(g, pr.name.replace(/\.exe$/i, ""), G.procW - 14), x + 8, cy);
        if (pr.h >= 34) {
          g.font = `500 ${fsPx("xs")}px Cascadia Mono, Consolas, monospace`;
          const rTxt = "↓" + fmtRate(pr.r);
          const wTxt = "↑" + fmtRate(pr.w);
          const fitsBoth = g.measureText(rTxt).width + g.measureText(wTxt).width + 20 <= G.procW;
          if (fitsBoth) {
            g.fillStyle = rgbCss(P.read, 0.95);
            g.fillText(rTxt, x + 8, cy + 14);
            g.fillStyle = rgbCss(P.write, 0.95);
            g.textAlign = "right";
            g.fillText(wTxt, x + G.procW - 8, cy + 14);
          } else {
            g.fillStyle = rgbCss(pr.w > pr.r ? P.write : P.read, 0.95);
            // Narrow card, held at the 11 px floor: units are abbreviated (126K/s, 1.2M/s). If the pair still does not fit and the
            // card is tall enough, read and write each take a line; otherwise the line is ellipsized.
            const shortR = shortRate(rTxt);
            const shortW = shortRate(wTxt);
            const shortCombo = `${shortR} ${shortW}`;
            if (g.measureText(shortCombo).width <= G.procW - 16 || pr.h < 48) {
              g.fillText(ellipsize(g, shortCombo, G.procW - 16), x + 8, cy + 14);
            } else {
              g.fillStyle = rgbCss(P.read, 0.95);
              g.fillText(ellipsize(g, shortR, G.procW - 16), x + 8, cy + 13);
              g.fillStyle = rgbCss(P.write, 0.95);
              g.fillText(ellipsize(g, shortW, G.procW - 16), x + 8, cy + 27);
            }
          }
        }
        g.globalAlpha = 1;
      }
      if (!procs.size) {
        g.textAlign = "center";
        g.font = `500 ${fsPx("sm")}px Inter, Segoe UI, sans-serif`;
        g.fillStyle = rgbCss(P.textDim, 0.8);
        g.fillText("Waiting for programs to read or write here…", W / 2, H / 2);
      }
      void now;
    };

    // ---------------- river draw ----------------
    // Ranked small multiples: one row per folder, reads up and writes down on one shared scale, one time axis.
    let riverHit: { idx: number; band: string | null; row: number } | null = null;
    // Type scale tokens (11 / 12 / 13 px) and the River's own top and foot.
    const RIVER_NAME = "600 12px Inter, Segoe UI, sans-serif";
    const RIVER_UI = "600 11px Inter, Segoe UI, sans-serif";
    const RIVER_NUM = "500 11px Cascadia Mono, Consolas, monospace";
    const RIVER_TITLE_Y = 16;
    const RIVER_SCALE_Y = 34;
    const RIVER_TOP = 48; // summary row top
    const RIVER_FOOT = 44; // folder rows stop this far above the bottom edge; axis labels sit inside it
    const RIVER_PAD = 3; // inside each row, above the top and below the bottom
    const nameOf = (p: string) => (p.startsWith("…") ? "other folders" : baseName(p) || p);
    const sumArr = (lists: (number | null)[][], n: number): (number | null)[] => {
      const out: (number | null)[] = [];
      for (let i = 0; i < n; i++) {
        let any = false;
        let acc = 0;
        for (const l of lists) {
          const v = l[i];
          if (v != null) {
            any = true;
            acc += v;
          }
        }
        out.push(any ? acc : null);
      }
      return out;
    };
    const bytesOf = (a: ArrayLike<number>, step: number) => {
      let t = 0;
      for (let i = 0; i < a.length; i++) if (Number.isFinite(a[i])) t += a[i] * step;
      return t;
    };
    const lastKnown = (arr: (number | null)[], from: number) => {
      for (let i = Math.min(from, arr.length - 1); i >= 0; i--) if (arr[i] != null) return arr[i];
      return null;
    };
    const clock = (sec: number, withSec: boolean) => {
      const d = new Date(sec * 1000);
      const hh = d.getHours().toString().padStart(2, "0");
      const mm = d.getMinutes().toString().padStart(2, "0");
      return withSec ? `${hh}:${mm}:${d.getSeconds().toString().padStart(2, "0")}` : `${hh}:${mm}`;
    };

    const drawRiver = (dt: number) => {
      const P = pal();
      const grow = growthRef.current;
      const nowS = Date.now() / 1000;
      const dark = P.additive;
      // Fills are solid. The light theme's write amber is deepened 15% so it keeps 3:1 against the panel.
      const writeCol: RGB = dark ? P.write : mixRGB(P.write, [0, 0, 0], 0.15);
      const fmtV = grow ? fmtBytes : fmtRate;
      const rowsBottom = H - RIVER_FOOT;

      // ---- header: the title, then the scale line that says how to read a row
      g.textBaseline = "middle";
      g.textAlign = "left";
      g.font = RIVER_UI;
      g.fillStyle = rgbCss(P.textDim, 0.95);
      const ctlEl = el.querySelector<HTMLElement>(".river-ctl");
      const ctlW = ctlEl ? ctlEl.offsetWidth + RIVER_LANE_GAP : 260;
      const titleTxt = ("Folders in " + (focus ? baseName(focus) : "This PC")).toUpperCase() + (grow ? " · RUNNING TOTAL OVER TIME" : " · SPEED OVER TIME");
      g.fillText(ellipsize(g, titleTxt, Math.max(40, W - 2 * RIVER_INSET - ctlW)), RIVER_INSET, RIVER_TITLE_Y);

      let s = river;
      if (!s && liveBuf.size > 0) {
        const span = scopeSpan(p.current.scope, p.current.since);
        const step = Math.max(1, Math.round(span / 200));
        const to = Math.floor(Date.now() / 1000);
        s = buildLiveSeries(to - span, to, step, 10);
      }
      if (!s || !s.series.length) {
        exportRef.current = () => null;
        g.textAlign = "center";
        g.font = `500 ${fsPx("base")}px Inter, Segoe UI, sans-serif`;
        g.fillStyle = rgbCss(P.textDim, 0.85);
        g.fillText(s ? "No reads or writes in this window yet." : "Listening for reads and writes…", W / 2, (RIVER_TOP + rowsBottom) / 2);
        riverHit = null;
        return;
      }
      const n = s.n;
      const step = s.step;
      const ranked = rankRows(s.series);
      const rows = ranked.map((se) => {
        const r = markGaps(se.r, s.from, step, nowS);
        const w = markGaps(se.w, s.from, step, nowS);
        return { se, r, w, tR: bytesOf(se.r, step), tW: bytesOf(se.w, step) };
      });
      // What is drawn: the rate, or the running total (growth) built from the same buckets.
      const shown = rows.map((x) => (grow ? { r: cumulate(x.r, step), w: cumulate(x.w, step) } : { r: x.r, w: x.w }));
      exportRef.current = () => ({
        headers: [
          "Bucket index",
          "Timestamp (UTC ISO)",
          "Elapsed (s)",
          "Scope",
          "Focus",
          "Metric mode",
          "Folder",
          grow ? "Cumulative read (B)" : "Read (B/s)",
          grow ? "Cumulative write (B)" : "Write (B/s)",
        ],
        rows: rows.flatMap((x, rowIdx) =>
          Array.from({ length: n }, (_, bi) => [
            bi,
            new Date((s.from + bi * step) * 1000).toISOString(),
            bi * step,
            p.current.scope,
            focus || "This PC",
            grow ? "growth (cumulative bytes)" : "speed (B/s)",
            x.se.p,
            csvCell(shown[rowIdx].r[bi]),
            csvCell(shown[rowIdx].w[bi]),
          ]),
        ),
      });
      const sumR = sumArr(rows.map((x) => x.r), n);
      const sumW = sumArr(rows.map((x) => x.w), n);
      const sumShown = grow ? { r: cumulate(sumR, step), w: cumulate(sumW, step) } : { r: sumR, w: sumW };
      const sumTR = rows.reduce((a, x) => a + x.tR, 0);
      const sumTW = rows.reduce((a, x) => a + x.tW, 0);

      // One scale for every folder row (eased so it glides), and a separate scale for the summary row.
      const target = sharedScale(shown.flatMap((x) => [x.r, x.w]));
      yScale = yScale ? yScale + (target - yScale) * (1 - Math.exp(-dt / 500)) : target;
      const scale = Math.max(1, yScale);
      const sumScale = sharedScale([sumShown.r, sumShown.w]);

      // Scale line: how to read a row, and the one scale every folder row shares.
      const scaleTxt = grow ? `Each row: running total, reads up, writes down, scale 0 to ${fmtV(scale)}` : `Each row: reads up, writes down, scale 0 to ${fmtV(scale)}`;
      g.textAlign = "left";
      g.font = RIVER_UI;
      g.fillStyle = rgbCss(P.textDim, 0.85);
      // The longest wording that fits beside the controls; the ellipsis only when even the shortest does not.
      const scaleAvail = Math.max(40, W - 2 * RIVER_INSET - ctlW);
      const scaleFull = `${scaleTxt}. All folders row: own scale, 0 to ${fmtV(sumScale)}.`;
      const scaleShort = [scaleFull, `${scaleTxt}.`, `Scale 0 to ${fmtV(scale)}`].find((s) => g.measureText(s).width <= scaleAvail);
      g.fillText(scaleShort ?? ellipsize(g, scaleFull, scaleAvail), RIVER_INSET, RIVER_SCALE_Y);

      // Lanes: label width from the text, value width from the widest value string.
      g.font = RIVER_NAME;
      let labelNeed = 0;
      for (const x of rows) labelNeed = Math.max(labelNeed, g.measureText(nameOf(x.se.p)).width);
      g.font = RIVER_NUM;
      for (const x of rows) labelNeed = Math.max(labelNeed, g.measureText(`read ${fmtBytes(x.tR)} · wrote ${fmtBytes(x.tW)}`).width);
      const labelW = Math.min(240, Math.max(120, Math.ceil(labelNeed)));
      const valueW = Math.ceil(g.measureText("↑ 999.9 MB/s").width);
      const L = lanes({ width: W, labelW, valueW });
      const plan = planRows({ top: RIVER_TOP, bottom: rowsBottom, wanted: rows.length });
      const rowBoxes = Array.from({ length: plan.rows }, (_, i) => rowBox(plan, i));
      const halfOf = (h: number) => Math.max(1, h / 2 - RIVER_PAD);
      const sumTop = RIVER_TOP;
      const sumH = RIVER_SUMMARY_H;
      const sumMid = sumTop + sumH / 2;

      // ---- hover: which row and which bucket the pointer is over (whole row width counts)
      riverHit = null;
      let hovIdx = -1;
      if (mouse && mouse.x >= L.label.x && mouse.x <= L.value.x + L.value.w && mouse.y >= sumTop && mouse.y <= plan.axisY + 4) {
        const idx = indexAt(Math.max(L.plot.x, Math.min(L.plot.x + L.plot.w, mouse.x)), n, L.plot);
        let row = -2;
        if (mouse.y < sumTop + sumH) row = -1;
        else if (mouse.y >= plan.rowsTop && mouse.y < plan.rowsEnd) row = Math.floor((mouse.y - plan.rowsTop) / plan.rowH);
        riverHit = { idx, row, band: row >= 0 ? rows[row]?.se.p ?? null : null };
        hovIdx = idx;
      }
      const hoverRow = riverHit ? riverHit.row : -2;

      // ---- summary row: thin, its own scale
      const sumHalf = halfOf(sumH);
      if (hoverRow === -1) {
        g.fillStyle = rgbCss(P.text, 0.06);
        g.fillRect(L.label.x, sumTop, L.value.x + L.value.w - L.label.x, sumH);
      }
      g.strokeStyle = rgbCss(P.edge, P.edgeAlpha * 2.5);
      g.lineWidth = 1;
      g.beginPath();
      g.moveTo(L.plot.x, sumMid + 0.5);
      g.lineTo(L.plot.x + L.plot.w, sumMid + 0.5);
      g.stroke();
      drawSeries(sumShown.r, sumShown.w, sumMid, sumHalf, sumScale, L.plot, n, P, grow, writeCol);
      // Summary text: name and total on the left, current rates on the right.
      g.textAlign = "left";
      g.font = RIVER_NAME;
      g.fillStyle = rgbCss(P.text, 0.95);
      g.fillText(ellipsize(g, "All folders", L.label.w), L.label.x, sumMid - 7);
      g.font = RIVER_NUM;
      g.fillStyle = rgbCss(P.textDim, 0.9);
      g.fillText(ellipsize(g, `read ${fmtBytes(sumTR)} · wrote ${fmtBytes(sumTW)}`, L.label.w), L.label.x, sumMid + 7);
      drawValues(sumShown, hovIdx, L, sumMid, n, P, fmtV);

      // Rule between the summary and the folder rows.
      g.strokeStyle = rgbCss(P.edge, P.edgeAlpha * 2.5);
      g.beginPath();
      g.moveTo(L.label.x, plan.rowsTop - RIVER_BLOCK_GAP / 2 + 0.5);
      g.lineTo(L.value.x + L.value.w, plan.rowsTop - RIVER_BLOCK_GAP / 2 + 0.5);
      g.stroke();

      // ---- folder rows
      rowBoxes.forEach((box, i) => {
        const x = rows[i];
        const selected = p.current.selected === x.se.p;
        if (i === hoverRow || selected) {
          g.fillStyle = selected ? rgbCss(P.accent, 0.12) : rgbCss(P.text, 0.06);
          g.fillRect(L.label.x, box.top, L.value.x + L.value.w - L.label.x, box.bottom - box.top);
        }
        // Hairline baseline: reads grow up from it, writes grow down.
        g.strokeStyle = rgbCss(P.edge, P.edgeAlpha * 2.5);
        g.lineWidth = 1;
        g.beginPath();
        g.moveTo(L.plot.x, box.mid + 0.5);
        g.lineTo(L.plot.x + L.plot.w, box.mid + 0.5);
        g.stroke();
        drawSeries(shown[i].r, shown[i].w, box.mid, halfOf(plan.rowH), scale, L.plot, n, P, grow, writeCol);
        // Label lane: name, then total read and written in the window.
        g.textAlign = "left";
        g.font = RIVER_NAME;
        g.fillStyle = rgbCss(selected ? P.accent : P.text, 0.95);
        g.fillText(ellipsize(g, nameOf(x.se.p), L.label.w), L.label.x, box.mid - 7);
        g.font = RIVER_NUM;
        g.fillStyle = rgbCss(P.textDim, 0.9);
        g.fillText(ellipsize(g, `read ${fmtBytes(x.tR)} · wrote ${fmtBytes(x.tW)}`, L.label.w), L.label.x, box.mid + 7);
        drawValues(shown[i], hovIdx, L, box.mid, n, P, fmtV);
      });

      // ---- one time axis, under the last row
      g.strokeStyle = rgbCss(P.edge, P.edgeAlpha * 2.5);
      g.beginPath();
      g.moveTo(L.plot.x, plan.axisY + 0.5);
      g.lineTo(L.plot.x + L.plot.w, plan.axisY + 0.5);
      g.stroke();
      const span = (n - 1) * step;
      const steps = [5, 10, 15, 30, 60, 120, 300, 600, 900, 1800, 3600, 7200, 10800, 21600];
      const every = steps.find((v) => span / v <= 7) ?? 21600;
      const firstT = Math.ceil(s.from / every) * every;
      g.font = RIVER_NUM;
      g.textAlign = "center";
      g.textBaseline = "middle";
      for (let t = firstT; t <= s.from + span; t += every) {
        const x = xForTime(t, s.from, step, n, L.plot);
        if (x < L.plot.x - 1 || x > L.plot.x + L.plot.w + 1) continue;
        g.strokeStyle = rgbCss(P.edge, P.edgeAlpha * 1.5);
        g.beginPath();
        g.moveTo(x + 0.5, plan.axisY);
        g.lineTo(x + 0.5, plan.axisY + 4);
        g.stroke();
        g.fillStyle = rgbCss(P.textDim, 0.85);
        g.fillText(clock(t, every < 60), x, plan.axisY + 14);
      }

      // ---- hover: cursor across every row at the hovered time, with its time on the axis
      if (riverHit) {
        const cx = xAt(hovIdx, n, L.plot);
        g.strokeStyle = rgbCss(P.text, 0.45);
        g.lineWidth = 1;
        g.setLineDash([3, 3]);
        g.beginPath();
        g.moveTo(cx + 0.5, sumTop);
        g.lineTo(cx + 0.5, plan.axisY);
        g.stroke();
        g.setLineDash([]);
        const tAtHover = s.from + hovIdx * step;
        const label = clock(tAtHover, step < 60);
        g.font = RIVER_NUM;
        const tw = g.measureText(label).width + RIVER_LANE_GAP;
        const tx = Math.max(L.plot.x, Math.min(L.plot.x + L.plot.w - tw, cx - tw / 2));
        roundRect(g, tx, plan.axisY + 6, tw, 16, 4);
        g.fillStyle = dark ? "rgba(10,16,28,0.94)" : "rgba(255,255,255,0.97)";
        g.fill();
        g.fillStyle = rgbCss(P.text, 0.95);
        g.textAlign = "center";
        g.fillText(label, tx + tw / 2, plan.axisY + 14);
      }
    };

    // Filled areas (or lines in growth mode): reads above the baseline, writes below, gaps break the shape.
    const drawSeries = (rd: (number | null)[], wr: (number | null)[], mid: number, halfH: number, scale: number, plot: { x: number; w: number }, n: number, P: Palette, grow: boolean, writeCol: RGB) => {
      const fillArea = (arr: (number | null)[], sgn: -1 | 1, col: RGB) => {
        for (const run of runs(arr)) {
          if (grow) {
            g.strokeStyle = rgbCss(col, 1);
            g.lineWidth = 1.5;
            g.beginPath();
            for (let i = run.from; i <= run.to; i++) {
              const x = xAt(i, n, plot);
              const y = mid + sgn * heightOf(arr[i] ?? 0, scale, halfH);
              if (i === run.from) g.moveTo(x, y);
              else g.lineTo(x, y);
            }
            if (run.from === run.to) {
              const sp = bucketSpan(run.from, n, plot);
              const y = mid + sgn * heightOf(arr[run.from] ?? 0, scale, halfH);
              g.moveTo(sp.x0, y);
              g.lineTo(sp.x1, y);
            }
            g.stroke();
            continue;
          }
          g.fillStyle = rgbCss(col, 1);
          g.beginPath();
          if (run.from === run.to) {
            const sp = bucketSpan(run.from, n, plot);
            const h = heightOf(arr[run.from] ?? 0, scale, halfH);
            g.rect(sp.x0, sgn < 0 ? mid - h : mid, sp.x1 - sp.x0, h);
          } else {
            g.moveTo(xAt(run.from, n, plot), mid);
            for (let i = run.from; i <= run.to; i++) g.lineTo(xAt(i, n, plot), mid + sgn * heightOf(arr[i] ?? 0, scale, halfH));
            g.lineTo(xAt(run.to, n, plot), mid);
          }
          g.closePath();
          g.fill();
        }
      };
      fillArea(rd, -1, P.read);
      fillArea(wr, 1, writeCol);
    };

    // Value lane: the rate (or running total) at the hovered bucket, else the latest one that has a value.
    const drawValues = (sh: { r: (number | null)[]; w: (number | null)[] }, hovIdx: number, L: RiverLanes, mid: number, n: number, P: Palette, fmtV: (v: number) => string) => {
      const pick = (arr: (number | null)[]) => (hovIdx >= 0 ? arr[hovIdx] ?? null : lastKnown(arr, n - 1));
      const rv = pick(sh.r);
      const wv = pick(sh.w);
      g.textAlign = "right";
      g.textBaseline = "middle";
      g.font = RIVER_NUM;
      const xr = L.value.x + L.value.w;
      g.fillStyle = rgbCss(P.read, 0.95);
      g.fillText(rv == null ? "—" : `↑ ${fmtV(rv)}`, xr, mid - 7);
      g.fillStyle = rgbCss(P.additive ? P.write : mixRGB(P.write, [0, 0, 0], 0.15), 0.95);
      g.fillText(wv == null ? "—" : `↓ ${fmtV(wv)}`, xr, mid + 7);
    };

    // ---------------- loop ----------------
    let raf = 0;
    let last = performance.now();
    let lastMode = p.current.mode;
    let lastScope = p.current.scope;
    const loop = (now: number) => {
      raf = requestAnimationFrame(loop);
      const dt = Math.min(100, now - last);
      last = now;
      if (p.current.focus !== focus) {
        focus = p.current.focus;
        resetForFocus();
        lastFetch = -1e9;
        sparkAt = 0;
        spark = new Map();
      }
      if (p.current.mode !== lastMode) {
        lastMode = p.current.mode;
        lastFetch = -1e9;
        parts.length = 0;
      }
      g.setTransform(dpr, 0, 0, dpr, 0, 0);
      g.clearRect(0, 0, W, H);
      if (p.current.mode === "routes") {
        if (p.current.scope !== lastScope) {
          lastScope = p.current.scope;
          sparkAt = 0;
        }
        if (now - sparkAt > 3000) void fetchSpark();
        updateRoutes(now, dt);
        exportRef.current = () => {
          const edgeRows = [...edges.values()].filter((e) => e.r + e.w + e.hR + e.hW > 0);
          const list = edgeRows.length
            ? edgeRows.map((e) => ["routes", p.current.scope, focus || "This PC", e.f, e.p, csvCell(e.r), csvCell(e.w), csvCell(e.hR), csvCell(e.hW)])
            : [...folders.values()]
                .filter((f) => f.hr + f.hw + f.node.rb + f.node.wb > 0)
                .map((f) => ["routes", p.current.scope, focus || "This PC", f.node.p, "(all programs)", csvCell(f.hr), csvCell(f.hw), csvCell(f.node.rb), csvCell(f.node.wb)]);
          return {
            headers: ["Mode", "Scope", "Focus", "Folder", "Process", "Read (B/s)", "Write (B/s)", "Window read (B)", "Window write (B)"],
            rows: list,
          };
        };
        drawRoutes(now);
      } else {
        const span = scopeSpan(p.current.scope, p.current.since);
        const every = span <= 300 ? 1000 : span <= 3600 ? 4000 : 10000;
        if (p.current.scope !== lastScope) {
          lastScope = p.current.scope;
          lastFetch = -1e9;
          river = null;
            }
        if (now - lastFetch > every) void fetchRiver();
        drawRiver(dt);
      }
    };
    raf = requestAnimationFrame(loop);
    const refetch = () => {
      yScale = 0;
    };
    (window as unknown as { __riverRefetch?: () => void }).__riverRefetch = refetch;

    // ---------------- input ----------------
    const local = (e: MouseEvent) => {
      const r = cv.getBoundingClientRect();
      return { x: e.clientX - r.left, y: e.clientY - r.top };
    };
    const nodeForBand = (path: string): FNode | null => {
      if (path.startsWith("…")) return null;
      return root?.c?.find((c) => c.p === path) ?? { p: path, n: baseName(path) || path, f: false, a: 0, hr: 0, hw: 0, rb: 0, wb: 0, ro: 0, wo: 0, dl: 0, rn: 0, lt: 0, pr: [] };
    };
    const onMove = (e: MouseEvent) => {
      const m = local(e);
      mouse = m;
      if (p.current.mode === "routes") {
        hover = hitRoutes(m.x, m.y);
        if (hover?.kind === "folder") {
          const f = folders.get(hover.key);
          p.current.onHover(f ? f.node : null, e.clientX, e.clientY);
        } else p.current.onHover(null, 0, 0);
        cv.style.cursor = hover ? "pointer" : "default";
      } else {
        const hn = riverHit?.band ? nodeForBand(riverHit.band) : null;
        if (hn) p.current.onHover(hn, e.clientX, e.clientY);
        else p.current.onHover(null, 0, 0);
        cv.style.cursor = hn ? "pointer" : "default";
      }
    };
    const onLeave = () => {
      mouse = null;
      hover = null;
      p.current.onHover(null, 0, 0);
    };
    const onClick = (e: MouseEvent) => {
      const m = local(e);
      if (p.current.mode === "routes") {
        const h = hitRoutes(m.x, m.y);
        if (h?.kind === "folder") p.current.onSelect(folders.get(h.key)?.node ?? null);
        else if (h?.kind === "proc") p.current.onProc(h.key);
        else p.current.onSelect(null);
      } else if (riverHit?.band) {
        const n = nodeForBand(riverHit.band);
        if (n) p.current.onSelect(n);
      } else if (riverHit?.row === -1) {
        p.current.onSelect(null);
      }
    };
    const onDbl = (e: MouseEvent) => {
      const m = local(e);
      if (p.current.mode !== "routes") {
        const n = riverHit?.band ? nodeForBand(riverHit.band) : null;
        if (n) (n.f ? p.current.onOpen : p.current.onActivate)(n);
        else if (!riverHit || riverHit.row === -2) p.current.onUp();
        return;
      }
      const h = hitRoutes(m.x, m.y);
      if (h?.kind === "folder") {
        const n = folders.get(h.key)?.node;
        if (n) (n.f ? p.current.onOpen : p.current.onActivate)(n);
      } else if (!h) p.current.onUp();
    };
    const onCtx = (e: MouseEvent) => {
      e.preventDefault();
      const m = local(e);
      let n: FNode | null = null;
      if (p.current.mode === "routes") {
        const h = hitRoutes(m.x, m.y);
        if (h?.kind === "folder") n = folders.get(h.key)?.node ?? null;
      } else if (riverHit?.band) n = nodeForBand(riverHit.band);
      if (n) p.current.onContext(n, e.clientX, e.clientY);
      else p.current.onEmptyContext(e.clientX, e.clientY);
    };
    cv.addEventListener("mousemove", onMove);
    cv.addEventListener("mouseleave", onLeave);
    cv.addEventListener("click", onClick);
    cv.addEventListener("dblclick", onDbl);
    cv.addEventListener("contextmenu", onCtx);
    return () => {
      cancelled = true;
      cancelAnimationFrame(raf);
      const win = window as unknown as { __riverRefetch?: () => void };
      if (win.__riverRefetch === refetch) delete win.__riverRefetch;
      ro.disconnect();
      unsub();
      unsubFeed();
      cv.removeEventListener("mousemove", onMove);
      cv.removeEventListener("mouseleave", onLeave);
      cv.removeEventListener("click", onClick);
      cv.removeEventListener("dblclick", onDbl);
      cv.removeEventListener("contextmenu", onCtx);
    };
  }, []);

  return (
    <div ref={host} className="map-host flow-host">
      <canvas ref={cvRef} role="img" aria-label={props.mode === "routes" ? "Where data is moving: folders and programs" : "Reads and writes per folder over time"} />
      <div className="river-ctl">
        {props.mode === "river" && riverInfo && <span className="river-info">{riverInfo}</span>}
        {props.mode === "river" && (
          <div className="seg small" role="group" aria-label="River mode">
            {(
              [
                [false, "Speed"],
                [true, "Growth"],
              ] as const
            ).map(([v, l]) => (
              <button
                key={l}
                className={growth === v ? "on" : ""}
                title={v ? "Running totals: how much each folder has built up over the window" : "Read and write speed over the window"}
                onClick={() => {
                  setGrowth(v);
                  try {
                    localStorage.setItem("mapio.river.growth", v ? "1" : "0");
                  } catch {
                    /* ignore */
                  }
                  (window as unknown as { __riverRefetch?: () => void }).__riverRefetch?.();
                }}
              >
                {l}
              </button>
            ))}
          </div>
        )}
        <ChartExport
          title={props.mode === "river" ? "River: reads and writes per folder over time" : "Where data is moving: folders and programs"}
          formats={["png"]}
          rows={() => exportRef.current()}
        />
      </div>
    </div>
  );
}
