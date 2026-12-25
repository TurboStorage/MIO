// Drive probe snapshot: pure helpers for the probe cards (no React, no I/O).
// The shape mirrors `bench::probe_record::ProbeSnapshot` (src-tauri/src/bench/probe_record.rs). Every field is
// optional: a field the probe did not read is missing, and it shows as "not recorded".

export const NOT_RECORDED = "not recorded";

/**
 * What the drive probe is called for a disk row shown on the Drive page: its label, and the disk argument the backend
 * takes when there is no volume to name (the Windows disk number, or the Linux namespace path such as /dev/nvme0n1).
 */
export function diskProbeArgs(d: { n: number; letters: string[]; dev?: string }): { target: string; disk: string } {
  return { target: d.letters.join(" ") || `Drive ${d.n}`, disk: d.dev || String(d.n) };
}

/**
 * The probes the Drive page shows for Linux block disks when there are no disk frames (no Windows disk stream): one per
 * whole disk, named by its /dev path. With any disk frame present, nothing extra is shown.
 */
export function bareBlockProbes(frames: unknown[], blocks: { name: string; dev: string }[]): { target: string; disk: string }[] {
  return frames.length ? [] : blocks.map((b) => ({ target: b.name, disk: b.dev }));
}

export type Attr<T> = { Value: T } | { Unknown: string };

export type ProbeIdentify = {
  vid: number; ssvid: number; serial: string; model: string; firmware: string; cntlid: number;
  tnvmcap: number; nn: number; oncs: number; oacs: number; sanicap?: number; wctemp: number; cctemp: number; vwc: number;
};
export type ProbeLbaFormat = { ms: number; lbads: number; rp: number };
export type ProbeNamespace = {
  nsze: number; ncap: number; nuse: number; nsfeat: number; nlbaf: number; flbas: number; dlfeat: number;
  lbaf: ProbeLbaFormat[];
};
export type ProbeSmart = {
  critical_warning: number; composite_temp_k: number; available_spare: number; available_spare_threshold: number;
  percentage_used: number; data_units_read: number; data_units_written: number; host_read_commands: number;
  host_write_commands: number; controller_busy_time: number; power_cycles: number; power_on_hours: number;
  unsafe_shutdowns: number; media_errors: number; error_log_entries: number;
};
export type ProbeFamily = { vendor: string; controller: string | null; basis: string };
export type ProbeSysfsCtrl = {
  name: string; transport: Attr<string>; state: Attr<string>; model: Attr<string>; firmware_rev: Attr<string>;
  queue_count: Attr<number>;
};
export type ProbeSysfsQueue = { discard_granularity: Attr<number>; discard_max_bytes: Attr<number>; logical_block_size: Attr<number>; rotational: Attr<number> };

export type ProbeSnapshot = {
  target?: string;
  os?: string;
  disk_number?: number;
  controller?: string;
  namespace_name?: string;
  identify?: ProbeIdentify;
  active_namespaces?: number[];
  namespace_id?: number;
  namespace?: ProbeNamespace;
  smart?: ProbeSmart;
  power_mgmt?: { ps: number; wh: number };
  apst?: { enabled: boolean; entries: { itps: number; itpt_ms: number }[] };
  hmb?: { enabled: boolean; mr: boolean; hsize_pages: number; desc_list_addr: number; desc_count: number };
  family?: ProbeFamily;
  sysfs_ctrl?: ProbeSysfsCtrl;
  sysfs_queue?: ProbeSysfsQueue;
  /** Windows: the storage descriptor serial the disk reported at this snapshot. */
  windows_serial?: string;
  /** Lock blockers the probe reported (who holds the volume), one line each. */
  blockers?: string[];
  errors?: Record<string, string>;
};

export type CardRow = { label: string; value: string };
export type Card = { id: string; title: string; rows: CardRow[]; wide?: boolean };

const PROBE_LABEL_MAP = new Map<string, string>([
  ["apst", "APST"],
  ["encryption_audit", "Encryption audit (TCG)"],
  ["hmb", "Host memory buffer"],
  ["lock_blockers", "Programs holding the drive"],
  ["power_mgmt", "Power management"],
  ["serial_guard", "Serial guard"],
  ["trim_caps", "TRIM / discard limits"],
  ["active_namespaces", "Active namespaces"],
  ["usb_bridge", "USB bridge"],
]);

