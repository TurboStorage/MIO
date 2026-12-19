import { fsPx } from "../uiTokens";
import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { Application, BlurFilter, Container, Graphics, Text, TextStyle } from "pixi.js";
import "pixi.js/unsafe-eval"; // tauri CSP blocks eval; this swaps in pre-built shader/uniform code
import { hierarchy, partition, type HierarchyNode } from "d3-hierarchy";
import type { FeedEv, FNode } from "../types";
import { DARK, LIGHT, fmtBytes, fmtRate, heatColor, heatLevel, mixRGB, rgbNum, type Palette } from "../format";
import { pathContains } from "../drivePick";
import { isUnresolvedProgram, programLabel, unresolvedNodeLabel } from "./charts/viz/flow/shared";
import { floorTopLevel, mapTreemap } from "./treemapLayout";

export type Layout = "treemap" | "sunburst";

export interface MapProps {
  layout: Layout;
  theme: "dark" | "light";
  reducedMotion: boolean;
  focus: string;
  selected: string | null;
  subscribe: (cb: (root: FNode | null) => void) => () => void;
  subscribeFeed?: (cb: (evs: FeedEv[]) => void) => () => void;
  onProc?: (name: string) => void;
  onHover: (n: FNode | null, x: number, y: number) => void;
  onSelect: (n: FNode | null) => void;
  onActivate: (n: FNode) => void;
  onOpen: (n: FNode) => void;
  onContext: (n: FNode, x: number, y: number) => void;
  onUp: () => void;
  onEmptyContext: (x: number, y: number) => void;
  onTiles: (tiles: FNode[]) => void;
}

interface Rect {
  x: number;
  y: number;
  w: number;
  h: number;
}

interface Tile {
  key: string;
  node: FNode;
  depth: number;
  header: boolean;
  t: Rect; // target
  c: Rect; // current
  ta0: number;
  ta1: number;
  tr0: number;
  tr1: number;
  a0: number;
  a1: number;
  r0: number;
  r1: number;
  hr: number;
  hw: number;
  alpha: number;
  talpha: number;
  lastHeat: number;
  subAt: number;
  /** (time, total bytes) samples for the "+X last minute" badge */
  hist: [number, number][];
}

interface Pulse {
  key: string;
  start: number;
  color: number;
}

/** Height kept clear under the treemap for the FLOW dock lane (dock is 32 px, 8 px inset, 8 px gap). */
const MAP_DOCK_LANE = 48;
const TAU = Math.PI * 2;

