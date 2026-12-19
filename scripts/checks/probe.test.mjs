// Drive probe: the snapshot cards, "not recorded", the two real reads (fixtures), and no scrollbar styling.
// Run: node --test scripts/checks/probe.test.mjs
import "./tsResolve.mjs";
import { test } from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const P = await import("../../src/probe.ts");
const here = path.dirname(fileURLToPath(import.meta.url));
const load = (name) => JSON.parse(fs.readFileSync(path.join(here, "fixtures", "probe", name), "utf8"));
const g = load("sample-win-probe.json");
const linuxhost = load("sample-linux-probe.json");
const titles = (s) => P.buildCards(s).map((c) => c.title);
const row = (s, card, label) => P.buildCards(s).find((c) => c.title === card).rows.find((r) => r.label === label).value;

test("a missing value shows 'not recorded', never blank or undefined", () => {
  assert.equal(P.shown(undefined), "not recorded");
  assert.equal(P.shown(null), "not recorded");
  assert.equal(P.shown(""), "not recorded");
  assert.equal(P.shown(NaN), "not recorded");
  assert.equal(P.shown(0), "0");
  assert.equal(P.shown(false), "no");
  for (const c of P.buildCards({})) for (const r of c.rows) assert.ok(!/undefined|null|NaN/.test(r.value), `${c.id} ${r.label}`);
  assert.equal(row({}, "Health (SMART log 02h)", "Temperature"), "not recorded");
  assert.equal(row({}, "Drive", "Serial"), "not recorded");
  assert.equal(row({}, "Capacity and format", "Namespace size"), "not recorded");
});

test("every probe error is shown by name, and none is dropped", () => {
  const s = { errors: { smart_log: "smart query refused", apst: "APST buffer too short (8 bytes)" } };
  assert.deepEqual(P.errorRows(s).map((r) => r.probe), ["apst", "smart_log"]);
  const notRead = P.buildCards(s).at(-1).rows;
  assert.equal(notRead[0].value, "APST buffer too short (8 bytes)");
  assert.equal(notRead[1].value, "smart query refused");
});

test("the cards come in reading order and the Linux card shows only on Linux", () => {
  assert.deepEqual(titles(g), ["Drive", "Capacity and format", "Health (SMART log 02h)", "Power and features", "Not read"]);
  assert.ok(titles(linuxhost).includes("Linux sysfs"));
  assert.ok(!titles(g).includes("Linux sysfs"));
});

test("Windows fixture fixture is disk 1 (MapIO Test SSD) with a readable SMART page", () => {
  // Get-PhysicalDisk (DeviceId 1, Windows fixture on partition disk 1) reports SerialNumber FIXTURE-RAW-SERIAL-01; the NVMe Identify
  // serial the probe reads for the same drive is FIXTURE-SERIAL-01. Both name this drive; they are not the same string.
  assert.equal(g.os, "windows");
  assert.equal(g.disk_number, 1);
  assert.equal(g.identify.model, "MapIO Test SSD");
  assert.equal(g.identify.serial, "FIXTURE-SERIAL-01");
  assert.ok(g.smart, "SMART log read from G:");
  assert.notEqual(row(g, "Capacity and format", "Namespace size"), "not recorded");
});

test("Linux fixture fixture is nvme0 with serial FIXTURE-SERIAL-02", () => {
  assert.equal(linuxhost.os, "linux");
  assert.equal(linuxhost.controller, "nvme0");
  assert.equal(linuxhost.identify.serial.trim(), "FIXTURE-SERIAL-02");
});

test("temperature, data units and critical warning convert", () => {
  assert.equal(P.kelvinToC(318), "45 °C");
  assert.equal(P.kelvinToC(undefined), "not recorded");
  assert.equal(P.dataUnitsTB(1e9), "512.00 TB");
  assert.equal(P.criticalWarningText(0), "none");
  assert.equal(P.criticalWarningText(0b101), "spare below threshold, reliability degraded");
});

test("the LBA size comes from the current format, and dealloc read is decoded", () => {
  const ns = { nsze: 1000, ncap: 1000, nuse: 500, nsfeat: 1, nlbaf: 2, flbas: 1, dlfeat: 0b001, lbaf: [{ ms: 0, lbads: 9, rp: 0 }, { ms: 0, lbads: 12, rp: 0 }] };
  assert.equal(P.currentLbaBytes(ns), 4096);
  assert.equal(P.deallocReadText(0b001), "reads return zeroes");
  assert.equal(P.deallocReadText(0), "not reported");
});

