import { fsPx } from "../uiTokens";
import { useEffect, useRef, useState } from "react";
import type { DiskFrame, FeedEv, SysFrame, Totals } from "../types";
import { DARK, LIGHT, fmtBytes, fmtCount, fmtRate, rgbCss } from "../format";
import { ChartExport } from "./ChartExport";
import { csvCell } from "../export/chartRows";
import { GPU_FANS, HW_ICON_SIZE, hwIcon, isHddModel, type HwIconKind } from "./hwIcons";
import { diskColumnLayout } from "./charts/live/stageLayout";

/** Tallest a storage box is drawn; with fewer disks the column keeps its shape and the stack is centred. */
const DISK_BOX_MAX_H = 120;
const DISK_GAP = 10;

const fmtUs = (u: number) => (u <= 0 ? "–" : u >= 1000 ? `${(u / 1000).toFixed(u >= 10000 ? 1 : 2)} ms` : `${Math.round(u)} µs`);

export interface SystemFlowProps {
  disks: DiskFrame[];
  sys: SysFrame[];
  totals: Totals | null;
  theme: "dark" | "light";
  reducedMotion: boolean;
  subscribeFeed: (cb: (evs: FeedEv[]) => void) => () => void;
  onJumpDisk: (drive: string) => void;
  onJumpView: (view: "memory" | "gpu" | "disks" | "files") => void;
  onProc: (name: string) => void;
}

interface Box {
  id: string;
  kind: "disk" | "ram" | "proc" | "gpu";
  x: number;
  y: number;
  w: number;
  h: number;
  title: string;
  sub: string;
  detail: string[];
  action?: () => void;
}

interface Packet {
  laneKey: string;
  t: number; // 0..1 along bezier
  dir: 1 | -1; // 1 = forward, -1 = reverse
  speed: number;
  kind: "read" | "write" | "gpu";
  size: number;
}

function roundRect(g: CanvasRenderingContext2D, x: number, y: number, w: number, h: number, r: number) {
  const rr = Math.min(r, w / 2, h / 2);
  g.beginPath();
  g.moveTo(x + rr, y);
  g.arcTo(x + w, y, x + w, y + h, rr);
  g.arcTo(x + w, y + h, x, y + h, rr);
  g.arcTo(x, y + h, x, y, rr);
  g.arcTo(x, y, x + w, y, rr);
  g.closePath();
}

function bezierPoint(x0: number, y0: number, cx1: number, cy1: number, cx2: number, cy2: number, x1: number, y1: number, t: number): [number, number] {
  const u = 1 - t;
  const tt = t * t;
  const uu = u * u;
  const uuu = uu * u;
  const ttt = tt * t;
  return [
    uuu * x0 + 3 * uu * t * cx1 + 3 * u * tt * cx2 + ttt * x1,
    uuu * y0 + 3 * uu * t * cy1 + 3 * u * tt * cy2 + ttt * y1,
  ];
}

function ellipsize(g: CanvasRenderingContext2D, text: string, maxW: number): string {
  if (maxW <= 12) return "";
  if (g.measureText(text).width <= maxW) return text;
  let lo = 0;
  let hi = text.length;
  while (lo < hi) {
    const mid = (lo + hi + 1) >> 1;
    if (g.measureText(text.slice(0, mid) + "…").width <= maxW) lo = mid;
    else hi = mid - 1;
  }
  return text.slice(0, lo) + "…";
}

const GB = (b: number) => (b >= 1e9 ? `${(b / 1e9).toFixed(1)} GB` : fmtBytes(b));

