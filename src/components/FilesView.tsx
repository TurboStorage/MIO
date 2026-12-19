import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { api } from "../api";
import type { DirSize, DriveInfo, FsEntry, RankRow, Scope } from "../types";
import { baseName, fmtBinBytes, fmtBytes, fmtCount, fmtRate, isOpenable } from "../format";
import { fmtCapacity } from "../driveCapacity";
import { downloadCsv } from "../exportCsv";
import { SCOPE_LABEL } from "./rankings/shared";
import { unresolvedNodeLabel } from "./charts/viz/flow/shared";
import { activePathParts, joinActivePath, normDrive } from "../drivePick";

/**
 * File tree: two modes in one branch view.
 * - "All files" (default): real on-disk folders and files loaded lazily on expand (< 5 ms), with an optional
 *   parallel "Scan folder sizes" pass and live/session I/O activity overlaid on every folder and file.
 * - "Active I/O": only files that had read/write activity in the selected time window (ETW / history.db).
 */

interface TNode {
  p: string;
  n: string;
  file: boolean;
  size: number;
  total: number;
  virtualMount?: boolean;
  rb: number;
  wb: number;
  ops: number;
  files: number;
  folders: number;
  hr: number;
  hw: number;
  kids: TNode[];
}

type Mode = "disk" | "active";
type Sort = "size" | "data" | "speed" | "files" | "ops" | "name";
const SORTS_DISK: [Sort, string][] = [
  ["size", "Size on drive"],
  ["name", "Name"],
  ["data", "Data moved"],
  ["speed", "Speed now"],
  ["files", "File count"],
];
const SORTS_ACTIVE: [Sort, string][] = [
  ["data", "Data moved"],
  ["speed", "Speed now"],
  ["files", "File count"],
  ["ops", "Operations"],
  ["name", "Name"],
];
const ROW = 26;

function buildActive(rows: RankRow[], focus: string): TNode {
  const root: TNode = { p: focus, n: focus || "This PC", file: false, size: 0, total: 0, rb: 0, wb: 0, ops: 0, files: 0, folders: 0, hr: 0, hw: 0, kids: [] };
  const idx = new Map<string, TNode>([[focus, root]]);
  for (const r of rows) {
    const parts = activePathParts(r.k, focus);
    if (!parts.length) continue;
    let cur = root;
    let path = focus || (r.k.startsWith("/") ? "/" : "");
    for (let i = 0; i < parts.length; i++) {
      path = joinActivePath(path, parts[i]);
      const leaf = i === parts.length - 1;
      let n = idx.get(path);
      if (!n) {
        n = { p: path, n: parts[i], file: leaf, size: 0, total: 0, rb: 0, wb: 0, ops: 0, files: 0, folders: 0, hr: 0, hw: 0, kids: [] };
        idx.set(path, n);
        cur.kids.push(n);
        if (!leaf) cur.folders++;
      }
      n.rb += r.rb;
      n.wb += r.wb;
      n.ops += r.ops;
      n.hr += r.hr;
      n.hw += r.hw;
      if (leaf) n.files = 1;
      else n.files += 1;
      cur = n;
    }
    root.rb += r.rb;
    root.wb += r.wb;
    root.ops += r.ops;
    root.hr += r.hr;
    root.hw += r.hw;
    root.files++;
  }
  const count = (n: TNode): number => {
    let c = 0;
    for (const k of n.kids) if (!k.file) c += 1 + count(k);
    n.folders = c;
    return c;
  };
  count(root);
  return root;
}

interface Flat {
  n: TNode;
  depth: number;
  guides: ("v" | "")[];
  last: boolean;
}