test("a bare disk row gets a probe, named by its disk argument (the Linux fixture has no volume)", () => {
  // Linux: the namespace path; Windows: the disk number. The label is the drive letters, or "Drive N" when there are none.
  assert.deepEqual(P.diskProbeArgs({ n: 0, letters: [], dev: "/dev/nvme0n1" }), { target: "Drive 0", disk: "/dev/nvme0n1" });
  assert.deepEqual(P.diskProbeArgs({ n: 2, letters: [] }), { target: "Drive 2", disk: "2" });
  const page = fs.readFileSync(path.join(here, "../../src/components/DisksView.tsx"), "utf8");
  assert.match(page, /vol \? <DriveProbe target=\{vol.info.d\} \/> : d \? <DriveProbe target=\{diskProbeArgs\(d\)\.target\} disk=\{diskProbeArgs\(d\)\.disk\} \/>/);
  const api = fs.readFileSync(path.join(here, "../../src/api.ts"), "utf8");
  assert.match(api, /sample-linux-probe\.json/);
  assert.ok(api.includes("probeDrive: async (target, disk) =>"), "probeDrive mock takes the target");
  const cmd = fs.readFileSync(path.join(here, "../../src-tauri/src/lib.rs"), "utf8");
  assert.match(cmd, /async fn probe_drive\(target: String, disk: Option<String>\)/);
});