/** The plain label for a probe's code name; an unknown name is shown as it is. */
export function probeLabel(key: string): string {
  return PROBE_LABEL_MAP.get(key) ?? key;
}

/**
 * The probed disk by its own identity: model, serial and the /dev path from the snapshot (Linux). With no model or
 * serial, the device path, else the controller, else the disk number. Never the selected Windows volume letter.
 */
export function snapshotIdentity(s?: ProbeSnapshot | null): string | null {
  if (!s) return null;
  const model = s.identify?.model?.trim();
  const serial = s.identify?.serial?.trim();
  const dev = s.namespace_name ? `/dev/${s.namespace_name}` : "";
  if (model || serial) return [model, serial ? `serial ${serial}` : "", dev].filter(Boolean).join(", ");
  if (dev) return dev;
  if (s.controller) return s.controller;
  return typeof s.disk_number === "number" ? `disk ${s.disk_number}` : NOT_RECORDED;
}

// A value, or NOT_RECORDED when it is missing, null, empty or not a finite number.
export function shown(v: unknown, fmt: (x: number) => string = (x) => x.toLocaleString("en-US")): string {
  if (v === null || v === undefined || v === "") return NOT_RECORDED;
  if (typeof v === "number") return Number.isFinite(v) ? fmt(v) : NOT_RECORDED;
  if (typeof v === "boolean") return v ? "yes" : "no";
  return String(v);
}

// A sysfs attribute as text: its value, or the reason it was not read.
export function attrText<T>(a: Attr<T> | undefined): string {
  if (!a) return NOT_RECORDED;
  if ("Value" in a) return shown(a.Value);
  return NOT_RECORDED;
}

export function hex(n: number | undefined, width = 4): string {
  return typeof n === "number" && Number.isFinite(n) ? "0x" + n.toString(16).toUpperCase().padStart(width, "0") : NOT_RECORDED;
}

// NVMe data units are 1000 x 512 bytes. Returns decimal TB text.
export function dataUnitsTB(units: number | undefined): string {
  if (typeof units !== "number" || !Number.isFinite(units)) return NOT_RECORDED;
  return (units * 512000 / 1e12).toFixed(2) + " TB";
}

export function kelvinToC(k: number | undefined): string {
  if (typeof k !== "number" || !Number.isFinite(k) || k <= 0) return NOT_RECORDED;
  return (k - 273).toString() + " °C";
}

export function bytesText(n: number | undefined): string {
  if (typeof n !== "number" || !Number.isFinite(n) || n < 0) return NOT_RECORDED;
  const units = ["B", "KB", "MB", "GB", "TB"];
  let v = n;
  let i = 0;
  while (v >= 1000 && i < units.length - 1) {
    v /= 1000;
    i++;
  }
  return (i === 0 ? v.toString() : v.toFixed(v >= 100 ? 0 : 2)) + " " + units[i];
}

// Current LBA format: FLBAS bits 3:0 index into the LBA format list; LBADS is log2 of the sector size.
export function currentLbaBytes(ns: ProbeNamespace | undefined): number | undefined {
  if (!ns || !Array.isArray(ns.lbaf)) return undefined;
  const f = ns.lbaf[ns.flbas & 0x0f];
  if (!f || typeof f.lbads !== "number" || f.lbads < 9 || f.lbads > 16) return undefined;
  return 2 ** f.lbads;
}

// DLFEAT bits 2:0: 001b reads return zeroes, 010b reads return ones, anything else is not reported.
export function deallocReadText(dlfeat: number | undefined): string {
  if (typeof dlfeat !== "number" || !Number.isFinite(dlfeat)) return NOT_RECORDED;
  const v = dlfeat & 0x7;
  if (v === 1) return "reads return zeroes";
  if (v === 2) return "reads return ones";
  return "not reported";
}