export default function FilesView({
  scope,
  focus,
  drivePick: drivePickRaw = "",
  onPath,
  onContext,
}: {
  scope: Scope;
  focus: string;
  /** The drive picked in the app's drive strip ("" = all drives): the strip is the only drive picker. */
  drivePick?: string;
  onPath: (p: string, isFile: boolean) => void;
  onContext: (p: string, isFile: boolean, x: number, y: number) => void;
}) {
  const [mode, setMode] = useState<Mode>("active");
  const [rows, setRows] = useState<RankRow[] | null>(null);
  const [err, setErr] = useState<string | null>(null);
  const [open, setOpen] = useState<Set<string>>(() => new Set([""]));
  const [sort, setSort] = useState<Sort>("data");
  const [showFiles, setShowFiles] = useState(true);
  const [q, setQ] = useState("");
  const [sel, setSel] = useState<string | null>(null);
  const drivePick = normDrive(drivePickRaw);
  const [driveInfo, setDriveInfo] = useState<DriveInfo[]>([]);
  const [collapsedDrives, setCollapsedDrives] = useState<Set<string>>(() => new Set());
  const [scrollTop, setScrollTop] = useState(0);
  const [h, setH] = useState(400);
  const seeded = useRef("");
  const box = useRef<HTMLDivElement>(null);
  const mounted = useRef(true);

  const effectiveFocus = focus || drivePick;

  useEffect(() => {
    let alive = true;
    const loadDrives = () => api.drives().then((d) => alive && setDriveInfo(d)).catch(() => {});
    loadDrives();
    const id = setInterval(loadDrives, 10_000);
    return () => {
      alive = false;
      clearInterval(id);
    };
  }, []);

  useEffect(() => {
    mounted.current = true;
    return () => {
      mounted.current = false;
    };
  }, []);

  useEffect(() => {
    setScrollTop(0);
    if (box.current) box.current.scrollTop = 0;
  }, [mode, effectiveFocus, q, sort, showFiles]);

  // Disk-browser state (lazy directory cache + optional recursive size cache)
  const [dirMap, setDirMap] = useState<Map<string, FsEntry[]>>(() => new Map());
  const [sizeMap, setSizeMap] = useState<Map<string, DirSize>>(() => new Map());
  const [loadingDir, setLoadingDir] = useState<string | null>(null);
  const [scanning, setScanning] = useState<string | null>(null);

  const loadDir = useCallback((path: string) => {
    setLoadingDir(path || "root");
    return api
      .fsList(path)
      .then((list) => {
        if (!mounted.current) return;
        setDirMap((prev) => {
          const next = new Map(prev);
          next.set(path, list);
          return next;
        });
        setErr(null);
      })
      .catch((e) => {
        if (!mounted.current) return;
        setErr(String(e));
      })
      .finally(() => {
        if (!mounted.current) return;
        setLoadingDir((cur) => (cur === (path || "root") ? null : cur));
      });
  }, []);

  // Load initial directory in All-files mode whenever effectiveFocus changes
  useEffect(() => {
    if (mode !== "disk") return;
    setOpen(new Set([effectiveFocus]));
    setErr(null);
    void loadDir(effectiveFocus);
  }, [mode, effectiveFocus, loadDir]);

  // Poll live/session I/O rankings in BOTH modes so All files overlays real active I/O & GB write wear,
  // and Active I/O always stays fresh.
  useEffect(() => {
    let live = true;
    let timer: ReturnType<typeof setTimeout> | null = null;
    const load = () => {
      api
        .rankings(scope, "files", effectiveFocus, 4000)
        .then((r) => {
          if (!live) return;
          setRows(r.rows);
          if (mode === "active") setErr(null);
        })
        .catch((e) => {
          if (!live) return;
          if (mode === "active") setErr(String(e));
        })
        .finally(() => {
          const delay = scope === "24h" ? 20_000 : scope === "1h" ? 10_000 : 3_000;
          if (live) timer = setTimeout(load, delay);
        });
    };
    if (mode === "active") {
      setRows(null);
      setErr(null);
    }
    load();
    return () => {
      live = false;
      if (timer) clearTimeout(timer);
    };
  }, [mode, scope, effectiveFocus]);

  // Roll up live/session rankings by normalized lowercase path so every drive, folder, and file
  // in All files mode displays current Active I/O and cumulative Write GB wear.
  const ioOverlay = useMemo(() => {
    const map = new Map<string, { rb: number; wb: number; ops: number; hr: number; hw: number }>();
    if (!rows?.length) return map;
    const normKey = (p: string) => p.replace(/\\/g, "/").replace(/\/+$/, "").toLowerCase();
    const add = (key: string, r: RankRow) => {
      let cur = map.get(key);
      if (!cur) {
        cur = { rb: 0, wb: 0, ops: 0, hr: 0, hw: 0 };
        map.set(key, cur);
      }
      cur.rb += r.rb;
      cur.wb += r.wb;
      cur.ops += r.ops;
      cur.hr += r.hr;
      cur.hw += r.hw;
    };
    for (const r of rows) {
      const parts = activePathParts(r.k, "");
      if (!parts.length) continue;
      let path = r.k.startsWith("/") ? "/" : "";
      for (let i = 0; i < parts.length; i++) {
        path = joinActivePath(path, parts[i]);
        add(normKey(path), r);
      }
    }
    return map;
  }, [rows]);

  const diskRoot = useMemo(() => {
    if (mode !== "disk") return null;
    const normKey = (p: string) => p.replace(/\\/g, "/").replace(/\/+$/, "").toLowerCase();
    const kidsOf = (p: string): TNode[] => {
      const list = dirMap.get(p);
      if (!list) return [];
      return list.map((e) => {
        const sc = sizeMap.get(e.path);
        const ov = ioOverlay.get(normKey(e.path));
        const size = e.is_dir ? (sc ? sc.size : e.size) : e.size;
        return {
          p: e.path,
          n: e.name,
          file: !e.is_dir,
          size,
          total: e.total,
          virtualMount: e.virtual_mount,
          rb: Math.max(e.rb, ov?.rb ?? 0),
          wb: Math.max(e.wb, ov?.wb ?? 0),
          ops: Math.max(e.ops, ov?.ops ?? 0),
          files: sc ? sc.files : e.is_dir ? 0 : 1,
          folders: sc ? sc.folders : 0,
          hr: Math.max(e.hr, ov?.hr ?? 0),
          hw: Math.max(e.hw, ov?.hw ?? 0),
          kids: e.is_dir && open.has(e.path) ? kidsOf(e.path) : [],
        };
      });
    };
    const kids = kidsOf(effectiveFocus);
    if (!dirMap.has(effectiveFocus)) return null;
    const root: TNode = {
      p: effectiveFocus,
      n: effectiveFocus || "This PC",
      file: false,
      size: kids.reduce((a, k) => a + (k.virtualMount ? 0 : k.size), 0),
      total: kids.reduce((a, k) => a + (k.virtualMount ? 0 : k.total || k.size), 0),
      rb: kids.reduce((a, k) => a + k.rb, 0),
      wb: kids.reduce((a, k) => a + k.wb, 0),
      ops: kids.reduce((a, k) => a + k.ops, 0),
      files: kids.filter((k) => k.file).length,
      folders: kids.filter((k) => !k.file).length,
      hr: kids.reduce((a, k) => a + k.hr, 0),
      hw: kids.reduce((a, k) => a + k.hw, 0),
      kids,
    };
    return root;
  }, [mode, dirMap, sizeMap, ioOverlay, open, effectiveFocus]);

  const activeRoot = useMemo(() => (mode === "active" && rows ? buildActive(rows, effectiveFocus) : null), [mode, rows, effectiveFocus]);
  const root = mode === "disk" ? diskRoot : activeRoot;

  const key = (n: TNode) =>
    sort === "size" ? n.size : sort === "data" ? n.rb + n.wb : sort === "speed" ? n.hr + n.hw : sort === "files" ? n.files : sort === "ops" ? n.ops : 0;
  const cmp = useCallback(
    (a: TNode, b: TNode) => {
      if (mode === "disk" && sort === "name" && a.file !== b.file) return a.file ? 1 : -1;
      if (mode === "disk" && sort === "size" && a.size === 0 && b.size === 0 && a.file !== b.file) return a.file ? 1 : -1;
      return sort === "name" ? a.n.localeCompare(b.n) : key(b) - key(a) || a.n.localeCompare(b.n);
    },
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [sort, mode],
  );

  // Open every active drive root plus the busiest branches when Active I/O data arrives.
  const hot = useCallback((r: TNode, into: Set<string>) => {
    const tot = r.rb + r.wb || 1;
    const go = (n: TNode, depth: number) => {
      if (n.file || depth > 4) return;
      into.add(n.p);
      const kids = [...n.kids].sort((a, b) => b.rb + b.wb - (a.rb + a.wb));
      if (depth === 0) {
        // Always open every drive root in Active I/O mode so no drive card looks empty.
        for (const k of kids) if (!k.file) go(k, 1);
        return;
      }
      for (const k of kids.slice(0, 3)) if ((k.rb + k.wb) / tot > 0.02 && !k.file) go(k, depth + 1);
    };
    go(r, 0);
  }, []);
  useEffect(() => {
    if (mode !== "active" || !activeRoot || seeded.current === scope + "|" + effectiveFocus || !activeRoot.kids.length) return;
    seeded.current = scope + "|" + effectiveFocus;
    const s = new Set<string>();
    hot(activeRoot, s);
    setOpen(s);
    setCollapsedDrives(new Set());
  }, [mode, activeRoot, scope, effectiveFocus, hot]);

  const flattenTree = useCallback(
    (r: TNode | null): Flat[] => {
      if (!r) return [];
      const ql = q.trim().toLowerCase();
      const out: Flat[] = [];
      const matches = (n: TNode): boolean => n.p.toLowerCase().includes(ql) || n.n.toLowerCase().includes(ql) || n.kids.some(matches);
      const walk = (n: TNode, depth: number, guides: ("v" | "")[], last: boolean) => {
        out.push({ n, depth, guides, last });
        if (n.file || (!ql && !open.has(n.p))) return;
        const kids = n.kids.filter((k) => (showFiles || !k.file) && (!ql || matches(k))).sort(cmp);
        kids.forEach((k, i) => walk(k, depth + 1, depth === 0 ? [] : [...guides, last ? "" : "v"], i === kids.length - 1));
      };
      walk(r, 0, [], true);
      return out;
    },
    [q, open, showFiles, cmp],
  );

  const ql = q.trim().toLowerCase();
  const flat = useMemo(() => flattenTree(root), [root, flattenTree]);
  const isAllDrivesMode = effectiveFocus === "";
  const driveNodes = useMemo(() => {
    if (!isAllDrivesMode || !root) return [];
    const list = [...root.kids].sort((a, b) => a.p.localeCompare(b.p));
    return list.filter((d) => {
      if (!ql) return true;
      const matches = (n: TNode): boolean => n.p.toLowerCase().includes(ql) || n.n.toLowerCase().includes(ql) || n.kids.some(matches);
      return matches(d);
    });
  }, [isAllDrivesMode, root, ql]);

  useEffect(() => {
    const el = box.current;
    if (!el) return;
    const obs = new ResizeObserver(() => setH(el.clientHeight));
    obs.observe(el);
    setH(el.clientHeight);
    return () => obs.disconnect();
  }, [root != null]);

  const toggle = (p: string) => {
    const willOpen = !open.has(p);
    setOpen((o) => {
      const s = new Set(o);
      if (s.has(p)) s.delete(p);
      else s.add(p);
      return s;
    });
    if (mode === "disk" && willOpen && !dirMap.has(p)) {
      void loadDir(p);
    }
  };

  const scanTarget = useMemo(() => {
    if (sel && !flat.find((f) => f.n.p === sel)?.n.file) return sel;
    if (effectiveFocus) return effectiveFocus;
    for (const p of open) if (p) return p;
    return "";
  }, [sel, flat, effectiveFocus, open]);

  const scanSizesFor = (target: string) => {
    if (!target || scanning) return;
    setScanning(target);
    if (!dirMap.has(target)) void loadDir(target);
    setOpen((o) => new Set([...o, target]));
    api
      .fsDirSizes(target)
      .then((list) => {
        if (!mounted.current) return;
        setSizeMap((prev) => {
          const next = new Map(prev);
          for (const d of list) next.set(d.path, d);
          return next;
        });
      })
      .catch((e) => {
        if (!mounted.current) return;
        setErr(String(e));
      })
      .finally(() => {
        if (!mounted.current) return;
        setScanning(null);
      });
  };
  const scanSizes = () => scanSizesFor(scanTarget);

  const allFolders = (r: TNode, into: Set<string>) => {
    if (r.file) return;
    into.add(r.p);
    r.kids.forEach((k) => allFolders(k, into));
  };

  const switchMode = (m: Mode) => {
    setMode(m);
    setSort(m === "disk" ? "size" : "data");
    setSel(null);
    setErr(null);
  };

  const driveMetaMap = useMemo(() => {
    const m = new Map<string, DriveInfo>();
    for (const d of driveInfo) m.set(normDrive(d.d), d);
    return m;
  }, [driveInfo]);

  const barHeader = (
    <div className="ft-bar">
      <div className="ft-sum mono">
        <div className="seg small" role="group" aria-label="File tree mode">
          <button className={mode === "active" ? "on" : ""} onClick={() => switchMode("active")}>
            Active I/O
          </button>
          <button className={mode === "disk" ? "on" : ""} onClick={() => switchMode("disk")}>
            All files
          </button>
        </div>
        {root && (
          <>
            <span>
              <b>{fmtCount(root.folders)}</b> folders
            </span>
            <span>
              <b>{fmtCount(root.files)}</b> files
            </span>
            <span className="read">↓ {fmtBytes(root.rb)}</span>
            <span className="write">↑ {fmtBytes(root.wb)}</span>
            {mode === "active" && <span className="dim">{SCOPE_LABEL[scope]}</span>}
            {mode === "disk" && loadingDir && <span className="dim">reading {loadingDir}…</span>}
            {mode === "disk" && scanning && <span className="dim">scanning sizes in {scanning}…</span>}
          </>
        )}
      </div>
      <div className="ft-tools">
        <input className="ft-q" placeholder="Filter paths…" value={q} onChange={(e) => setQ(e.target.value)} aria-label="Filter paths" />
        <label className="ft-sort">
          Sort
          <select value={sort} onChange={(e) => setSort(e.target.value as Sort)}>
            {(mode === "disk" ? SORTS_DISK : SORTS_ACTIVE).map(([k, l]) => (
              <option key={k} value={k}>
                {l}
              </option>
            ))}
          </select>
        </label>
        <label className="ft-chk">
          <input type="checkbox" checked={showFiles} onChange={(e) => setShowFiles(e.target.checked)} /> Files
        </label>
        {mode === "disk" ? (
          <>
            <button className="btn" onClick={scanSizes} disabled={!scanTarget || !!scanning} title="Calculate recursive folder sizes for the selected or open folder">
              {scanning ? "Scanning…" : `Scan sizes${scanTarget ? ` (${baseName(scanTarget) || scanTarget})` : ""}`}
            </button>
            <button className="btn" onClick={() => void loadDir(effectiveFocus)}>
              Refresh
            </button>
            <button className="btn" onClick={() => setOpen(new Set([effectiveFocus]))}>
              Close all
            </button>
          </>
        ) : (
          root && (
            <>
              <button
                className="btn"
                onClick={() => {
                  const s = new Set<string>();
                  hot(root, s);
                  setOpen(s);
                }}
              >
                Open busiest
              </button>
              <button
                className="btn"
                onClick={() => {
                  const s = new Set<string>();
                  allFolders(root, s);
                  setOpen(s);
                }}
              >
                Open all
              </button>
              <button className="btn" onClick={() => setOpen(new Set([root.p]))}>
                Close all
              </button>
            </>
          )
        )}
        <button
          className="btn"
          title="Export to CSV"
          disabled={flat.length === 0}
          onClick={() =>
            downloadCsv(
              `mapio-files-${mode}`,
              ["path", "name", "type", "depth", "size_bytes", "total_bytes", "read_bytes", "write_bytes", "files", "folders", "ops", "speed_bps"],
              flat.map((f) => [
                f.n.p,
                f.n.n,
                f.n.file ? "file" : "folder",
                f.depth,
                f.n.size,
                f.n.total,
                f.n.rb,
                f.n.wb,
                f.n.files,
                f.n.folders,
                f.n.ops,
                Math.round(f.n.hr + f.n.hw),
              ]),
            )
          }
        >
          Export CSV
        </button>
      </div>
    </div>
  );

  if (!root) {
    return (
      <div className="ft-view" role="region" aria-label="File tree">
        {barHeader}
        <div className="ft-empty dim">{err ? `Could not load file tree: ${err}` : "Loading the file tree…"}</div>
      </div>
    );
  }
  if (mode === "active" && !root.kids.length) {
    return (
      <div className="ft-view" role="region" aria-label="File tree">
        {barHeader}
        <div className="ft-empty">
          <p>No file activity {focus ? "in this folder " : ""}yet for {SCOPE_LABEL[scope]}.</p>
          <p className="dim">Switch to “All files” above to browse everything on drive.</p>
        </div>
      </div>
    );
  }

  const maxBar =
    mode === "disk"
      ? Math.max(1, ...flat.slice(1).map((f) => f.n.size))
      : Math.max(1, ...root.kids.map((k) => k.rb + k.wb));
  const total = root.rb + root.wb || 1;
  const from = Math.max(0, Math.floor(scrollTop / ROW) - 6);
  const to = Math.min(flat.length, Math.ceil((scrollTop + h) / ROW) + 6);

  const renderRow = (f: Flat, idx: number, rowsList: Flat[], maxBarVal: number, totalVal: number, positioned: boolean) => {
    const n = f.n;
    const data = n.rb + n.wb;
    const hasVisibleKids = (rowsList[idx + 1]?.depth ?? 0) > f.depth;
    const isOpen = open.has(n.p) || (!!ql && !n.file && hasVisibleKids);
    const rate = n.hr + n.hw;
    const pctDisk = n.total > 0 ? (n.size / n.total) * 100 : (n.size / maxBarVal) * 100;
    return (
      <div
        key={n.p || "root"}
        className={"ft-row" + (sel === n.p ? " sel" : "") + (n.file ? " file" : "") + (rate > 1024 ? " hot" : "")}
        style={positioned ? { top: idx * ROW, height: ROW } : { position: "relative", height: ROW }}
        onClick={() => setSel(n.p)}
        onDoubleClick={() => (n.file ? isOpenable(n.p) && api.openPath(n.p).catch((e) => setErr(`Cannot open ${n.n}: ${e}`)) : mode === "disk" ? toggle(n.p) : onPath(n.p, false))}
        onContextMenu={(e) => {
          e.preventDefault();
          setSel(n.p);
          onContext(n.p, n.file, e.clientX, e.clientY);
        }}
        title={n.p}
      >
        <span className="c-name">
          {f.depth > 0 && f.guides.map((g, gi) => <i key={gi} className={"tg" + (g ? " v" : "")} />)}
          {f.depth > 0 && <i className={"tg " + (f.last ? "e" : "t")} />}
          {n.file ? (
            <i className="tg-c" />
          ) : (
            <button className={"tg-c btn-c" + (isOpen ? " open" : "")} onClick={(e) => (e.stopPropagation(), toggle(n.p))} aria-label={isOpen ? "Close" : "Open"} aria-expanded={isOpen}>
              ▸
            </button>
          )}
          <span className={"ic " + (n.file ? "f" : "d")} aria-hidden />
          <span className="nm">{n.n}</span>
          {!n.file && f.depth > 0 && n.files > 0 && <span className="cnt dim">{fmtCount(n.files)}</span>}
        </span>
        {mode === "disk" ? (
          <>
            <span className="c-bar" title={n.virtualMount ? "Virtual/cloud mount (backed by host drive — not counted in This PC total)" : n.total > 0 ? `${fmtBytes(n.size)} used / ${fmtBytes(n.total)} raw (${fmtBinBytes(n.total)} usable, ${pctDisk.toFixed(0)}%)` : n.size > 0 ? `${fmtBytes(n.size)} (${fmtBinBytes(n.size)})` : "Click Scan sizes to measure folder"}>
              {!n.virtualMount && <i className="r" style={{ width: `${Math.min(100, pctDisk)}%` }} />}
            </span>
            <span className="c-num mono" title={n.virtualMount ? "Backed by host drive — not additive storage" : n.total > 0 ? `${fmtBytes(n.size)} used (${fmtBinBytes(n.size)}) / ${fmtBytes(n.total)} raw (${fmtBinBytes(n.total)})` : undefined}>
              {n.virtualMount ? "virtual mount" : n.total > 0 ? `${fmtBytes(n.size)} / ${fmtBytes(n.total)}` : n.size > 0 ? fmtBytes(n.size) : n.file ? "0 B" : "–"}
            </span>
            <span className="c-num mono write" title={`Write wear: ${fmtBytes(n.wb)} (${(n.wb / 1e9).toFixed(3)} GB) · Read: ${fmtBytes(n.rb)}`}>
              {n.wb > 0 ? `${(n.wb / 1e9) >= 0.01 ? `${(n.wb / 1e9).toFixed(2)} GB` : fmtBytes(n.wb)}` : n.rb > 0 ? `↓ ${fmtBytes(n.rb)}` : "–"}
            </span>
          </>
        ) : (
          <>
            <span className="c-bar" title={`${((data / totalVal) * 100).toFixed(1)}% of everything shown`}>
              <i className="r" style={{ width: `${(n.rb / maxBarVal) * 100}%` }} />
              <i className="w" style={{ width: `${(n.wb / maxBarVal) * 100}%` }} />
            </span>
            <span className="c-num mono read">{n.rb ? fmtBytes(n.rb) : "–"}</span>
            <span className="c-num mono write" title={`Write wear: ${(n.wb / 1e9).toFixed(3)} GB`}>
              {n.wb > 0 ? ((n.wb / 1e9) >= 0.01 ? `${(n.wb / 1e9).toFixed(2)} GB` : fmtBytes(n.wb)) : "–"}
            </span>
          </>
        )}
        <span className="c-num mono dim">{n.file ? "" : n.files > 0 ? fmtCount(n.files) : ""}</span>
        <span className="c-num mono dim">{n.file ? "" : n.folders > 0 ? fmtCount(n.folders) : ""}</span>
        <span className="c-num mono dim">{n.ops ? fmtCount(n.ops) : ""}</span>
        <span className={"c-num mono" + (rate > 1024 ? " live" : " dim")}>{rate > 1024 ? fmtRate(rate) : ""}</span>
      </div>
    );
  };

  if (isAllDrivesMode) {
    return (
      <div className="ft-view" role="region" aria-label="File tree">
        {barHeader}
        {err && <div className="sys-alert-item">{err}</div>}
        <div className="ft-drive-cards">
          {driveNodes.map((dn) => {
            const key = normDrive(dn.p);
            const meta = driveMetaMap.get(key);
            const isCollapsed = collapsedDrives.has(key);
            const isExpandedInTree = open.has(dn.p);
            if (!isCollapsed && !isExpandedInTree && mode === "disk" && !dirMap.has(dn.p)) {
              // Lazy-load drive root on expand
            }
            const used = meta ? Math.max(0, meta.total - meta.free) : dn.size;
            const totalCap = meta ? meta.total : dn.total;
            const pct = totalCap > 0 ? Math.min(100, (used / totalCap) * 100) : 0;
            const rate = dn.hr + dn.hw;
            const dFlat = isCollapsed ? [] : flattenTree(dn).slice(1); // children of this drive
            const dMaxBar =
              mode === "disk"
                ? Math.max(1, ...dFlat.map((f) => f.n.size))
                : Math.max(1, ...dn.kids.map((k) => k.rb + k.wb));
            const dTotal = dn.rb + dn.wb || 1;
            return (
              <section key={dn.p} className="ft-drive-card">
                <header
                  className="ft-drive-head"
                  onClick={() => {
                    setCollapsedDrives((prev) => {
                      const next = new Set(prev);
                      if (next.has(key)) next.delete(key);
                      else next.add(key);
                      return next;
                    });
                    if (mode === "disk" && !open.has(dn.p)) {
                      setOpen((o) => new Set([...o, dn.p]));
                      if (!dirMap.has(dn.p)) void loadDir(dn.p);
                    }
                  }}
                >
                  <button
                    className={"tg-c btn-c" + (!isCollapsed ? " open" : "")}
                    aria-label={isCollapsed ? "Expand drive" : "Collapse drive"}
                    onClick={(e) => {
                      e.stopPropagation();
                      setCollapsedDrives((prev) => {
                        const next = new Set(prev);
                        if (next.has(key)) next.delete(key);
                        else next.add(key);
                        return next;
                      });
                      if (mode === "disk" && !open.has(dn.p)) {
                        setOpen((o) => new Set([...o, dn.p]));
                        if (!dirMap.has(dn.p)) void loadDir(dn.p);
                      }
                    }}
                  >
                    ▸
                  </button>
                  <b className="ft-dh-letter">{unresolvedNodeLabel(dn.p, dn.p)}</b>
                  <span className="ft-dh-label">{meta?.label || (dn.virtualMount ? "Virtual drive" : "Local Disk")}</span>
                  {meta?.iface && <span className="dk-tag">{meta.iface}</span>}
                  {dn.virtualMount && <span className="dk-tag">VIRTUAL</span>}
                  <div className="ft-dh-cap">
                    {!dn.virtualMount && totalCap > 0 ? (
                      <>
                        <span className="ft-dc-bar wide">
                          <i style={{ width: `${pct}%` }} />
                        </span>
                        <span className="mono dim">
                          {fmtCapacity(used)} / {fmtCapacity(totalCap)} ({pct.toFixed(0)}%)
                        </span>
                      </>
                    ) : (
                      <span className="dim">virtual mount</span>
                    )}
                  </div>
                  <div className="ft-dh-io mono">
                    <span className="read" title="Cumulative reads in window">↓ {fmtBytes(dn.rb)}</span>
                    <span className="write" title="Cumulative writes / SSD GB wear in window">
                      ↑ {dn.wb >= 1e7 ? `${(dn.wb / 1e9).toFixed(2)} GB wear` : fmtBytes(dn.wb)}
                    </span>
                    {rate > 1024 && <span className="live">{fmtRate(rate)}</span>}
                  </div>
                  <div className="ft-dh-actions" onClick={(e) => e.stopPropagation()}>
                    {mode === "disk" && (
                      <button className="btn end-mini" onClick={() => scanSizesFor(dn.p)} disabled={!!scanning}>
                        Scan
                      </button>
                    )}
                    <button className="btn end-mini" onClick={() => onPath(key, false)}>
                      Focus
                    </button>
                  </div>
                </header>
                {!isCollapsed && (
                  <div className="ft-drive-body">
                    {!isExpandedInTree && mode === "disk" && !ql ? (
                      <div className="ft-drive-hint dim">
                        <button
                          className="btn"
                          onClick={() => {
                            setOpen((o) => new Set([...o, dn.p]));
                            if (!dirMap.has(dn.p)) void loadDir(dn.p);
                          }}
                        >
                          Browse {dn.p} folders
                        </button>
                      </div>
                    ) : dFlat.length === 0 ? (
                      <div className="ft-drive-hint dim">{loadingDir === dn.p ? `Reading ${dn.p}…` : "No items match filter."}</div>
                    ) : (
                      <div className="ft-drive-rows">
                        <div className="ft-head">
                          <span className="c-name">Folder / file</span>
                          <span className="c-bar">{mode === "disk" ? "Capacity" : "Share of I/O"}</span>
                          <span className="c-num read">{mode === "disk" ? "Used / raw" : "Read"}</span>
                          <span className="c-num write">{mode === "disk" ? "Write wear" : "Write wear"}</span>
                          <span className="c-num">Files</span>
                          <span className="c-num">Folders</span>
                          <span className="c-num">Ops</span>
                          <span className="c-num">Speed now</span>
                        </div>
                        {dFlat.map((f, i) => renderRow({ ...f, depth: Math.max(0, f.depth - 1), guides: f.guides.slice(1) }, i, dFlat, dMaxBar, dTotal, false))}
                      </div>
                    )}
                  </div>
                )}
              </section>
            );
          })}
        </div>
      </div>
    );
  }

  return (
    <div className="ft-view" role="region" aria-label="File tree">
      {barHeader}
      {err && <div className="sys-alert-item">{err}</div>}
      <div className="ft-scroll">
        <div
          className="ft-body"
          ref={box}
          style={{ overflowX: "auto", overflowY: "auto" }}
          onScroll={(e) => setScrollTop(e.currentTarget.scrollTop)}
        >
          <div className="ft-head" style={{ position: "sticky", top: 0, zIndex: 2, background: "var(--glass)" }}>
            <span className="c-name">Folder / file</span>
            <span className="c-bar">{mode === "disk" ? "Capacity" : "Share of data"}</span>
            <span className="c-num read">{mode === "disk" ? "Used / raw" : "Read"}</span>
            <span className="c-num write">{mode === "disk" ? "Write wear" : "Write wear"}</span>
            <span className="c-num">Files</span>
            <span className="c-num">Folders</span>
            <span className="c-num">Ops</span>
            <span className="c-num">Speed now</span>
          </div>
          <div style={{ height: flat.length * ROW, position: "relative" }}>
            {flat.slice(from, to).map((f, i) => renderRow(f, from + i, flat, maxBar, total, true))}
          </div>
        </div>
      </div>
    </div>
  );
}