test("with no disk frames and one block disk, the page shows a probe for /dev/nvme0n1", () => {
  const blocks = [{ name: "nvme0n1", dev: "/dev/nvme0n1", model: "Example NVMe SSD B", size: 2000398934016 }];
  assert.deepEqual(P.bareBlockProbes([], blocks), [{ target: "nvme0n1", disk: "/dev/nvme0n1" }]);
  assert.deepEqual(P.bareBlockProbes([{ n: 0 }], blocks), [], "Windows frames present: no block-disk probe");
  const page = fs.readFileSync(path.join(here, "../../src/components/DisksView.tsx"), "utf8");
  assert.match(page, /if \(bareBlockProbes\(disks, blocks\)\.length\) return <BlockDiskList blocks=\{blocks\} \/>;/);
  const list = fs.readFileSync(path.join(here, "../../src/components/disks/shared.tsx"), "utf8");
  assert.match(list, /bareBlockProbes\(\[\], \[cur\]\)\.map\(\(p\) => <DriveProbe key=\{p\.disk\} target=\{p\.target\} disk=\{p\.disk\} \/>\)/);
  const api = fs.readFileSync(path.join(here, "../../src/api.ts"), "utf8");
  assert.match(api, /blockDisks: \(\) => invoke<BlockDisk\[\]>\("block_disks"\)/);
  assert.match(api, /blockDisks: async \(\) => \[\{ name: "nvme0n1", dev: "\/dev\/nvme0n1"/);
});

test("the probe view and its CSS never use scrollbar styling or overflow scroll", () => {
  for (const f of ["../../src/probe.ts", "../../src/components/ProbeView.tsx", "../../src/components/ProbeView.css"]) {
    const text = fs.readFileSync(path.join(here, f), "utf8");
    assert.doesNotMatch(text, /scrollbar-width|scrollbar-color/, f);
    assert.doesNotMatch(text, /overflow(-x)?:\s*scroll/, f);
  }
});

test("phone width: 16px gutter and cards that shrink instead of overflowing", () => {
  const css = fs.readFileSync(path.join(here, "../../src/components/ProbeView.css"), "utf8");
  assert.match(css, /padding:\s*0 var\(--sp-4\)/);
  assert.match(fs.readFileSync(path.join(here, "../../src/styles.css"), "utf8"), /--sp-4:\s*16px;/);
  assert.match(css, /minmax\(min\(100%, 260px\), 1fr\)/);
});

test("the preview's probe for C: is the Windows fixture snapshot, and a bare disk is the Linux fixture (never the reverse)", () => {
  const api = fs.readFileSync(path.join(here, "../../src/api.ts"), "utf8");
  assert.ok(api.includes('import gProbe from "../scripts/checks/fixtures/probe/sample-win-probe.json" with { type: "json" };'), "G: fixture imported");
  assert.ok(api.includes("/^[A-Za-z]:/.test(target)"), "a drive letter is a volume");
  assert.ok(api.includes("? (gProbe as unknown as ProbeSnapshot)"), "a volume gets the G: snapshot");
  assert.match(api, /const phisonPreviewProbe = \{ \.\.\.linuxE18Probe,/);
  assert.ok(api.includes("? (phisonPreviewProbe as unknown as ProbeSnapshot)"), "a bare disk gets the block-device snapshot");
  // The mock's rule, mirrored: a letter is a volume (Windows fixture snapshot), a disk argument with no letter is the Linux fixture.
  const pick = (target, disk) => (/^[A-Za-z]:/.test(target) ? "g" : disk != null ? "linuxhost" : "none");
  assert.equal(pick("C:", "0"), "g", "a volume row never gets the block-device fixture");
  assert.equal(pick("G:", undefined), "g");
  assert.equal(pick("Drive 0", "/dev/nvme0n1"), "linuxhost");
  assert.equal(pick("nvme0n1", "/dev/nvme0n1"), "linuxhost");
  // The snapshot names its own drive, so the heading can show that next to the requested target.
  assert.equal(P.snapshotIdentity(g), "MapIO Test SSD, serial FIXTURE-SERIAL-01");
  assert.equal(P.snapshotIdentity(linuxhost), "Example NVMe SSD B, serial FIXTURE-SERIAL-02, /dev/nvme0n1");
  assert.equal(P.snapshotIdentity(undefined), null);
  assert.equal(P.snapshotIdentity({ namespace_name: "nvme0n1" }), "/dev/nvme0n1");
  assert.equal(P.snapshotIdentity({ disk_number: 3 }), "disk 3");
  assert.equal(P.snapshotIdentity({}), "not recorded");
  const view = fs.readFileSync(path.join(here, "../../src/components/ProbeView.tsx"), "utf8");
  assert.ok(view.includes("snapshotIdentity(snapshot)"), "the heading shows the snapshot's own identity");
  assert.ok(view.includes("snapshot.target !== target"), "a snapshot of another target is compared with the selection");
  assert.ok(view.includes('<span className="probe-selected">selected {target}</span>'), "the selection shows as small text");
});

test("header names the probed disk: the Linux fixture heading is its model, serial and /dev path, not C:", () => {
  const view = fs.readFileSync(path.join(here, "../../src/components/ProbeView.tsx"), "utf8");
  const head = view.slice(view.indexOf('<header className="probe-head">'), view.indexOf("</header>"));
  assert.ok(head.includes('<span className="probe-ident">{ident}</span>'), "the probed disk is the heading's primary text");
  assert.ok(head.includes('<span className="probe-selected">selected {target ?? NOT_RECORDED}</span>'), "without a snapshot the selection is small text only");
  assert.match(P.snapshotIdentity(linuxhost), /Example NVMe SSD B/);
  assert.match(P.snapshotIdentity(linuxhost), /\/dev\/nvme0n1$/);
});

test("the error log count has its context line: entries not read, no invented list", () => {
  const health = P.buildCards(linuxhost).find((c) => c.id === "health");
  assert.equal(health.rows.find((r) => r.label === "Error log entries").value, "386");
  const line = health.rows.find((r) => r.label === "Newest log entries");
  assert.equal(line.value, "entries not read: the log's newest entries are not in the snapshot");
  assert.ok(!Object.keys(linuxhost.smart).some((k) => /error_log_(entries_)?(list|newest|recent)/.test(k)), "the snapshot has no entry list to show");
});

test("raw probe code names get plain labels; an unknown name is shown as it is", () => {
  assert.equal(P.probeLabel("apst"), "APST");
  assert.equal(P.probeLabel("encryption_audit"), "Encryption audit (TCG)");
  assert.equal(P.probeLabel("hmb"), "Host memory buffer");
  assert.equal(P.probeLabel("lock_blockers"), "Programs holding the drive");
  assert.equal(P.probeLabel("power_mgmt"), "Power management");
  assert.equal(P.probeLabel("serial_guard"), "Serial guard");
  assert.equal(P.probeLabel("trim_caps"), "TRIM / discard limits");
  assert.equal(P.probeLabel("smart_log"), "smart_log");
  assert.equal(P.probeLabel("constructor"), "constructor");
  for (const s of [g, linuxhost]) {
    const labels = P.buildCards(s).flatMap((c) => c.rows.map((r) => r.label));
    for (const raw of ["apst", "encryption_audit", "hmb", "lock_blockers", "power_mgmt", "serial_guard", "trim_caps"]) {
      assert.ok(!labels.includes(raw), `raw name ${raw} shown as a label`);
    }
  }
  const notRead = P.buildCards(linuxhost).find((c) => c.id === "not-read");
  assert.ok(notRead.rows.some((r) => r.label === "APST" && /Get Features 0x0c/.test(r.value)));
});

test("the Not read card spans the whole grid, and its reasons are not cut off", () => {
  assert.equal(P.buildCards(g).at(-1).wide, true);
  assert.equal(P.buildCards(linuxhost).at(-1).wide, true);
  assert.equal(P.buildCards(g).find((c) => c.id === "health").wide, undefined);
  const css = fs.readFileSync(path.join(here, "../../src/components/ProbeView.css"), "utf8");
  assert.ok(css.includes(".probe-card-wide { grid-column: 1 / -1; }"), "the wide card spans every column");
  assert.doesNotMatch(css, /max-height|overflow:\s*hidden/, "no fixed height or clipping on the probe cards");
  const cardRules = [...css.matchAll(/\.probe-card[^{]*\{([^}]*)\}/g)].map((m) => m[1]);
  assert.ok(cardRules.length >= 2);
  for (const body of cardRules) assert.doesNotMatch(body, /\b(height|max-height|overflow[\w-]*)\s*:/, "a probe card sets no height or overflow");
  assert.doesNotMatch(css, /overflow[\w-]*:\s*(hidden|auto|scroll|clip)/, "no clipping or inner scroll anywhere in the probe CSS");
  const view = fs.readFileSync(path.join(here, "../../src/components/ProbeView.tsx"), "utf8");
  assert.ok(view.includes('c.wide ? "probe-card probe-card-wide" : "probe-card"'), "the view applies the wide class");
});

test("lock holders: a blockers list is its own card; the not-read reason shows only when no list came back", () => {
  const holders = { ...linuxhost, blockers: ["PID 4120 explorer.exe  C:/Users/user/file.bin"] };
  const card = P.buildCards(holders).find((c) => c.title === "Programs holding the drive");
  assert.ok(card, "the holders card shows");
  assert.equal(card.rows[0].value, "PID 4120 explorer.exe  C:/Users/user/file.bin");
  assert.ok(!P.buildCards(holders).at(-1).rows.some((r) => /runs on demand/.test(r.value)), "no stale scan reason when the list came back");
  const none = P.buildCards({ ...linuxhost, blockers: [] }).find((c) => c.title === "Programs holding the drive");
  assert.deepEqual(none.rows.map((r) => r.value), ["none found"]);
  // The fixture carries no blockers list: the scan did not run, so its reason stays in Not read, under its plain label.
  assert.ok(!titles(linuxhost).includes("Programs holding the drive"));
  const reason = P.buildCards(linuxhost).at(-1).rows.find((r) => r.label === "Programs holding the drive");
  assert.match(reason.value, /not read/);
});

test("SMART deltas: data written, percentage used and temperature, with the change", () => {
  const start = { smart: { data_units_written: 34756060, percentage_used: 1, composite_temp_k: 302 } };
  const end = { smart: { data_units_written: 34756060 + 2000, percentage_used: 2, composite_temp_k: 311 } };
  const rows = P.smartDeltaRows(start, end);
  const row = (label) => rows.find((r) => r.label === label);
  assert.equal(row("Data written").delta, P.bytesText(2000 * 512000));
  assert.equal(row("Data written").start, P.bytesText(34756060 * 512000));
  assert.equal(row("Percentage used").delta, "1 pts");
  assert.equal(row("Percentage used").end, "2 %");
  assert.equal(row("Temperature").start, "29 °C");
  assert.equal(row("Temperature").delta, "+9 °C");
});

test("SMART deltas: a value missing on either side is not recorded, and a counter that went down says so", () => {
  const rows = P.smartDeltaRows(undefined, undefined);
  for (const r of rows) assert.deepEqual([r.start, r.end, r.delta], ["not recorded", "not recorded", "not recorded"], r.label);
  const half = P.smartDeltaRows({ smart: { percentage_used: 1 } }, {});
  assert.equal(half.find((r) => r.label === "Percentage used").start, "1 %");
  assert.equal(half.find((r) => r.label === "Percentage used").delta, "not recorded");
  const down = P.smartDeltaRows({ smart: { data_units_written: 10 } }, { smart: { data_units_written: 5 } });
  assert.equal(down.find((r) => r.label === "Data written").delta, "counter went down (reset or replaced)");
});
