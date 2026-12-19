// IoFlowSankey data: live process -> top folder -> drive. Pure: builds the model from a Frame's FNode tree and lays it out.
//
// Measured inputs (FNode, per frame): hr/hw are read/write heat in bytes/s for each folder node; pr[] holds each
// program's cumulative [program, bytes read, bytes written] under that node. A folder's rate is split across its
// programs by each program's share of the node's recorded bytes in that direction. A folder with a rate but no
// attributed bytes goes to a "not attributed" program, never to an invented program. Unknown-byte operations
// (uo) are counted and shown, but they add nothing to any link width.
import type { FNode } from "../../../../types";
import { driveOf, isUnresolvedPath, nonNeg, NOT_ATTRIBUTED_LABEL, OTHER, programLabel, unresolvedGroupLabel, unresolvedProgramOf, UNRESOLVED_ROOT, type Dir } from "./shared";

/** The volume-column key of a tree node: its drive letter, or "<process> → volume not read" for an unresolved node. */
function driveColumnKey(node: { p?: string; n?: string }): string {
  if (node.n === UNRESOLVED_ROOT || isUnresolvedPath(node.p ?? "")) return unresolvedGroupLabel(unresolvedProgramOf(node.p ?? "") || node.n || "");
  return driveOf(node.p ?? "") ?? (node.n || node.p || "other");
}

export const NOT_ATTRIBUTED = NOT_ATTRIBUTED_LABEL;
export const DEFAULT_FOLDERS = 6;
export const DEFAULT_PROGRAMS = 6;

export interface FlowNode {
  id: string;
  label: string;
  col: 0 | 1 | 2;
  bps: number;
}

export interface FlowLink {
  id: string;
  from: string;
  to: string;
  dir: Dir;
  bps: number;
}

export interface FlowModel {
  nodes: FlowNode[];
  links: FlowLink[];
  /** Unknown-byte operations under the folders shown: counted, never drawn as width. */
  unknownOps: number;
  folderCount: number;
  takeaway: string;
}

interface Folder {
  id: string;
  label: string;
  drive: string;
  hr: number;
  hw: number;
  uo: number;
  pr: [string, number, number][];
}

/**
 * The folder column: the non-leaf nodes one level under each drive (or the root's own children when the tree has no
 * second level). Leaf files are not folders. Nodes with no rate and no unknown ops are dropped.
 */
export function frontier(root: FNode | null): { node: FNode; drive: string }[] {
  if (!root?.c?.length) return [];
  const twoLevels = root.c.some((d) => (d.c?.length ?? 0) > 0);
  const out: { node: FNode; drive: string }[] = [];
  // Unresolved I/O is kept whatever its shape: the engine files it as a leaf under the Unresolved root (Windows: "\" splits it),
  // or as one root-level leaf named "Unresolved\<program>" (Linux splits on "/"). Its leaf is the program, so it is a folder here.
  const keep = (k: FNode) => !k.f || k.o || isUnresolvedPath(k.p ?? "");
  if (twoLevels) {
    for (const d of root.c) {
      // A root-level unresolved leaf (Linux's one-segment "Unresolved\\<program>") sits beside the drives: it is its own folder.
      if (isUnresolvedPath(d.p ?? "") && !(d.c?.length)) {
        out.push({ node: d, drive: driveColumnKey(d) });
        continue;
      }
      const drive = driveColumnKey(d);
      // Under the Unresolved root each program is its own volume column (process → volume not read), not one shared root.
      for (const k of d.c ?? []) if (keep(k)) out.push({ node: k, drive: isUnresolvedPath(k.p ?? "") ? driveColumnKey(k) : drive });
    }
  } else {
    for (const k of root.c) if (keep(k)) out.push({ node: k, drive: driveColumnKey(k) });
  }
  return out.filter((x) => nonNeg(x.node.hr) + nonNeg(x.node.hw) > 0 || nonNeg(x.node.uo) > 0);
}

function toFolder(x: { node: FNode; drive: string }): Folder {
  // An unresolved program's label is its name, not the engine's "Unresolved\\" prefix.
  const name = x.node.n || x.node.p || "(unnamed)";
  return {
    id: `f:${x.node.p || x.node.n}`,
    label: isUnresolvedPath(x.node.p ?? "") ? unresolvedProgramOf(x.node.p ?? "") || name : name,
    drive: x.drive,
    hr: nonNeg(x.node.hr),
    hw: nonNeg(x.node.hw),
    uo: nonNeg(x.node.uo),
    pr: (x.node.pr ?? []).map(([p, r, w]) => [p, nonNeg(r), nonNeg(w)] as [string, number, number]),
  };
}