export default function MapView(props: MapProps) {
  const host = useRef<HTMLDivElement>(null);
  const p = useRef(props);
  p.current = props;
  const [dockProcs, setDockProcs] = useState<{ name: string; r: number; w: number }[]>([]);
  // The FLOW dock shows only the programs that fit its one lane; the rest sit behind a "+N more" pill (no cut pill).
  const [dockFit, setDockFit] = useState(Infinity);
  const [dockMore, setDockMore] = useState(false);
  const dockRef = useRef<HTMLDivElement>(null);
  const measureRef = useRef<HTMLDivElement>(null);
  const procAnchorsRef = useRef(new Map<string, { x: number; y: number }>());

  // Shared mutable scene state (kept out of React to render at 60 fps).
  const scene = useRef({
    tiles: new Map<string, Tile>(),
    root: null as FNode | null,
    rootValue: 0,
    pulses: [] as Pulse[],
    flowEdges: new Map<string, { tileKey: string; proc: string; r: number; w: number }>(),
    flowParticles: [] as { tileKey: string; proc: string; t: number; dir: 1 | -1; speed: number; size: number }[],
    hover: null as string | null,
    W: 0,
    H: 0,
    pendingFrom: null as null | { from: string; to: string; origin: Rect | null },
    lastFocus: props.focus,
    relayout: () => {},
    updateTheme: () => {},
    tilesReported: 0,
  });

  // Focus change: remember the clicked tile's rect so the new level can grow out of it.
  useEffect(() => {
    const s = scene.current;
    if (s.lastFocus === props.focus) return;
    const t = s.tiles.get(props.focus);
    s.pendingFrom = { from: s.lastFocus, to: props.focus, origin: t ? { ...t.c } : null };
    s.lastFocus = props.focus;
  }, [props.focus]);

  useEffect(() => {
    scene.current.relayout();
  }, [props.layout]);

  useEffect(() => {
    scene.current.updateTheme();
  }, [props.theme]);

  useEffect(() => {
    const el = host.current!;
    const s = scene.current;
    let disposed = false;
    const app = new Application();
    const base = new Graphics();
    const glow = new Graphics();
    const overlay = new Graphics();
    const labels = new Container();
    const texts = new Map<string, { name: Text; sub: Text; used: boolean; at: number }>();
    let unsub: (() => void) | null = null;
    let unsubFeed: (() => void) | null = null;
    let dockTimer: number | undefined;

    const pal = (): Palette => (p.current.theme === "light" ? LIGHT : DARK);
    // Label halo: the panel background of the theme, so label text keeps 4.5:1 or better against it (WCAG; measured 8:1 and up for both label colours).
    const halo = (): [number, number, number] => (p.current.theme === "light" ? [240, 244, 250] : [11, 13, 20]);
    const nameStyle = () =>
      new TextStyle({ fontFamily: "Segoe UI Variable Text, Segoe UI, Inter, system-ui, sans-serif", fontSize: fsPx("sm"), fontWeight: "600", fill: rgbNum(pal().text), stroke: { color: rgbNum(halo()), width: 1.5, join: "round" } });
    const subStyle = () =>
      new TextStyle({ fontFamily: "Cascadia Mono, JetBrains Mono, Consolas, monospace", fontSize: fsPx("xs"), fill: rgbNum(pal().textDim), stroke: { color: rgbNum(halo()), width: 1.5, join: "round" } });

    s.updateTheme = () => {
      for (const v of texts.values()) {
        v.name.style = nameStyle();
        v.sub.style = subStyle();
      }
      glow.blendMode = pal().additive ? "add" : "normal";
    };

    const safeHeight = (h: number) => Math.max(40, h - MAP_DOCK_LANE);

    function layoutTargets() {
      const root = s.root;
      const W = s.W;
      const H = s.H;
      const safeH = safeHeight(H);
      const seen = new Set<string>();
      const pend = s.pendingFrom;
      if (root && W > 0 && H > 0) {
        const h = hierarchy<FNode>(root, (d) => (d.c && d.c.length ? d.c : undefined))
          .sum((d) => (d.c && d.c.length ? 0 : Math.max(d.a, 0)));
        // At This PC every drive gets a readable share of the map, even one that moved little data:
        // a quiet drive is scaled up to a floor instead of shrinking to a sliver.
        if (root.p === "" && h.children && h.children.length > 1) floorTopLevel(h);
        h.sort((a, b) => (b.value ?? 0) - (a.value ?? 0));
        s.rootValue = h.value ?? 0;
        if ((h.value ?? 0) > 0) {
          if (p.current.layout === "treemap") {
            const lay = mapTreemap<FNode>(W, safeH)(h);
            lay.each((d) => {
              if (d.depth === 0 || d.depth > 3) return;
              const r = { x: d.x0, y: d.y0, w: d.x1 - d.x0, h: d.y1 - d.y0 };
              if (r.w < 0.5 || r.h < 0.5) return;
              upsert(d, r, 0, 0, 0, 0);
              seen.add(d.data.p);
            });
          } else {
            const R = Math.max(40, Math.min(W, safeH) / 2 - 14);
            const inner = R * 0.24;
            const levels = Math.min(3, Math.max(1, h.height));
            const lay = partition<FNode>().size([TAU, h.height + 1])(h);
            lay.each((d) => {
              if (d.depth === 0 || d.depth > 3) return;
              const r0 = inner + ((d.depth - 1) / levels) * (R - inner);
              const r1 = inner + (d.depth / levels) * (R - inner);
              if (d.x1 - d.x0 < 0.002) return;
              upsert(d, { x: 0, y: 0, w: 0, h: 0 }, d.x0, d.x1, r0, r1);
              seen.add(d.data.p);
            });
          }
        }
      }
      const switched = !!(pend && root && root.p === pend.to);
      for (const [k, t] of s.tiles) {
        if (seen.has(k)) continue;
        // On a level change the old level goes at once; otherwise tiles fade out.
        if (switched) s.tiles.delete(k);
        else t.talpha = 0;
      }
      if (switched) s.pendingFrom = null;
      // Report top-level tiles for the accessible list (throttled by caller frequency).
      if (performance.now() - s.tilesReported > 500) {
        s.tilesReported = performance.now();
        p.current.onTiles(root?.c ?? []);
      }

      function upsert(d: HierarchyNode<FNode>, r: Rect, a0: number, a1: number, r0: number, r1: number) {
        const key = d.data.p;
        let t = s.tiles.get(key);
        const heat = d.data.hr + d.data.hw;
        if (!t) {
          let start: Rect = { ...r };
          let alpha = 0;
          if (pend && root && root.p === pend.to && pend.origin && s.W > 0) {
            // Drill-in: grow from the clicked tile.
            const o = pend.origin;
            start = { x: o.x + (r.x / W) * o.w, y: o.y + (r.y / safeH) * o.h, w: (r.w / W) * o.w, h: (r.h / safeH) * o.h };
            alpha = 0.4;
          } else if (pend && root && root.p === pend.to) {
            // Zoom-out: start enlarged around the centre.
            const cx = W / 2;
            const cy = safeH / 2;
            start = { x: cx + (r.x - cx) * 1.6, y: cy + (r.y - cy) * 1.6, w: r.w * 1.6, h: r.h * 1.6 };
          } else if (d.parent && d.parent.depth > 0) {
            const par = s.tiles.get(d.parent.data.p);
            if (par) start = { x: par.c.x + par.c.w / 2, y: par.c.y + par.c.h / 2, w: 0, h: 0 };
          }
          t = {
            key,
            node: d.data,
            depth: d.depth,
            header: !!d.children,
            t: r,
            c: start,
            ta0: a0,
            ta1: a1,
            tr0: r0,
            tr1: r1,
            a0: a0,
            a1: a0,
            r0: r0,
            r1: r0,
            hr: 0,
            hw: 0,
            alpha,
            talpha: 1,
            lastHeat: heat,
            subAt: 0,
            hist: [],
          };
          s.tiles.set(key, t);
        } else {
          if (heat > t.lastHeat * 2.2 && heatLevel(heat) > 0.3 && !p.current.reducedMotion) {
            s.pulses.push({ key, start: performance.now(), color: rgbNum(heatColor(pal(), d.data.hw / Math.max(1, heat), heat)) });
            if (s.pulses.length > 60) s.pulses.shift();
          }
          t.lastHeat = heat;
          t.node = d.data;
          t.depth = d.depth;
          t.header = !!d.children;
          t.t = r;
          t.ta0 = a0;
          t.ta1 = a1;
          t.tr0 = r0;
          t.tr1 = r1;
          t.talpha = 1;
        }
      }
    }
    s.relayout = layoutTargets;

    function hit(x: number, y: number): Tile | null {
      let best: Tile | null = null;
      if (p.current.layout === "treemap") {
        for (const t of s.tiles.values()) {
          if (t.talpha < 1) continue;
          const r = t.t;
          if (x >= r.x && x <= r.x + r.w && y >= r.y && y <= r.y + r.h) {
            if (!best || t.depth > best.depth) best = t;
          }
        }
      } else {
        const cx = s.W / 2;
        const cy = safeHeight(s.H) / 2;
        const dx = x - cx;
        const dy = y - cy;
        const r = Math.hypot(dx, dy);
        let a = Math.atan2(dy, dx) + Math.PI / 2;
        if (a < 0) a += TAU;
        for (const t of s.tiles.values()) {
          if (t.talpha < 1) continue;
          if (r >= t.tr0 && r <= t.tr1 && a >= t.ta0 && a <= t.ta1) best = t;
        }
      }
      return best;
    }

    function truncate(str: string, px: number, cw: number) {
      const max = Math.floor(px / cw);
      if (max <= 1) return "";
      return str.length > max ? str.slice(0, Math.max(1, max - 1)) + "…" : str;
    }

    function draw(dtMs: number) {
      const P = pal();
      const rm = p.current.reducedMotion;
      const k = rm ? 1 : 1 - Math.exp(-dtMs / 45);
      const kh = rm ? 1 : 1 - Math.exp(-dtMs / 140);
      const ka = rm ? 1 : 1 - Math.exp(-dtMs / 110);
      base.clear();
      glow.clear();
      overlay.clear();
      for (const v of texts.values()) v.used = false;
      const now = performance.now();
      const isTree = p.current.layout === "treemap";
      const cx = s.W / 2;
      const cy = safeHeight(s.H) / 2;
      const sel = p.current.selected;

      const dead: string[] = [];
      // Two passes so nested tiles draw over their folder.
      for (let pass = 1; pass <= 3; pass++) {
        for (const t of s.tiles.values()) {
          if (t.depth !== pass) continue;
          t.c.x += (t.t.x - t.c.x) * k;
          t.c.y += (t.t.y - t.c.y) * k;
          t.c.w += (t.t.w - t.c.w) * k;
          t.c.h += (t.t.h - t.c.h) * k;
          t.a0 += (t.ta0 - t.a0) * k;
          t.a1 += (t.ta1 - t.a1) * k;
          t.r0 += (t.tr0 - t.r0) * k;
          t.r1 += (t.tr1 - t.r1) * k;
          t.hr += (t.node.hr - t.hr) * kh;
          t.hw += (t.node.hw - t.hw) * kh;
          t.alpha += (t.talpha - t.alpha) * ka;
          if (t.talpha === 0 && t.alpha < 0.02) {
            dead.push(t.key);
            continue;
          }
          const heat = t.hr + t.hw;
          const lvl = heatLevel(heat);
          const wf = heat > 0 ? t.hw / heat : t.node.wb + t.node.rb > 0 ? t.node.wb / (t.node.wb + t.node.rb) : 0.5;
          const hue = heatColor(P, wf, heat);
          const folderBody = t.header && isTree;
          const fillC = lvl > 0 ? mixRGB(P.idle, hue, Math.min(1, 0.25 + lvl * 0.9)) : mixRGB(P.idle, hue, 0.12);
          const fillA = (folderBody ? 0.3 : 1) * (P.idleAlpha + (lvl > 0 ? 0.1 + lvl * 0.5 : 0.03)) * t.alpha;
          const rimA = lvl > 0.05 ? Math.min(0.95, 0.25 + lvl) * t.alpha : 0;
          const isSel = sel === t.key;
          const isHover = s.hover === t.key;

          if (isTree) {
            const { x, y, w, h } = t.c;
            if (w < 0.5 || h < 0.5) continue;
            const rad = Math.min(8, w / 4, h / 4);
            base.roundRect(x, y, w, h, rad).fill({ color: rgbNum(fillC), alpha: fillA });
            // Crystal facet: soft highlight on the upper part of the tile.
            if (h > 10 && w > 10) base.roundRect(x + 1, y + 1, w - 2, Math.min(h * 0.42, 40), Math.max(0, rad - 1)).fill({ color: 0xffffff, alpha: (P.additive ? 0.035 : 0.12) * t.alpha });
            base.roundRect(x + 0.5, y + 0.5, w - 1, h - 1, rad).stroke({ width: 1, color: rgbNum(P.edge), alpha: P.edgeAlpha * t.alpha * (folderBody ? 1.3 : 1) });
            if (rimA > 0 && !folderBody) base.roundRect(x + 1, y + 1, w - 2, h - 2, rad).stroke({ width: 1.2, color: rgbNum(mixRGB(hue, [255, 255, 255], 0.35)), alpha: rimA });
            if (lvl > 0.28 && !folderBody) {
              glow.roundRect(x - 2, y - 2, w + 4, h + 4, rad + 2).fill({ color: rgbNum(hue), alpha: Math.min(0.9, (lvl - 0.28) * 1.4) * t.alpha * (P.additive ? 0.75 : 0.35) });
            }
            if (isSel || isHover) {
              overlay.roundRect(x + 1, y + 1, w - 2, h - 2, rad).stroke({ width: isSel ? 2 : 1.25, color: rgbNum(isSel ? P.accent : P.text), alpha: isSel ? 0.95 : 0.55 });
            }
            // Labels
            const showName = folderBody ? w > 46 : w > 46 && h > 18;
            if (showName && t.alpha > 0.3) {
              let lab = texts.get(t.key);
              if (!lab) {
                lab = { name: new Text({ text: "", style: nameStyle(), resolution: window.devicePixelRatio || 1 }), sub: new Text({ text: "", style: subStyle(), resolution: window.devicePixelRatio || 1 }), used: true, at: 0 };
                labels.addChild(lab.name, lab.sub);
                texts.set(t.key, lab);
              }
              lab.used = true;
              const nm = truncate(unresolvedNodeLabel(t.node.n, t.node.p), w - 12, 6.9);
              if (lab.name.text !== nm) lab.name.text = nm;
              lab.name.position.set(x + 7, y + 5);
              lab.name.alpha = t.alpha;
              const showSub = !folderBody && h > 36 && w > 84;
              lab.sub.visible = showSub || (folderBody && w > 170);
              if (lab.sub.visible && (now - t.subAt > 300 || lab.sub.width > (folderBody ? w * 0.52 : w - 12))) {
                t.subAt = now;
                // Total for the window, what moved in the last minute, and speed now.
                const tot = t.node.rb + t.node.wb;
                const wall = Date.now();
                t.hist.push([wall, tot]);
                while (t.hist.length > 2 && wall - t.hist[1][0] > 60000) t.hist.shift();
                const grew = t.hist.length > 1 ? tot - t.hist[0][1] : 0;
                const parts = [tot > 0 ? fmtBytes(tot) : ""];
                if (grew > 4096) parts.push(`+${fmtBytes(grew)} last min`);
                if (heat > 512) parts.push(`↓${fmtRate(t.hr)} ↑${fmtRate(t.hw)}`);
                const txt = parts.filter(Boolean).join("  ·  ");
                const maxSubW = folderBody ? Math.max(40, w - lab.name.width - 20) : w - 14;
                const tr = truncate(txt, maxSubW, 6.8);
                if (lab.sub.text !== tr) lab.sub.text = tr;
              }
              // A folder header sub-line sits beside its name: hide it when there is no room left after the name (no 40 px floor that lets it overlap).
              if (lab.sub.visible && lab.sub.width > (folderBody ? w - lab.name.width - 18 : w - 12)) {
                lab.sub.visible = false;
              }
              if (folderBody) lab.sub.position.set(x + w - 7 - lab.sub.width, y + 5);
              else lab.sub.position.set(x + 7, y + 22);
              lab.sub.alpha = t.alpha * 0.95;
            }
          } else {
            const pad = 0.004;
            const s0 = t.a0 + pad - Math.PI / 2;
            const s1 = t.a1 - pad - Math.PI / 2;
            if (s1 <= s0 || t.r1 - t.r0 < 1) continue;
            const r0 = t.r0 + 1;
            const r1 = t.r1 - 1;
            const arc = (g: Graphics, a: number, b: number, i: number, o: number) =>
              g.moveTo(cx + o * Math.cos(a), cy + o * Math.sin(a)).arc(cx, cy, o, a, b).lineTo(cx + i * Math.cos(b), cy + i * Math.sin(b)).arc(cx, cy, i, b, a, true).closePath();
            arc(base, s0, s1, r0, r1).fill({ color: rgbNum(fillC), alpha: (P.idleAlpha + (lvl > 0 ? 0.12 + lvl * 0.6 : 0.03)) * t.alpha });
            if (rimA > 0) arc(base, s0, s1, r0 + 1, r1 - 1).stroke({ width: 1.2, color: rgbNum(mixRGB(hue, [255, 255, 255], 0.35)), alpha: rimA });
            arc(base, s0, s1, r0, r1).stroke({ width: 1, color: rgbNum(P.edge), alpha: P.edgeAlpha * t.alpha });
            if (lvl > 0.28) arc(glow, s0, s1, r0, r1).fill({ color: rgbNum(hue), alpha: Math.min(0.9, (lvl - 0.28) * 1.4) * t.alpha * (P.additive ? 0.75 : 0.35) });
            if (isSel || isHover) arc(overlay, s0, s1, r0, r1).stroke({ width: isSel ? 2 : 1.25, color: rgbNum(isSel ? P.accent : P.text), alpha: isSel ? 0.95 : 0.55 });
            const mid = (s0 + s1) / 2;
            const rm2 = (r0 + r1) / 2;
            const arcLen = (s1 - s0) * rm2;
            if (arcLen > 50 && r1 - r0 > 16 && t.alpha > 0.3 && !t.node.o) {
              let lab = texts.get(t.key);
              if (!lab) {
                lab = { name: new Text({ text: "", style: nameStyle(), resolution: window.devicePixelRatio || 1 }), sub: new Text({ text: "", style: subStyle(), resolution: window.devicePixelRatio || 1 }), used: true, at: 0 };
                labels.addChild(lab.name, lab.sub);
                texts.set(t.key, lab);
              }
              lab.used = true;
              const nm = truncate(unresolvedNodeLabel(t.node.n, t.node.p), Math.min(arcLen, (r1 - r0) * 2.2) - 6, 6.9);
              if (lab.name.text !== nm) lab.name.text = nm;
              lab.name.position.set(cx + rm2 * Math.cos(mid) - lab.name.width / 2, cy + rm2 * Math.sin(mid) - 8);
              lab.name.alpha = t.alpha;
              lab.sub.visible = false;
            }
          }
        }
      }
      for (const d of dead) s.tiles.delete(d);

      // Centre label for rings view
      if (!isTree && s.root) {
        let lab = texts.get("__centre");
        if (!lab) {
          lab = { name: new Text({ text: "", style: nameStyle(), resolution: window.devicePixelRatio || 1 }), sub: new Text({ text: "", style: subStyle(), resolution: window.devicePixelRatio || 1 }), used: true, at: 0 };
          labels.addChild(lab.name, lab.sub);
          texts.set("__centre", lab);
        }
        lab.used = true;
        const nm = truncate(unresolvedNodeLabel(s.root.n, s.root.p), 140, 6.9);
        if (lab.name.text !== nm) lab.name.text = nm;
        lab.name.position.set(cx - lab.name.width / 2, cy - 16);
        lab.sub.visible = true;
        if (now - lab.at > 300) {
          lab.at = now;
          lab.sub.text = `↓${fmtRate(s.root.hr)}  ↑${fmtRate(s.root.hw)}`;
        }
        lab.sub.position.set(cx - lab.sub.width / 2, cy + 4);
      }

      // Pulses
      s.pulses = s.pulses.filter((pl) => {
        const e = (now - pl.start) / 700;
        if (e >= 1) return false;
        const t = s.tiles.get(pl.key);
        if (!t || !isTree) return false;
        const g = 2 + e * 9;
        overlay.roundRect(t.c.x - g, t.c.y - g, t.c.w + g * 2, t.c.h + g * 2, 10 + g).stroke({ width: 2 * (1 - e) + 0.5, color: pl.color, alpha: (1 - e) * 0.75 });
        return true;
      });

      // Routes-style live flow streams & particles between active tiles and active-programs dock
      const decay = Math.pow(0.45, Math.min(0.1, dtMs / 1000));
      for (const [ek, ev] of s.flowEdges) {
        ev.r *= decay;
        ev.w *= decay;
        if (ev.r + ev.w < 50) s.flowEdges.delete(ek);
      }
      // Seed subtle flow from active frame tiles even between feed events
      for (const t of s.tiles.values()) {
        if (t.talpha < 0.5 || t.node.o || t.alpha < 0.2) continue;
        const rate = t.hr + t.hw;
        if (rate < 1024 || !t.node.pr?.length) continue;
        const topP = t.node.pr[0][0];
        const ek = `${t.key}\0${topP}`;
        const cur = s.flowEdges.get(ek) ?? { tileKey: t.key, proc: topP, r: 0, w: 0 };
        cur.r = Math.max(cur.r, t.hr);
        cur.w = Math.max(cur.w, t.hw);
        s.flowEdges.set(ek, cur);
      }

      const tileCenter = (t: Tile): [number, number] | null => {
        if (isTree) {
          if (t.c.w < 4 || t.c.h < 4) return null;
          return [t.c.x + t.c.w / 2, t.c.y + t.c.h / 2];
        }
        const mid = (t.a0 + t.a1) / 2 - Math.PI / 2;
        const rm2 = (t.r0 + t.r1) / 2;
        return [cx + rm2 * Math.cos(mid), cy + rm2 * Math.sin(mid)];
      };

      const readCol = rgbNum(pal().read);
      const writeCol = rgbNum(pal().write);
      const bez = (t: number, a: number, b: number, c: number, d: number) => {
        const u = 1 - t;
        return u * u * u * a + 3 * u * u * t * b + 3 * u * t * t * c + t * t * t * d;
      };

      const activeStreams: { tileKey: string; proc: string; x0: number; y0: number; cx1: number; cy1: number; cx2: number; cy2: number; x1: number; y1: number; r: number; w: number }[] = [];
      for (const ev of s.flowEdges.values()) {
        const t = s.tiles.get(ev.tileKey);
        if (!t || t.alpha < 0.25) continue;
        const tc = tileCenter(t);
        if (!tc) continue;
        const anchor = procAnchorsRef.current.get(ev.proc) ?? { x: s.W * 0.5, y: s.H - 22 };
        const [x0, y0] = tc;
        const x1 = anchor.x;
        const y1 = anchor.y;
        const dy = Math.max(40, Math.abs(y1 - y0) * 0.45);
        const cx1 = x0 + (x1 - x0) * 0.2;
        const cy1 = y0 + dy * 0.35;
        const cx2 = x1 - (x1 - x0) * 0.15;
        const cy2 = y1 - dy * 0.7;
        activeStreams.push({ tileKey: ev.tileKey, proc: ev.proc, x0, y0, cx1, cy1, cx2, cy2, x1, y1, r: ev.r, w: ev.w });
      }
      activeStreams.sort((a, b) => b.r + b.w - (a.r + a.w));
      const shownStreams = activeStreams.slice(0, 24);
      const streamMap = new Map<string, (typeof shownStreams)[0]>();

      for (const st of shownStreams) {
        streamMap.set(`${st.tileKey}\0${st.proc}`, st);
        const tot = st.r + st.w;
        const lvl = Math.min(1, Math.sqrt(tot / 5_000_000));
        const col = st.r >= st.w ? readCol : writeCol;
        const w = 1 + lvl * 2.2;
        overlay.moveTo(st.x0, st.y0).bezierCurveTo(st.cx1, st.cy1, st.cx2, st.cy2, st.x1, st.y1).stroke({ width: w, color: col, alpha: 0.18 + lvl * 0.25 });

        if (!p.current.reducedMotion && s.flowParticles.length < 320 && Math.random() < (0.12 + lvl * 0.55) * (dtMs / 16.6)) {
          const dir: 1 | -1 = st.r > 0 && (st.w === 0 || Math.random() < st.r / Math.max(1, st.r + st.w)) ? 1 : -1;
          s.flowParticles.push({
            tileKey: st.tileKey,
            proc: st.proc,
            t: dir === 1 ? 0 : 1,
            dir,
            speed: 0.45 + Math.random() * 0.45 + lvl * 0.4,
            size: 1.8 + lvl * 1.8,
          });
        }
      }

      if (!p.current.reducedMotion) {
        const dtS = Math.min(0.05, dtMs / 1000);
        const kept: typeof s.flowParticles = [];
        for (const pt of s.flowParticles) {
          pt.t += pt.dir * pt.speed * dtS;
          if (pt.t < 0 || pt.t > 1) continue;
          const st = streamMap.get(`${pt.tileKey}\0${pt.proc}`);
          if (!st) continue;
          const px = bez(pt.t, st.x0, st.cx1, st.cx2, st.x1);
          const py = bez(pt.t, st.y0, st.cy1, st.cy2, st.y1);
          const col = pt.dir === 1 ? readCol : writeCol;
          overlay.circle(px, py, pt.size * 1.9).fill({ color: col, alpha: 0.22 });
          overlay.circle(px, py, pt.size).fill({ color: col, alpha: 0.92 });
          kept.push(pt);
        }
        s.flowParticles = kept;
      } else {
        s.flowParticles = [];
      }

      for (const [k2, v] of texts) {
        if (!v.used) {
          v.name.destroy();
          v.sub.destroy();
          texts.delete(k2);
        }
      }
    }

    (async () => {
      const res = Math.min(1.5, window.devicePixelRatio || 1);
      await app.init({ resizeTo: el, backgroundAlpha: 0, antialias: true, resolution: res, autoDensity: true, preference: "webgl" });
      if (disposed) {
        base.destroy();
        glow.destroy();
        overlay.destroy();
        labels.destroy({ children: true });
        const gl = (app.renderer as unknown as { gl?: WebGL2RenderingContext } | undefined)?.gl;
        app.destroy(true, { children: true });
        gl?.getExtension("WEBGL_lose_context")?.loseContext();
        return;
      }
      el.appendChild(app.canvas);
      app.canvas.style.position = "absolute";
      app.canvas.style.inset = "0";
      // The WebGL canvas is a picture: it gets a name, and the same tiles are listed as text in the "Tiles at this level" list.
      app.canvas.setAttribute("role", "img");
      app.canvas.setAttribute("aria-label", "Drive activity map at this level. The Tiles at this level list has the same folders and files with their read and write rates.");
      const blur = new BlurFilter({ strength: 10, quality: 2 });
      glow.filters = [blur];
      glow.blendMode = pal().additive ? "add" : "normal";
      app.stage.addChild(glow, base, overlay, labels);

      unsub = p.current.subscribe((root) => {
        s.root = root;
        layoutTargets();
      });

      unsubFeed =
        p.current.subscribeFeed?.((evs) => {
          for (const ev of evs) {
            if (!ev.pr) continue;
            if (!pathContains(p.current.focus, ev.p)) continue;
            // Match deepest visible tile whose path is a prefix of ev.p
            let bestKey: string | null = null;
            let bestLen = -1;
            for (const [k, t] of s.tiles) {
              if (t.talpha < 0.5 || t.node.o) continue;
              const tp = t.node.p;
              if (pathContains(tp, ev.p)) {
                if (tp.length > bestLen) {
                  bestLen = tp.length;
                  bestKey = k;
                }
              }
            }
            if (!bestKey) continue;
            const ek = `${bestKey}\0${ev.pr}`;
            const cur = s.flowEdges.get(ek) ?? { tileKey: bestKey, proc: ev.pr, r: 0, w: 0 };
            if (ev.op === "read") cur.r += Math.max(4096, ev.b);
            else cur.w += Math.max(4096, ev.b);
            s.flowEdges.set(ek, cur);
          }
        }) ?? null;

      dockTimer = window.setInterval(() => {
        const byProc = new Map<string, { r: number; w: number }>();
        for (const ev of s.flowEdges.values()) {
          const cur = byProc.get(ev.proc) ?? { r: 0, w: 0 };
          cur.r += ev.r;
          cur.w += ev.w;
          byProc.set(ev.proc, cur);
        }
        const top = [...byProc.entries()]
          .map(([name, v]) => ({ name, r: v.r, w: v.w }))
          .sort((a, b) => b.r + b.w - (a.r + a.w))
          .slice(0, 6);
        setDockProcs(top);
      }, 450);

      app.ticker.add((tk) => {
        const W = app.screen.width;
        const H = app.screen.height;
        if (W !== s.W || H !== s.H) {
          s.W = W;
          s.H = H;
          layoutTargets();
        }
        glow.blendMode = pal().additive ? "add" : "normal";
        draw(tk.deltaMS);
      });

      const cv = app.canvas;
      cv.addEventListener("pointermove", (e) => {
        const r = cv.getBoundingClientRect();
        const t = hit(e.clientX - r.left, e.clientY - r.top);
        s.hover = t?.key ?? null;
        cv.style.cursor = t ? (t.node.f ? "default" : "zoom-in") : "default";
        p.current.onHover(t?.node ?? null, e.clientX, e.clientY);
      });
      cv.addEventListener("pointerleave", () => {
        s.hover = null;
        p.current.onHover(null, 0, 0);
      });
      cv.addEventListener("click", (e) => {
        const r = cv.getBoundingClientRect();
        const t = hit(e.clientX - r.left, e.clientY - r.top);
        if (!t) {
          p.current.onSelect(null);
          return;
        }
        if (t.node.o) {
          const target = t.node.p.replace(/\\\u2026$/, "");
          if (target && target !== p.current.focus) {
            p.current.onActivate({ ...t.node, p: target, f: false });
          } else {
            p.current.onSelect(t.node);
          }
          return;
        }
        // Click selects; double-click goes in (same in every view).
        p.current.onSelect(t.node);
      });
      cv.addEventListener("dblclick", (e) => {
        const r = cv.getBoundingClientRect();
        const t = hit(e.clientX - r.left, e.clientY - r.top);
        // Double-clicking the level you are in (its header, or the rings centre) or empty space goes up.
        if (!t || t.node.p === p.current.focus) {
          p.current.onUp();
          return;
        }
        if (t.node.o) return;
        if (t.node.f) p.current.onOpen(t.node);
        else p.current.onActivate(t.node);
      });
      cv.addEventListener("contextmenu", (e) => {
        e.preventDefault();
        const r = cv.getBoundingClientRect();
        const t = hit(e.clientX - r.left, e.clientY - r.top);
        if (t && !t.node.o) {
          p.current.onSelect(t.node);
          p.current.onContext(t.node, e.clientX, e.clientY);
        } else if (!t) p.current.onEmptyContext(e.clientX, e.clientY);
      });
    })();

    // Keyboard: arrows move between tiles, Enter opens/drills, Backspace goes up.
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Backspace") {
        e.preventDefault();
        p.current.onUp();
        return;
      }
      const list = [...s.tiles.values()].filter((t) => t.talpha === 1 && !t.node.o && t.depth === 1);
      if (!list.length) return;
      const cur = list.find((t) => t.key === p.current.selected) ?? null;
      const center = (t: Tile) =>
        p.current.layout === "treemap"
          ? { x: t.t.x + t.t.w / 2, y: t.t.y + t.t.h / 2 }
          : { x: s.W / 2 + ((t.tr0 + t.tr1) / 2) * Math.cos((t.ta0 + t.ta1) / 2 - Math.PI / 2), y: safeHeight(s.H) / 2 + ((t.tr0 + t.tr1) / 2) * Math.sin((t.ta0 + t.ta1) / 2 - Math.PI / 2) };
      const dirs: Record<string, [number, number]> = { ArrowLeft: [-1, 0], ArrowRight: [1, 0], ArrowUp: [0, -1], ArrowDown: [0, 1] };
      if (dirs[e.key]) {
        e.preventDefault();
        if (!cur) {
          p.current.onSelect(list[0].node);
          return;
        }
        const [dx, dy] = dirs[e.key];
        const c0 = center(cur);
        let best: Tile | null = null;
        let bestScore = Infinity;
        for (const t of list) {
          if (t === cur) continue;
          const c = center(t);
          const vx = c.x - c0.x;
          const vy = c.y - c0.y;
          const along = vx * dx + vy * dy;
          if (along <= 1) continue;
          const across = Math.abs(vx * dy - vy * dx);
          const score = along + across * 2;
          if (score < bestScore) {
            bestScore = score;
            best = t;
          }
        }
        if (best) p.current.onSelect(best.node);
      } else if (e.key === "Enter" && cur) {
        e.preventDefault();
        if (cur.node.f) p.current.onOpen(cur.node);
        else p.current.onActivate(cur.node);
      } else if ((e.key === "ContextMenu" || (e.key === "F10" && e.shiftKey)) && cur) {
        e.preventDefault();
        const r = el.getBoundingClientRect();
        const c = center(cur);
        p.current.onContext(cur.node, r.left + c.x, r.top + c.y);
      }
    };
    el.addEventListener("keydown", onKey);

    return () => {
      disposed = true;
      unsub?.();
      unsubFeed?.();
      clearInterval(dockTimer);
      el.removeEventListener("keydown", onKey);
      try {
        // Pixi destroy() leaves the WebGL context to GC; a view switch leaked one per visit, so lose it explicitly.
        if (app.renderer) {
          const gl = (app.renderer as unknown as { gl?: WebGL2RenderingContext }).gl;
          app.destroy(true, { children: true });
          gl?.getExtension("WEBGL_lose_context")?.loseContext();
        }
      } catch {
        /* already gone */
      }
      s.tiles.clear();
    };
  }, []);

  // Fit: the hidden strip has the FLOW label, every pill and a "+N more" pill at their natural widths. The dock takes as
  // many pills as its lane holds, with room for the more pill when some are left over.
  const measureDock = () => {
    const dock = dockRef.current;
    const m = measureRef.current;
    if (!dock || !m) return;
    const cs = getComputedStyle(dock);
    const avail = dock.clientWidth - parseFloat(cs.paddingLeft) - parseFloat(cs.paddingRight);
    const gap = parseFloat(cs.columnGap) || 8;
    const w = Array.from(m.children).map((k) => (k as HTMLElement).getBoundingClientRect().width);
    const label = w[0] ?? 0;
    const pills = w.slice(1, -1);
    const more = w[w.length - 1] ?? 0;
    let fit = 0;
    let used = label;
    for (let k = 0; k < pills.length; k++) {
      const withPill = used + gap + pills[k];
      const left = pills.length - (k + 1);
      if (withPill + (left > 0 ? gap + more : 0) <= avail) {
        used = withPill;
        fit = k + 1;
      } else break;
    }
    setDockFit(fit);
  };
  useLayoutEffect(() => {
    measureDock();
    const dock = dockRef.current;
    if (!dock || typeof ResizeObserver === "undefined") return;
    const ro = new ResizeObserver(() => measureDock());
    ro.observe(dock);
    return () => ro.disconnect();
    // measureDock reads refs and the latest dockProcs through the strip; it is rebuilt when the programs change.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [dockProcs]);

  return (
    <div ref={host} className="map-host" role="group" tabIndex={0} aria-label="Drive activity heat map. Arrow keys move between tiles, Enter goes in or opens, Backspace goes up.">
      {dockProcs.length > 0 && (() => {
        const shown = Math.min(dockFit, dockProcs.length);
        const visible = dockProcs.slice(0, shown);
        const hidden = dockProcs.slice(shown);
        const pillClass = (name: string) => (isUnresolvedProgram(name) ? "map-flow-pill unresolved" : "map-flow-pill");
        const pillBody = (pr: { name: string; r: number; w: number }) => (
          <>
            <b>{programLabel(pr.name).replace(/\.exe$/i, "")}</b>
            <span className="mono">
              {pr.r > 512 && <span className="read">↓{fmtRate(pr.r)}</span>}
              {pr.w > 512 && <span className="write" style={{ marginLeft: "var(--sp-1)" }}>↑{fmtRate(pr.w)}</span>}
            </span>
          </>
        );
        return (
          <>
            {/* Hidden copy at natural widths, for the fit measurement only. */}
            <div className="map-flow-measure" aria-hidden ref={measureRef}>
              <span className="dim map-flow-label">FLOW</span>
              {dockProcs.map((pr) => (
                <span key={pr.name} className={pillClass(pr.name)}>{pillBody(pr)}</span>
              ))}
              <span className="map-flow-pill map-flow-more">+{dockProcs.length} more</span>
            </div>
            <div className="map-flow-dock glass" ref={dockRef} role="group" aria-label="Active programs">
              <span className="dim map-flow-label">FLOW</span>
              {visible.map((pr) => (
                <button
                  key={pr.name}
                  className={pillClass(pr.name)}
                  ref={(el) => {
                    if (!el || !host.current) return;
                    const hr = host.current.getBoundingClientRect();
                    const r = el.getBoundingClientRect();
                    procAnchorsRef.current.set(pr.name, { x: r.left - hr.left + r.width / 2, y: r.top - hr.top });
                  }}
                  title={`Filter to ${pr.name}`}
                  onClick={() => props.onProc?.(pr.name)}
                >
                  {pillBody(pr)}
                </button>
              ))}
              {hidden.length > 0 && (
                <button
                  type="button"
                  className="map-flow-pill map-flow-more"
                  aria-expanded={dockMore}
                  aria-haspopup="menu"
                  onClick={() => setDockMore((v) => !v)}
                >
                  +{hidden.length} more
                </button>
              )}
            </div>
            {hidden.length > 0 && dockMore && (
              <div className="map-flow-more-list glass" role="menu" aria-label="More active programs">
                {hidden.map((pr) => (
                  <button
                    key={pr.name}
                    type="button"
                    role="menuitem"
                    className={pillClass(pr.name)}
                    title={`Filter to ${pr.name}`}
                    onClick={() => {
                      setDockMore(false);
                      props.onProc?.(pr.name);
                    }}
                  >
                    {pillBody(pr)}
                  </button>
                ))}
              </div>
            )}
          </>
        );
      })()}
    </div>
  );
}