export function criticalWarningText(cw: number | undefined): string {
  if (typeof cw !== "number" || !Number.isFinite(cw)) return NOT_RECORDED;
  if (cw === 0) return "none";
  const bits = ["spare below threshold", "temperature", "reliability degraded", "read only", "volatile backup failed", "PMR read only"];
  return bits.filter((_, i) => cw & (1 << i)).join(", ") || `0x${cw.toString(16)}`;
}

// The cards, in reading order. A card with no recorded rows still shows (its rows say "not recorded").
export function buildCards(s: ProbeSnapshot): Card[] {
  const id = s.identify;
  const ns = s.namespace;
  const sm = s.smart;
  const lba = currentLbaBytes(ns);
  const cards: Card[] = [];

  cards.push({
    id: "identity",
    title: "Drive",
    rows: [
      { label: "Model", value: shown(id?.model) },
      { label: "Serial", value: shown(id?.serial) },
      { label: "Firmware", value: shown(id?.firmware) },
      { label: "Controller", value: shown(s.family?.controller ?? s.family?.vendor) },
      { label: "Family basis", value: shown(s.family?.basis) },
      { label: "PCI vendor", value: hex(id?.vid) },
      { label: "Active namespaces", value: s.active_namespaces ? (s.active_namespaces.join(", ") || NOT_RECORDED) : NOT_RECORDED },
      { label: "Namespace probed", value: shown(s.namespace_id) },
      ...(s.os === "windows" ? [{ label: "Disk number", value: shown(s.disk_number) }] : []),
      ...(s.os === "linux" ? [{ label: "Controller name", value: shown(s.controller) }] : []),
    ],
  });

  cards.push({
    id: "capacity",
    title: "Capacity and format",
    rows: [
      { label: "Namespace size", value: lba && ns ? bytesText(ns.nsze * lba) : NOT_RECORDED },
      { label: "In use", value: lba && ns ? bytesText(ns.nuse * lba) : NOT_RECORDED },
      { label: "Logical block", value: lba ? `${lba} B` : NOT_RECORDED },
      { label: "Formats offered", value: shown(ns?.nlbaf) },
      { label: "Deallocated read", value: ns ? deallocReadText(ns.dlfeat) : NOT_RECORDED },
      { label: "Thin provisioning", value: ns ? (ns.nsfeat & 1 ? "yes" : "no") : NOT_RECORDED },
      { label: "Total NVM capacity", value: id ? bytesText(id.tnvmcap) : NOT_RECORDED },
    ],
  });

  cards.push({
    id: "health",
    title: "Health (SMART log 02h)",
    rows: [
      { label: "Critical warning", value: criticalWarningText(sm?.critical_warning) },
      { label: "Temperature", value: kelvinToC(sm?.composite_temp_k) },
      { label: "Available spare", value: sm ? shown(sm.available_spare, (x) => x + " %") : NOT_RECORDED },
      { label: "Spare threshold", value: sm ? shown(sm.available_spare_threshold, (x) => x + " %") : NOT_RECORDED },
      { label: "Percentage used", value: sm ? shown(sm.percentage_used, (x) => x + " %") : NOT_RECORDED },
      { label: "Data written", value: dataUnitsTB(sm?.data_units_written) },
      { label: "Data read", value: dataUnitsTB(sm?.data_units_read) },
      { label: "Power cycles", value: shown(sm?.power_cycles) },
      { label: "Power-on hours", value: shown(sm?.power_on_hours) },
      { label: "Unsafe shutdowns", value: shown(sm?.unsafe_shutdowns) },
      { label: "Media and integrity errors", value: shown(sm?.media_errors) },
      { label: "Error log entries", value: shown(sm?.error_log_entries) },
      // The snapshot carries the count only, not the log's entries, so no list is shown under it.
      { label: "Newest log entries", value: "entries not read: the log's newest entries are not in the snapshot" },
    ],
  });

  cards.push({
    id: "power",
    title: "Power and features",
    rows: [
      { label: "Power state", value: shown(s.power_mgmt?.ps) },
      { label: "Workload hint", value: shown(s.power_mgmt?.wh) },
      { label: "APST", value: s.apst ? (s.apst.enabled ? `on, ${s.apst.entries.length} entries` : "off") : NOT_RECORDED },
      { label: "Host memory buffer", value: s.hmb ? (s.hmb.enabled ? `on, ${s.hmb.hsize_pages} pages` : "off") : NOT_RECORDED },
      { label: "Volatile write cache", value: id ? shown(id.vwc & 1 ? true : false) : NOT_RECORDED },
    ],
  });

  // Programs holding the drive: a blockers list means the holder scan ran (an empty list means none were found).
  if (s.blockers) {
    cards.push({
      id: "blockers",
      title: "Programs holding the drive",
      rows: s.blockers.length
        ? s.blockers.map((b, i) => ({ label: `Holder ${i + 1}`, value: b }))
        : [{ label: "Holders", value: "none found" }],
    });
  }

  if (s.sysfs_ctrl || s.sysfs_queue) {
    cards.push({
      id: "linux",
      title: "Linux sysfs",
      rows: [
        { label: "Transport", value: attrText(s.sysfs_ctrl?.transport) },
        { label: "State", value: attrText(s.sysfs_ctrl?.state) },
        { label: "Queues", value: attrText(s.sysfs_ctrl?.queue_count) },
        { label: "Discard max", value: bytesText(s.sysfs_queue && "Value" in s.sysfs_queue.discard_max_bytes ? s.sysfs_queue.discard_max_bytes.Value : undefined) },
        { label: "Logical block (sysfs)", value: attrText(s.sysfs_queue?.logical_block_size) },
      ],
    });
  }

  // The holder scan's reason shows only when no blockers list came back (the scan did not run).
  const errs = errorRows(s).filter((e) => !(s.blockers && e.probe === "lock_blockers"));
  cards.push({
    id: "not-read",
    title: "Not read",
    wide: true,
    rows: errs.length ? errs.map((e) => ({ label: probeLabel(e.probe), value: e.text })) : [{ label: "Errors", value: "none" }],
  });

  return cards;
}