/** Folders capped to `n` by rate; the rest are grouped into one "Other folders" node per drive, so every link keeps its drive. */
function cappedFolders(all: Folder[], n: number): Folder[] {
  const rate = (f: Folder) => f.hr + f.hw;
  const sorted = [...all].sort((a, b) => rate(b) - rate(a));
  const top = sorted.slice(0, n);
  const rest = sorted.slice(n);
  const byDrive = new Map<string, Folder[]>();
  for (const f of rest) byDrive.set(f.drive, [...(byDrive.get(f.drive) ?? []), f]);
  const others: Folder[] = [...byDrive.entries()].map(([drive, fs]) => {
    const pr = new Map<string, [number, number]>();
    for (const f of fs) for (const [p, r, w] of f.pr) {
      const cur = pr.get(p) ?? [0, 0];
      pr.set(p, [cur[0] + r, cur[1] + w]);
    }
    return {
      id: `other:${drive}`,
      label: `${OTHER} folders (${fs.length})`,
      drive,
      hr: fs.reduce((s, f) => s + f.hr, 0),
      hw: fs.reduce((s, f) => s + f.hw, 0),
      uo: fs.reduce((s, f) => s + f.uo, 0),
      pr: [...pr.entries()].map(([p, [r, w]]) => [p, r, w] as [string, number, number]),
    };
  });
  return [...top, ...others];
}

/** Programs capped to `n` by recorded bytes across the shown folders; the rest become "Other". */
function programNames(folders: Folder[], n: number): Map<string, string> {
  const total = new Map<string, number>();
  for (const f of folders) for (const [p, r, w] of f.pr) total.set(p, (total.get(p) ?? 0) + r + w);
  const ranked = [...total.entries()].sort((a, b) => b[1] - a[1]).map(([p]) => p);
  const keep = new Set(ranked.slice(0, n));
  const map = new Map<string, string>();
  for (const p of ranked) map.set(p, keep.has(p) ? programLabel(p) : OTHER);
  return map;
}

/** Process -> folder -> drive model for one frame. Link widths are bytes/s; rates are conserved per folder. */
export function buildSankey(root: FNode | null, opts: { folders?: number; programs?: number } = {}): FlowModel {
  const folders = cappedFolders(frontier(root).map(toFolder), opts.folders ?? DEFAULT_FOLDERS);
  const names = programNames(folders, opts.programs ?? DEFAULT_PROGRAMS);
  const agg = new Map<string, FlowLink>();
  const add = (from: string, to: string, dir: Dir, bps: number) => {
    if (!(bps > 0)) return;
    const id = `${from}>${to}:${dir}`;
    const cur = agg.get(id);
    if (cur) cur.bps += bps;
    else agg.set(id, { id, from, to, dir, bps });
  };
  const progNodes = new Map<string, FlowNode>();
  const folderNodes: FlowNode[] = [];
  const driveNodes = new Map<string, FlowNode>();
  const progNode = (label: string) => {
    if (!progNodes.has(label)) progNodes.set(label, { id: `p:${label}`, label, col: 0, bps: 0 });
    return `p:${label}`;
  };
  let unknownOps = 0;
  for (const f of folders) {
    unknownOps += f.uo;
    folderNodes.push({ id: f.id, label: f.label, col: 1, bps: f.hr + f.hw });
    if (!driveNodes.has(f.drive)) driveNodes.set(f.drive, { id: `d:${f.drive}`, label: f.drive, col: 2, bps: 0 });
    add(f.id, `d:${f.drive}`, "r", f.hr);
    add(f.id, `d:${f.drive}`, "w", f.hw);
    for (const dir of ["r", "w"] as Dir[]) {
      const rate = dir === "r" ? f.hr : f.hw;
      const idx = dir === "r" ? 1 : 2;
      const sum = f.pr.reduce((s, row) => s + row[idx], 0);
      if (rate <= 0) continue;
      if (sum <= 0) {
        add(progNode(NOT_ATTRIBUTED), f.id, dir, rate);
        continue;
      }
      for (const row of f.pr) {
        const bytes = row[idx];
        if (bytes <= 0) continue;
        add(progNode(names.get(row[0]) ?? OTHER), f.id, dir, (rate * bytes) / sum);
      }
    }
  }
  const links = [...agg.values()];
  for (const l of links) {
    const src = progNodes.get(l.from.replace(/^p:/, ""));
    if (src) src.bps += l.bps;
  }
  const nodes: FlowNode[] = [...progNodes.values(), ...folderNodes, ...driveNodes.values()];
  for (const d of driveNodes.values()) d.bps = links.filter((l) => l.to === d.id).reduce((s, l) => s + l.bps, 0);
  const top = [...links].filter((l) => l.to.startsWith("d:")).sort((a, b) => b.bps - a.bps)[0];
  const total = links.filter((l) => l.to.startsWith("d:")).reduce((s, l) => s + l.bps, 0);
  const takeaway = top
    ? `${folderLabel(folders, top.from)} on ${top.to.slice(2)} carries ${Math.round((top.bps / total) * 100)}% of the shown rate${unknownOps ? `; ${unknownOps} unknown-byte ops are not in the widths` : ""}`
    : "No folder with a measured rate in this frame";
  return { nodes, links, unknownOps, folderCount: folders.length, takeaway };
}

function folderLabel(folders: Folder[], id: string): string {
  return folders.find((f) => f.id === id)?.label ?? id;
}

export interface SankeyLayoutNode extends FlowNode {
  x: number;
  y: number;
  h: number;
}