export default function SystemFlowView({
  disks,
  sys,
  totals,
  theme,
  reducedMotion,
  subscribeFeed,
  onJumpDisk,
  onJumpView,
  onProc,
}: SystemFlowProps) {
  const [paused, setPaused] = useState(false);
  const [showIdle, setShowIdle] = useState(true);
  const wrapRef = useRef<HTMLDivElement>(null);
  const cvRef = useRef<HTMLCanvasElement>(null);

  const propsRef = useRef({ disks, sys, totals, theme, reducedMotion, paused, showIdle, onJumpDisk, onJumpView, onProc });
  propsRef.current = { disks, sys, totals, theme, reducedMotion, paused, showIdle, onJumpDisk, onJumpView, onProc };

  const procIoRef = useRef<Map<string, { r: number; w: number; last: number }>>(new Map());
  const packetsRef = useRef<Packet[]>([]);
  const boxesRef = useRef<Box[]>([]);
  const mouseRef = useRef<{ x: number; y: number; inside: boolean }>({ x: 0, y: 0, inside: false });
  const hoverBoxRef = useRef<Box | null>(null);

  // Track recent per-process I/O from live feed for dynamic CPU/program packet flow
  useEffect(() => {
    return subscribeFeed((evs) => {
      const now = performance.now();
      const map = procIoRef.current;
      for (const e of evs) {
        if (!e.pr) continue;
        const cur = map.get(e.pr) ?? { r: 0, w: 0, last: now };
        if (e.op === "read") cur.r += Math.max(4096, e.b);
        else cur.w += Math.max(4096, e.b);
        cur.last = now;
        map.set(e.pr, cur);
      }
      // Decay old entries
      if (map.size > 40) {
        for (const [k, v] of map) {
          if (now - v.last > 15_000) map.delete(k);
        }
      }
    });
  }, [subscribeFeed]);

  useEffect(() => {
    const wrap = wrapRef.current;
    const cv = cvRef.current;
    if (!wrap || !cv) return;

    // Fit the diagram to its container width so there is no horizontal scroll bar inside the graph.
    const SF_MIN_W = 320;
    let W = Math.max(SF_MIN_W, wrap.clientWidth || 900);
    let H = wrap.clientHeight || 540;
    let dpr = Math.min(window.devicePixelRatio || 1, 2);

    const resize = () => {
      W = Math.max(SF_MIN_W, wrap.clientWidth);
      H = Math.max(240, wrap.clientHeight);
      dpr = Math.min(window.devicePixelRatio || 1, 2);
      cv.width = Math.round(W * dpr);
      cv.height = Math.round(H * dpr);
      cv.style.width = `${W}px`;
      cv.style.height = `${H}px`;
    };
    resize();
    const ro = new ResizeObserver(resize);
    ro.observe(wrap);

    let raf = 0;
    let lastT = performance.now();
    let spawnAcc = 0;

    const frame = (now: number) => {
      raf = requestAnimationFrame(frame);
      const dt = Math.min(0.05, (now - lastT) / 1000);
      lastT = now;

      const { disks: ds, sys: sy, theme: th, reducedMotion: rm, paused: isPaused, showIdle: idleVis } = propsRef.current;
      const dark = th !== "light";
      const pal = dark ? DARK : LIGHT;
      const g = cv.getContext("2d");
      if (!g) return;

      g.setTransform(dpr, 0, 0, dpr, 0, 0);
      g.clearRect(0, 0, W, H);

      // Decay per-process recent I/O smoothly
      const decay = Math.pow(0.45, dt);
      for (const v of procIoRef.current.values()) {
        v.r *= decay;
        v.w *= decay;
      }

      const lastSys = sy.length ? sy[sy.length - 1] : null;
      const padX = Math.max(16, Math.min(28, W * 0.025));
      const padY = 18;
      const colW = Math.max(175, Math.min(255, (W - padX * 2) * 0.24));
      const ramW = Math.max(190, Math.min(270, (W - padX * 2) * 0.24));
      const leftX = padX;
      const midX = Math.round((W - ramW) / 2);
      const rightX = W - padX - colW;

      const boxes: Box[] = [];
      const lanes: {
        key: string;
        x0: number;
        y0: number;
        x1: number;
        y1: number;
        rRate: number;
        wRate: number;
        gpuRate: number;
        label: string;
        fromId: string;
        toId: string;
      }[] = [];

      // ---- Column headers ----
      g.font = `700 ${fsPx("xs")}px "Inter", "Segoe UI", system-ui, sans-serif`;
      g.fillStyle = rgbCss(pal.textDim, 0.85);
      g.textBaseline = "top";
      g.textAlign = "left";
      g.fillText("STORAGE DRIVES", leftX + 2, padY);
      g.fillText("SYSTEM MEMORY & CACHE", midX + 2, padY);
      g.fillText("CPU PROCESSES & GPU", rightX + 2, padY);

      const topY = padY + 22;
      const availH = Math.max(200, H - topY - 18);

      // ---- Center: System RAM & Page Cache Hub ----
      const ramH = Math.min(230, Math.max(150, availH * 0.44));
      const ramY = topY + (availH - ramH) * 0.5;
      const ramTotal = lastSys?.ram.total ?? 0;
      const ramUsed = lastSys?.ram.in_use ?? 0;
      const ramStandby = lastSys?.ram.standby ?? 0;
      const ramCommit = lastSys?.ram.commit ?? 0;
      const ramPct = ramTotal > 0 ? (ramUsed / ramTotal) * 100 : 0;
      const ramBox: Box = {
        id: "ram",
        kind: "ram",
        x: midX,
        y: ramY,
        w: ramW,
        h: ramH,
        title: "System RAM",
        sub: ramTotal > 0 ? `${GB(ramUsed)} / ${GB(ramTotal)} (${ramPct.toFixed(0)}%)` : "Waiting for telemetry…",
        detail: [
          `In use: ${GB(ramUsed)} (${ramPct.toFixed(1)}%)`,
          `Standby file cache: ${GB(ramStandby)}`,
          `Committed: ${GB(ramCommit)} / ${GB(lastSys?.ram.commit_limit ?? 0)}`,
          `Paging: ${fmtCount(lastSys?.ram.pages_per_s ?? 0)}/s · Faults: ${fmtCount(lastSys?.ram.faults_per_s ?? 0)}/s`,
          "Click to open Memory view",
        ],
        action: () => propsRef.current.onJumpView("memory"),
      };
      boxes.push(ramBox);

      // ---- Left Column: Storage Drives ----
      // Boxes share the column height with equal gaps, and the stack is centred: equal top and bottom insets.
      const showDisks = ds.slice(0, 6);
      const dCol = diskColumnLayout(availH, Math.max(1, showDisks.length), DISK_GAP, DISK_BOX_MAX_H);
      const dH = dCol.h;
      const dStartY = topY + dCol.top;

      showDisks.forEach((d, i) => {
        const y = dStartY + i * (dH + DISK_GAP);
        const letter = d.letters.length ? d.letters.join(" ") : `Drive ${d.n}`;
        const ops = d.now.r_iops + d.now.w_iops;
        const lat = ops > 0 ? (d.now.r_avg * d.now.r_iops + d.now.w_avg * d.now.w_iops) / ops : 0;
        const link = d.link || d.protocol || d.bus || "Storage";
        const box: Box = {
          id: `disk:${d.n}`,
          kind: "disk",
          x: leftX,
          y,
          w: colW,
          h: dH,
          title: `${letter} · ${d.model || "Physical Drive"}`,
          sub: `${link} · QD ${d.now.qd_avg.toFixed(1)}`,
          detail: [
            `${letter} — ${d.model}`,
            `Bus / Link: ${d.protocol || d.bus}${d.link ? ` · ${d.link}` : ""}`,
            `Read: ${fmtRate(d.now.r_bps)} (${fmtCount(d.now.r_iops)} IOPS)`,
            `Write: ${fmtRate(d.now.w_bps)} (${fmtCount(d.now.w_iops)} IOPS)`,
            `Queue depth: ${d.now.qd_avg.toFixed(1)} · Latency: ${fmtUs(lat)}`,
            "Click to inspect in Drives view",
          ],
          action: () => {
            if (d.letters[0]) propsRef.current.onJumpDisk(d.letters[0]);
            else propsRef.current.onJumpView("disks");
          },
        };
        boxes.push(box);
        lanes.push({
          key: `disk:${d.n}->ram`,
          x0: leftX + colW,
          y0: y + dH / 2,
          x1: midX,
          y1: ramY + ((i + 0.5) / Math.max(1, showDisks.length)) * ramH,
          rRate: d.now.r_bps,
          wRate: d.now.w_bps,
          gpuRate: 0,
          label: link,
          fromId: box.id,
          toId: ramBox.id,
        });
      });

      // ---- Right Column: Top CPU Processes (top 58%) & GPUs (bottom 38%) ----
      const gpus = lastSys?.gpus ?? [];
      const gpuSectionH = gpus.length ? Math.min(185, Math.max(105, availH * 0.36)) : 0;
      const procSectionH = availH - gpuSectionH - (gpus.length ? 16 : 0);

      // Build top active processes from live feed + sys procs
      const procMap = new Map<string, { name: string; r: number; w: number; ws: number }>();
      for (const [name, io] of procIoRef.current) {
        procMap.set(name, { name, r: io.r, w: io.w, ws: 0 });
      }
      if (lastSys) {
        for (const p of lastSys.procs) {
          const cur = procMap.get(p.name) ?? { name: p.name, r: 0, w: 0, ws: 0 };
          cur.ws += p.working_set;
          procMap.set(p.name, cur);
        }
      }
      const topProcs = [...procMap.values()]
        .sort((a, b) => (b.r + b.w) * 10 + b.ws * 0.001 - ((a.r + a.w) * 10 + a.ws * 0.001))
        .slice(0, 5);

      const pGap = 8;
      const pCount = Math.max(1, topProcs.length);
      const pH = Math.min(54, Math.max(38, (procSectionH - pGap * (pCount - 1)) / pCount));
      topProcs.forEach((p, i) => {
        const y = topY + i * (pH + pGap);
        const box: Box = {
          id: `proc:${p.name}`,
          kind: "proc",
          x: rightX,
          y,
          w: colW,
          h: pH,
          title: p.name,
          sub: `${GB(p.ws)} RAM`,
          detail: [
            `Process: ${p.name}`,
            `Working set: ${GB(p.ws)}`,
            `Recent read burst: ${fmtRate(p.r)}`,
            `Recent write burst: ${fmtRate(p.w)}`,
            "Click to filter Map to this process",
          ],
          action: () => propsRef.current.onProc(p.name),
        };
        boxes.push(box);
        lanes.push({
          key: `ram->proc:${p.name}`,
          x0: midX + ramW,
          y0: ramY + ((i + 0.5) / (pCount + 1)) * (ramH * 0.7),
          x1: rightX,
          y1: y + pH / 2,
          rRate: p.r,
          wRate: p.w,
          gpuRate: 0,
          label: "",
          fromId: ramBox.id,
          toId: box.id,
        });
      });

      // GPUs at bottom-right
      if (gpus.length) {
        const gGap = 8;
        const gStartY = topY + procSectionH + 16;
        const gH = Math.min(110, Math.max(76, (gpuSectionH - gGap * (gpus.length - 1)) / gpus.length));
        gpus.slice(0, 2).forEach((gpu, i) => {
          const y = gStartY + i * (gH + gGap);
          const vramPct = gpu.vram_total > 0 ? (gpu.dedicated_used / gpu.vram_total) * 100 : 0;
          const busy = gpu.engines.reduce((m, e) => Math.max(m, e.util), 0);
          const shortName = gpu.name.replace(/NVIDIA GeForce |AMD Radeon /g, "").trim();
          const box: Box = {
            id: `gpu:${gpu.luid}`,
            kind: "gpu",
            x: rightX,
            y,
            w: colW,
            h: gH,
            title: shortName,
            sub: `${GB(gpu.dedicated_used)} / ${GB(gpu.vram_total)} VRAM · ${busy.toFixed(0)}%`,
            detail: [
              gpu.name,
              `PCIe Link: ${gpu.pcie_link || "PCIe"}`,
              `VRAM: ${GB(gpu.dedicated_used)} / ${GB(gpu.vram_total)} (${vramPct.toFixed(0)}%)`,
              `Shared RAM borrowed: ${GB(gpu.shared_used)}`,
              `Busiest engine: ${busy.toFixed(0)}%${gpu.temp_c != null ? ` · ${gpu.temp_c.toFixed(0)}°C` : ""}${gpu.power_w != null ? ` · ${gpu.power_w.toFixed(0)} W` : ""}`,
              "Click to open GPU view",
            ],
            action: () => propsRef.current.onJumpView("gpu"),
          };
          boxes.push(box);
          lanes.push({
            key: `ram->gpu:${gpu.luid}`,
            x0: midX + ramW,
            y0: ramY + ramH * 0.78 + i * 14,
            x1: rightX,
            y1: y + gH / 2,
            rRate: 0,
            wRate: 0,
            gpuRate: busy * 1e6 + gpu.shared_used * 0.02,
            label: gpu.pcie_link || "PCIe ×16",
            fromId: ramBox.id,
            toId: box.id,
          });
        });
      }

      boxesRef.current = boxes;

      // Hit test hover
      const m = mouseRef.current;
      let hov: Box | null = null;
      if (m.inside) {
        for (const b of boxes) {
          if (m.x >= b.x && m.x <= b.x + b.w && m.y >= b.y && m.y <= b.y + b.h) {
            hov = b;
            break;
          }
        }
      }
      hoverBoxRef.current = hov;
      cv.style.cursor = hov ? "pointer" : "default";

      // ---- Spawn & step packets ----
      if (!isPaused && !rm) {
        spawnAcc += dt;
        if (spawnAcc >= 0.08) {
          spawnAcc = 0;
          const pkts = packetsRef.current;
          for (const l of lanes) {
            const rNorm = l.rRate > 1024 ? Math.min(1, Math.log10(l.rRate / 1024) / 6) : 0;
            const wNorm = l.wRate > 1024 ? Math.min(1, Math.log10(l.wRate / 1024) / 6) : 0;
            const gNorm = l.gpuRate > 1e5 ? Math.min(1, Math.log10(l.gpuRate / 1e5) / 4) : 0;
            if (rNorm > 0.05 && Math.random() < 0.15 + rNorm * 0.65 && pkts.length < 240) {
              pkts.push({ laneKey: l.key, t: 0, dir: 1, speed: 0.35 + rNorm * 0.85, kind: "read", size: 2.5 + rNorm * 3.5 });
            }
            if (wNorm > 0.05 && Math.random() < 0.15 + wNorm * 0.65 && pkts.length < 240) {
              pkts.push({ laneKey: l.key, t: 1, dir: -1, speed: 0.35 + wNorm * 0.85, kind: "write", size: 2.5 + wNorm * 3.5 });
            }
            if (gNorm > 0.05 && Math.random() < 0.12 + gNorm * 0.55 && pkts.length < 240) {
              pkts.push({ laneKey: l.key, t: 0, dir: 1, speed: 0.32 + gNorm * 0.75, kind: "gpu", size: 2.8 + gNorm * 3.2 });
            }
          }
        }
        const pkts = packetsRef.current;
        for (let i = pkts.length - 1; i >= 0; i--) {
          pkts[i].t += pkts[i].dir * pkts[i].speed * dt;
          if (pkts[i].t < 0 || pkts[i].t > 1) pkts.splice(i, 1);
        }
      }

      // ---- Draw bus lanes ----
      // Bus labels are queued here and drawn after the devices, so a label is never painted under a drive, packet or icon.
      const busLabelDraws: Array<() => void> = [];
      const laneMap = new Map(lanes.map((l) => [l.key, l]));
      for (const l of lanes) {
        const active = l.rRate > 1024 || l.wRate > 1024 || l.gpuRate > 1e5;
        if (!active && !idleVis) continue;
        const isHov = hov && (hov.id === l.fromId || hov.id === l.toId);
        const dx = (l.x1 - l.x0) * 0.48;
        const cx1 = l.x0 + dx;
        const cy1 = l.y0;
        const cx2 = l.x1 - dx;
        const cy2 = l.y1;

        const baseAlpha = isHov ? 0.65 : active ? 0.34 : 0.12;
        const strokeCol = l.gpuRate > 0 ? pal.accent : l.rRate >= l.wRate ? pal.read : pal.write;
        g.save();
        g.beginPath();
        g.moveTo(l.x0, l.y0);
        g.bezierCurveTo(cx1, cy1, cx2, cy2, l.x1, l.y1);
        g.strokeStyle = active || isHov ? rgbCss(strokeCol, baseAlpha) : rgbCss(pal.textDim, baseAlpha);
        g.lineWidth = isHov ? 3 : active ? 2.2 : 1.2;
        g.stroke();

        // Bus label at midpoint (drawn later, after the devices)
        if (l.label) {
          const [mx, my] = bezierPoint(l.x0, l.y0, cx1, cy1, cx2, cy2, l.x1, l.y1, 0.5);
          busLabelDraws.push(() => {
            g.font = `600 ${fsPx("xs")}px "JetBrains Mono", Consolas, monospace`;
            const tw = g.measureText(l.label).width + 10;
            roundRect(g, mx - tw / 2, my - 8, tw, 16, 4);
            g.fillStyle = dark ? "rgba(21, 23, 32, 0.92)" : "rgba(255, 255, 255, 0.92)";
            g.fill();
            g.strokeStyle = rgbCss(l.gpuRate > 0 ? pal.accent : pal.textDim, 0.3);
            g.lineWidth = 1;
            g.stroke();
            g.fillStyle = rgbCss(l.gpuRate > 0 ? pal.accent : pal.textDim, 0.92);
            g.textAlign = "center";
            g.textBaseline = "middle";
            g.fillText(l.label, mx, my);
          });
        }
        g.restore();
      }

      // ---- Draw glowing data packets ----
      if (!rm) {
        for (const p of packetsRef.current) {
          const l = laneMap.get(p.laneKey);
          if (!l) continue;
          const dx = (l.x1 - l.x0) * 0.48;
          const [px, py] = bezierPoint(l.x0, l.y0, l.x0 + dx, l.y0, l.x1 - dx, l.y1, l.x1, l.y1, p.t);
          const col = p.kind === "read" ? pal.read : p.kind === "write" ? pal.write : pal.accent;
          g.save();
          g.beginPath();
          g.arc(px, py, p.size * 2.1, 0, Math.PI * 2);
          g.fillStyle = rgbCss(col, 0.22);
          g.fill();
          g.beginPath();
          g.arc(px, py, p.size, 0, Math.PI * 2);
          g.fillStyle = rgbCss(col, 0.95);
          g.fill();
          g.restore();
        }
      }

      // ---- Draw hardware-modeled component devices ----
      const spinPhase = isPaused || rm ? 0 : now * 0.004;
      const pcbFill = dark ? "#141824" : "#f4f6fb";
      const pcbHov = dark ? "#1c2233" : "#e8eef9";

      for (const b of boxes) {
        const isHov = hov?.id === b.id;
        g.save();
        const borderCol = b.kind === "ram" || b.kind === "gpu" ? pal.accent : b.kind === "disk" ? pal.read : pal.write;

        if (b.kind === "disk") {
          const d = ds.find((x) => `disk:${x.n}` === b.id);
          const isNvme = /nvme|pcie/i.test(`${d?.protocol ?? ""} ${d?.bus ?? ""} ${d?.link ?? ""}`);
          const activeIo = d ? d.now.r_bps + d.now.w_bps > 1024 : false;
          const ioCol = d && d.now.w_bps > d.now.r_bps ? pal.write : pal.read;
          roundRect(g, b.x, b.y, b.w, b.h, 8);
          g.fillStyle = isHov ? pcbHov : pcbFill;
          g.fill();
          g.strokeStyle = isHov ? rgbCss(pal.accent, 0.95) : rgbCss(borderCol, activeIo ? 0.6 : 0.35);
          g.lineWidth = isHov ? 1.8 : 1.1;
          g.stroke();

          // Hardware icon in its own lane on the right, under the title row, drawn to the device's real proportions
          const kind: HwIconKind = isNvme ? "m2" : isHddModel(d?.model ?? "") ? "hdd" : "ssd25";
          const sz = HW_ICON_SIZE[kind];
          const laneTop = b.y + 26;
          const laneH = b.h - 26 - 8;
          let iw = b.w * (kind === "m2" ? 0.4 : 0.3);
          let ih = (iw * sz.h) / sz.w;
          if (ih > laneH) {
            ih = laneH;
            iw = (ih * sz.w) / sz.h;
          }
          const ix = b.x + b.w - 10 - iw;
          const iy = laneTop + (laneH - ih) / 2;
          const img = hwIcon(kind);
          if (img) g.drawImage(img, ix, iy, iw, ih);

          // Activity LED
          g.beginPath();
          g.arc(b.x + 10, b.y + 14, 2.8, 0, Math.PI * 2);
          g.fillStyle = activeIo ? rgbCss(ioCol, 0.95) : rgbCss(pal.textDim, 0.3);
          g.fill();

          g.textAlign = "left";
          g.textBaseline = "top";
          g.font = `700 ${fsPx("sm")}px "Inter", "Segoe UI", system-ui, sans-serif`;
          g.fillStyle = rgbCss(pal.text, 0.96);
          g.fillText(ellipsize(g, b.title, b.w - 28), b.x + 18, b.y + 8);
          const textW = ix - b.x - 18;
          g.font = `500 ${fsPx("xs")}px "JetBrains Mono", Consolas, monospace`;
          g.fillStyle = rgbCss(pal.textDim, 0.9);
          g.fillText(ellipsize(g, b.sub, textW), b.x + 10, b.y + 27);

          if (d) {
            g.font = `600 ${fsPx("xs")}px "JetBrains Mono", Consolas, monospace`;
            const rd = `↓ ${fmtRate(d.now.r_bps)}`;
            const wr = `↑ ${fmtRate(d.now.w_bps)}`;
            if (b.h >= 66) {
              g.fillStyle = rgbCss(pal.read, 0.95);
              g.fillText(ellipsize(g, rd, textW), b.x + 10, b.y + b.h - 31);
              g.fillStyle = rgbCss(pal.write, 0.95);
              g.fillText(ellipsize(g, wr, textW), b.x + 10, b.y + b.h - 17);
            } else {
              g.fillStyle = rgbCss(pal.read, 0.95);
              g.fillText(rd, b.x + 10, b.y + b.h - 16);
              const rw = g.measureText(rd).width;
              g.fillStyle = rgbCss(pal.write, 0.95);
              g.fillText(ellipsize(g, wr, textW - rw - 10), b.x + 20 + rw, b.y + b.h - 16);
            }
          }
        } else if (b.kind === "ram") {
          // Central Hardware Hub: Motherboard / Memory Controller + DDR DIMMs + CPU/SoC die
          roundRect(g, b.x, b.y, b.w, b.h, 10);
          g.fillStyle = isHov ? pcbHov : pcbFill;
          g.fill();
          g.strokeStyle = isHov ? rgbCss(pal.accent, 0.95) : rgbCss(pal.accent, dark ? 0.42 : 0.5);
          g.lineWidth = isHov ? 2 : 1.2;
          g.stroke();

          g.textAlign = "left";
          g.textBaseline = "top";
          g.font = `700 ${fsPx("base")}px "Inter", "Segoe UI", system-ui, sans-serif`;
          g.fillStyle = rgbCss(pal.text, 0.96);
          g.fillText(ellipsize(g, b.title, b.w - 20), b.x + 12, b.y + 9);
          g.font = `500 ${fsPx("xs")}px "JetBrains Mono", Consolas, monospace`;
          g.fillStyle = rgbCss(pal.textDim, 0.9);
          g.fillText(ellipsize(g, b.sub, b.w - 20), b.x + 12, b.y + 26);

          // DDR5 module across the card, drawn to its real 133.35 x 31.25 mm proportions
          const dSz = HW_ICON_SIZE.dimm;
          const dimmX = b.x + 12;
          const dimmY = b.y + 46;
          const dimmW = b.w - 24;
          const dimmH = (dimmW * dSz.h) / dSz.w;
          const dimmImg = hwIcon("dimm");
          if (dimmImg) g.drawImage(dimmImg, dimmX, dimmY, dimmW, dimmH);

          // Memory use: in use (accent), standby file cache (read colour), free (track)
          const barY = dimmY + dimmH + 8;
          roundRect(g, dimmX, barY, dimmW, 6, 3);
          g.fillStyle = dark ? "rgba(255,255,255,0.1)" : "rgba(15,23,42,0.1)";
          g.fill();
          const fu = ramTotal > 0 ? Math.min(1, ramUsed / ramTotal) : 0;
          const fs = ramTotal > 0 ? Math.min(1 - fu, ramStandby / ramTotal) : 0;
          if (fs > 0) {
            roundRect(g, dimmX, barY, Math.max(3, (fu + fs) * dimmW), 6, 3);
            g.fillStyle = rgbCss(pal.read, 0.5);
            g.fill();
          }
          if (fu > 0) {
            roundRect(g, dimmX, barY, Math.max(3, fu * dimmW), 6, 3);
            g.fillStyle = rgbCss(pal.accent, 0.9);
            g.fill();
          }

          // CPU package (memory controller and PCIe root) beside the memory figures
          const cpuY = barY + 16;
          const cpuSize = Math.max(0, Math.min(54, b.y + b.h - 26 - cpuY));
          const cpuImg = hwIcon("cpu");
          const showCpu = !!cpuImg && cpuSize >= 28;
          if (showCpu && cpuImg) g.drawImage(cpuImg, dimmX, cpuY, cpuSize, cpuSize);
          const infoX = showCpu ? dimmX + cpuSize + 12 : dimmX;
          g.font = `500 ${fsPx("xs")}px "JetBrains Mono", Consolas, monospace`;
          g.fillStyle = rgbCss(pal.textDim, 0.92);
          // Caption baseline at the card's bottom; a figure line is drawn only while it clears the caption (no overprint on a short card).
          const captionY = b.y + b.h - 18;
          const figures = [`Standby: ${GB(ramStandby)}`, `Commit: ${GB(ramCommit)}`, `Page: ${fmtCount(lastSys?.ram.pages_per_s ?? 0)}/s`];
          figures.forEach((t, i) => {
            const lineY = cpuY + 2 + 16 * i;
            if (lineY <= captionY - 14) g.fillText(ellipsize(g, t, b.x + b.w - infoX - 8), infoX, lineY);
          });
          g.fillStyle = rgbCss(pal.accent, 0.85);
          g.font = `600 ${fsPx("xs")}px "Inter", "Segoe UI", sans-serif`;
          g.fillText("Memory Controller & PCIe Hub", b.x + 12, captionY);
        } else if (b.kind === "gpu") {
          const gpu = gpus.find((x) => `gpu:${x.luid}` === b.id);
          roundRect(g, b.x, b.y, b.w, b.h, 8);
          g.fillStyle = isHov ? pcbHov : pcbFill;
          g.fill();
          g.strokeStyle = isHov ? rgbCss(pal.accent, 0.95) : rgbCss(pal.accent, 0.48);
          g.lineWidth = isHov ? 1.8 : 1.2;
          g.stroke();

          // Graphics card icon on the right; the fan blades spin over the body at the card's fan speed
          const sz = HW_ICON_SIZE.gpu;
          const laneH = b.h - 16;
          let iw = b.w * 0.5;
          let ih = (iw * sz.h) / sz.w;
          if (ih > laneH) {
            ih = laneH;
            iw = (ih * sz.w) / sz.h;
          }
          const ix = b.x + b.w - 8 - iw;
          const iy = b.y + (b.h - ih) / 2;
          const body = hwIcon("gpu");
          const fan = hwIcon("gpuFan");
          if (body) g.drawImage(body, ix, iy, iw, ih);
          if (body && fan) {
            const s = iw / sz.w;
            const fanSpeed = gpu?.fan_pct != null ? 0.5 + (gpu.fan_pct / 100) * 2.2 : 1;
            for (const cx of GPU_FANS.cx) {
              g.save();
              g.translate(ix + cx * s, iy + GPU_FANS.cy * s);
              g.rotate(spinPhase * fanSpeed);
              g.drawImage(fan, -500 * s, -500 * s, 1000 * s, 1000 * s);
              g.restore();
            }
          }

          const tx = b.x + 12;
          const tw = ix - tx - 8;
          const ty = b.y + Math.max(0, (b.h - 70) / 2);
          g.textAlign = "left";
          g.textBaseline = "top";
          g.font = `700 ${fsPx("sm")}px "Inter", "Segoe UI", system-ui, sans-serif`;
          g.fillStyle = rgbCss(pal.text, 0.96);
          g.fillText(ellipsize(g, b.title, tw), tx, ty + 8);
          g.font = `500 ${fsPx("xs")}px "JetBrains Mono", Consolas, monospace`;
          g.fillStyle = rgbCss(pal.textDim, 0.9);
          if (gpu) {
            const busy = gpu.engines.reduce((m, e) => Math.max(m, e.util), 0);
            g.fillText(ellipsize(g, `${GB(gpu.dedicated_used)} / ${GB(gpu.vram_total)}`, tw), tx, ty + 25);
            const barY = ty + 43;
            const pct = gpu.vram_total > 0 ? Math.min(1, gpu.dedicated_used / gpu.vram_total) : 0;
            roundRect(g, tx, barY, tw, 6, 3);
            g.fillStyle = dark ? "rgba(255,255,255,0.1)" : "rgba(15,23,42,0.1)";
            g.fill();
            if (pct > 0) {
              roundRect(g, tx, barY, Math.max(3, pct * tw), 6, 3);
              g.fillStyle = rgbCss(pal.accent, 0.9);
              g.fill();
            }
            const meta = [
              `${busy.toFixed(0)}%`,
              gpu.temp_c != null ? `${gpu.temp_c.toFixed(0)}°C` : null,
              gpu.power_w != null ? `${gpu.power_w.toFixed(0)} W` : null,
            ]
              .filter(Boolean)
              .join(" · ");
            g.font = `500 ${fsPx("xs")}px "JetBrains Mono", Consolas, monospace`;
            g.fillStyle = rgbCss(pal.textDim, 0.9);
            g.fillText(ellipsize(g, meta, tw), tx, barY + 13);
          } else {
            g.fillText(ellipsize(g, b.sub, tw), tx, ty + 25);
          }
        } else {
          // Process card
          roundRect(g, b.x, b.y, b.w, b.h, 8);
          g.fillStyle = isHov ? pcbHov : pcbFill;
          g.fill();
          g.strokeStyle = isHov ? rgbCss(pal.accent, 0.95) : rgbCss(borderCol, dark ? 0.35 : 0.45);
          g.lineWidth = isHov ? 1.8 : 1;
          g.stroke();
          g.textAlign = "left";
          g.textBaseline = "top";
          g.font = `700 ${fsPx("sm")}px "Inter", "Segoe UI", system-ui, sans-serif`;
          g.fillStyle = rgbCss(pal.text, 0.96);
          g.fillText(ellipsize(g, b.title, b.w - 22), b.x + 12, b.y + 7);
          g.font = `500 ${fsPx("xs")}px "JetBrains Mono", Consolas, monospace`;
          g.fillStyle = rgbCss(pal.textDim, 0.9);
          g.fillText(ellipsize(g, b.sub, b.w - 22), b.x + 12, b.y + 23);
        }
        g.restore();
      }

      // ---- Bus labels, above the devices ----
      g.save();
      for (const draw of busLabelDraws) draw();
      g.restore();

      // ---- Floating hover tooltip ----
      if (hov && m.inside) {
        g.save();
        g.font = `500 ${fsPx("xs")}px "JetBrains Mono", Consolas, monospace`;
        const lines = hov.detail;
        const pad = 10;
        const lineH = 16;
        const tw = Math.min(340, Math.max(...lines.map((s) => g.measureText(s).width)) + pad * 2);
        const th = lines.length * lineH + pad * 2 - 2;
        const tx = Math.max(8, Math.min(W - tw - 8, m.x + 14));
        const ty = Math.max(8, Math.min(H - th - 8, m.y + 14));
        roundRect(g, tx, ty, tw, th, 8);
        g.fillStyle = dark ? "rgba(20, 23, 34, 0.96)" : "rgba(255, 255, 255, 0.97)";
        g.fill();
        g.strokeStyle = rgbCss(pal.accent, 0.65);
        g.lineWidth = 1;
        g.stroke();
        g.textAlign = "left";
        g.textBaseline = "top";
        lines.forEach((line, idx) => {
          g.fillStyle = idx === 0 ? rgbCss(pal.text, 0.98) : idx === lines.length - 1 ? rgbCss(pal.accent, 0.9) : rgbCss(pal.textDim, 0.92);
          g.fillText(ellipsize(g, line, tw - pad * 2), tx + pad, ty + pad + idx * lineH);
        });
        g.restore();
      }
    };

    raf = requestAnimationFrame(frame);
    return () => {
      cancelAnimationFrame(raf);
      ro.disconnect();
    };
  }, []);

  const lastSys = sys.length ? sys[sys.length - 1] : null;
  const ramPct = lastSys && lastSys.ram.total > 0 ? ((lastSys.ram.in_use / lastSys.ram.total) * 100).toFixed(0) : "–";
  const gpuBusy = lastSys?.gpus[0] ? lastSys.gpus[0].engines.reduce((m, e) => Math.max(m, e.util), 0).toFixed(0) : "–";

  return (
    <div className="sf-view" role="region" aria-label="System data flow visualizer">
      <div className="sf-bar">
        <b>System Data Flow</b>
        <span className="mono read small">↓ {fmtRate(totals?.r_bps ?? 0)}</span>
        <span className="mono write small">↑ {fmtRate(totals?.w_bps ?? 0)}</span>
        <span className="mono dim small">RAM {ramPct}%</span>
        <span className="mono dim small">GPU {gpuBusy}%</span>
        <span className="dim small sf-legend">
          Cyan = Reads · Amber = Writes · Gold = PCIe / GPU · Click any component to inspect
        </span>
        <div className="sf-tools">
          <label className="ft-chk small">
            <input type="checkbox" checked={showIdle} onChange={(e) => setShowIdle(e.target.checked)} />
            Show idle buses
          </label>
          <button className={"btn" + (paused ? " active" : "")} onClick={() => setPaused((p) => !p)}>
            {paused ? "▶ Resume" : "❚❚ Pause"}
          </button>
          <ChartExport
            title="System data flow"
            formats={["png"]}
            rows={() => ({
              headers: ["Drive", "Model", "Read (B/s)", "Write (B/s)", "Avg QD", "Busy (%)", "Temp (°C)", "System RAM %", "GPU %", "Show idle"],
              rows: disks.map((d) => [
                d.letters.join(" ") || `Drive ${d.n}`,
                d.model,
                csvCell(d.now.r_bps),
                csvCell(d.now.w_bps),
                csvCell(d.now.qd_avg),
                csvCell(d.busy),
                csvCell(d.health?.temp_c),
                ramPct,
                gpuBusy,
                showIdle ? "true" : "false",
              ]),
            })}
          />
        </div>
      </div>
      <div className="sf-canvas-wrap" ref={wrapRef}>
        <canvas
          ref={cvRef}
          role="img"
          aria-label="System data flow: storage drives, system memory and CPU processes with GPU; reads in cyan, writes in amber"
          onMouseMove={(e) => {
            const r = e.currentTarget.getBoundingClientRect();
            mouseRef.current = { x: e.clientX - r.left, y: e.clientY - r.top, inside: true };
          }}
          onMouseLeave={() => {
            mouseRef.current.inside = false;
          }}
          onClick={() => {
            hoverBoxRef.current?.action?.();
          }}
        />
      </div>
    </div>
  );
}