// Every probe error or not-read reason, by probe name, in name order.
export function errorRows(s: ProbeSnapshot): { probe: string; text: string }[] {
  return Object.keys(s.errors ?? {})
    .sort()
    .map((probe) => ({ probe, text: shown(s.errors?.[probe]) }));
}

export type SmartRow = { label: string; start: string; end: string; delta: string };

/** NVMe data units are 1000 x 512 bytes. */
const DATA_UNIT_BYTES = 512_000;
const finite = (...v: (number | undefined)[]) => v.every((x) => typeof x === "number" && Number.isFinite(x));

/**
 * SMART values from the snapshot taken before the first pass and the one after the last: data written, percentage used
 * and temperature, with the change between them. A value the probe did not read is "not recorded", never 0.
 */
export function smartDeltaRows(start?: ProbeSnapshot, end?: ProbeSnapshot): SmartRow[] {
  const w0 = start?.smart?.data_units_written;
  const w1 = end?.smart?.data_units_written;
  const p0 = start?.smart?.percentage_used;
  const p1 = end?.smart?.percentage_used;
  const k0 = start?.smart?.composite_temp_k;
  const k1 = end?.smart?.composite_temp_k;
  const written = (u: number | undefined) => (finite(u) ? bytesText((u as number) * DATA_UNIT_BYTES) : NOT_RECORDED);
  let writtenDelta = NOT_RECORDED;
  if (finite(w0, w1)) {
    const d = (w1 as number) - (w0 as number);
    writtenDelta = d < 0 ? "counter went down (reset or replaced)" : bytesText(d * DATA_UNIT_BYTES);
  }
  const pctText = (v: number | undefined) => (finite(v) ? `${v} %` : NOT_RECORDED);
  let tempDelta = NOT_RECORDED;
  if (finite(k0, k1)) {
    const d = (k1 as number) - (k0 as number);
    tempDelta = `${d >= 0 ? "+" : ""}${d} °C`;
  }
  return [
    { label: "Data written", start: written(w0), end: written(w1), delta: writtenDelta },
    {
      label: "Percentage used",
      start: pctText(p0),
      end: pctText(p1),
      delta: finite(p0, p1) ? `${(p1 as number) - (p0 as number)} pts` : NOT_RECORDED,
    },
    { label: "Temperature", start: kelvinToC(k0), end: kelvinToC(k1), delta: tempDelta },
  ];
}