export interface SankeyLayoutLink extends FlowLink {
  d: string;
  w: number;
  y0: number;
  y1: number;
}

/**
 * Geometry for a model in a W x H box. One scale for all columns (so widths compare). Each node's links stack in order
 * (read strand above write strand). A node with a measured rate is drawn at least 12 px tall, never shorter. The returned
 * height is the drawing height: at least H, and grown with the node count so every column fits without squeezing.
 */
export function layoutSankey(model: FlowModel, W: number, H: number, pad = 12, nodeW = 12): { nodes: SankeyLayoutNode[]; links: SankeyLayoutLink[]; scale: number; height: number } {
  // Node totals come from the links as given (so a tweened link width moves its nodes too): a node is as tall as the
  // larger of its incoming and outgoing sums.
  const outSum = new Map<string, number>();
  const inSum = new Map<string, number>();
  for (const l of model.links) {
    if (!(l.bps > 0)) continue;
    outSum.set(l.from, (outSum.get(l.from) ?? 0) + l.bps);
    inSum.set(l.to, (inSum.get(l.to) ?? 0) + l.bps);
  }
  const total = (id: string) => Math.max(outSum.get(id) ?? 0, inSum.get(id) ?? 0);
  const cols: FlowNode[][] = [[], [], []];
  for (const n of model.nodes) cols[n.col].push(n);
  const colSum = (c: FlowNode[]) => c.reduce((s, n) => s + total(n.id), 0);
  const maxSum = Math.max(0, ...cols.map(colSum));
  const maxCount = Math.max(1, ...cols.map((c) => c.length));
  const gap = 6;
  // Every drawn node gets MIN_NODE px before its share of the rate, so the height follows the node count: a column of
  // n nodes needs n*MIN_NODE plus the gaps. The viewBox takes this height (never less than the requested H), so no node
  // is squeezed to a sliver and none falls outside the drawing.
  const MIN_NODE = 12;
  const needed = 2 * pad + gap * (maxCount - 1) + maxCount * MIN_NODE;
  const height = Math.max(H, needed);
  const spare = height - needed;
  const scale = maxSum > 0 ? spare / maxSum : 0;
  // Side margins hold the node labels (program names left, drive letters right). The left margin grows with the longest
  // program label (an unresolved program's label is long), so the text is never cut at the edge.
  const longestLeft = Math.max(0, ...cols[0].map((n) => n.label.length));
  const labelM = Math.min(260, Math.max(120, Math.ceil(longestLeft * 7) + 12));
  const xs = [labelM, W / 2 - nodeW / 2, W - labelM - nodeW];
  const nodes: SankeyLayoutNode[] = [];
  for (const c of [0, 1, 2] as const) {
    let y = pad;
    for (const n of cols[c]) {
      const tot = total(n.id);
      const h = tot > 0 ? MIN_NODE + tot * scale : 0;
      nodes.push({ ...n, bps: tot, x: xs[c], y, h });
      y += h + gap;
    }
  }
  const byId = new Map(nodes.map((n) => [n.id, n]));
  const outCursor = new Map<string, number>();
  const inCursor = new Map<string, number>();
  const live = model.links.filter((l) => l.bps > 0 && byId.has(l.from) && byId.has(l.to));
  const order = new Map(nodes.map((n, i) => [n.id, i]));
  const sorted = [...live].sort(
    (a, b) =>
      order.get(a.from)! - order.get(b.from)! ||
      (a.dir === b.dir ? 0 : a.dir === "r" ? -1 : 1) ||
      order.get(a.to)! - order.get(b.to)!,
  );
  const links: SankeyLayoutLink[] = [];
  for (const l of sorted) {
    const s = byId.get(l.from)!;
    const t = byId.get(l.to)!;
    const w = l.bps * scale;
    // The link strands are centred in their node: the node's minimum-height slack is split above and below them.
    const sOut = outCursor.get(s.id) ?? s.y + (s.h - s.bps * scale) / 2;
    const tIn = inCursor.get(t.id) ?? t.y + (t.h - t.bps * scale) / 2;
    const y0 = sOut + w / 2;
    const y1 = tIn + w / 2;
    outCursor.set(s.id, sOut + w);
    inCursor.set(t.id, tIn + w);
    const x0 = s.x + nodeW;
    const x1 = t.x;
    const xm = (x0 + x1) / 2;
    links.push({ ...l, w, y0, y1, d: `M${x0},${y0} C${xm},${y0} ${xm},${y1} ${x1},${y1}` });
  }
  return { nodes, links, scale, height };
}

/** Tween step: moves each shown value toward its target by `k` of the remaining gap (0..1). Pure, so frame timing is testable. */
export function stepTween(shown: Map<string, number>, targets: Map<string, number>, k: number): { next: Map<string, number>; moving: boolean } {
  const next = new Map<string, number>();
  let moving = false;
  for (const [id, target] of targets) {
    const cur = shown.get(id) ?? target;
    const v = Math.abs(target - cur) < 1e-3 ? target : cur + (target - cur) * k;
    if (v !== target) moving = true;
    next.set(id, v);
  }
  return { next, moving };
}
