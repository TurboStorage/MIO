// Drive probe view: one card per reading (drive, capacity, health, power, Linux sysfs, holders, not read). Read-only.
import { useEffect, useState } from "react";
import { api, type PhisonInfoReport, type PurgePreflightInput, type PurgePreflightResult } from "../api";
import { buildCards, NOT_RECORDED, smartDeltaRows, snapshotIdentity, type Card, type ProbeSnapshot } from "../probe";
import { confirmEnabled, initialPurgeConfirm, type PurgeConfirmState } from "../purgeConfirm";
import "./ProbeView.css";
import EraseConfirmLock from "./EraseConfirmLock";

export function ProbeView({
  snapshot,
  target,
  busy = false,
  onRead,
}: {
  snapshot: ProbeSnapshot | null;
  target?: string;
  busy?: boolean;
  onRead?: (target: string) => void;
}) {
  const cards = snapshot ? buildCards(snapshot) : [];
  const ident = snapshotIdentity(snapshot);
  return (
    <section className="probe-view" aria-label="Drive probe">
      <header className="probe-head">
        <h2>Drive probe</h2>
        {snapshot ? (
          <>
            <span className="probe-ident">{ident}</span>
            {target && snapshot.target !== target && <span className="probe-selected">selected {target}</span>}
          </>
        ) : (
          <span className="probe-selected">selected {target ?? NOT_RECORDED}</span>
        )}
        {onRead && target && (
          <button type="button" className="probe-read" disabled={busy} onClick={() => onRead(target)}>
            {busy ? "Reading" : "Read drive (read-only)"}
          </button>
        )}
      </header>
      {!snapshot && <p className="probe-empty">{NOT_RECORDED}</p>}
      <div className="probe-cards">
        {cards.map((c) => (
          <article key={c.id} className={cardClass(c)}>
            <h3>{c.title}</h3>
            <dl>
              {c.rows.map((r) => (
                <div key={r.label} className="probe-row">
                  <dt>{r.label}</dt>
                  <dd>{r.value}</dd>
                </div>
              ))}
            </dl>
          </article>
        ))}
      </div>
    </section>
  );
}

/** The probe card's class: the Not read card spans the whole grid. */
function cardClass(c: Card): string {
  return c.wide ? "probe-card probe-card-wide" : "probe-card";
}

/** The drive page's probe: reads the selected drive on request (never on selection), then shows the cards. */
export function DriveProbe({ target, disk }: { target: string | undefined; disk?: string }) {
  const [snap, setSnap] = useState<ProbeSnapshot | null>(null);
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState<string | null>(null);
  useEffect(() => {
    setSnap(null);
    setErr(null);
  }, [target, disk]);
  const read = async (t: string) => {
    setBusy(true);
    setErr(null);
    try {
      // A bare disk (no volume) is read by its disk argument: the Windows disk number or /dev/nvmeXnY.
      setSnap(await api.probeDrive(t, disk));
    } catch (e) {
      setErr(String(e));
    } finally {
      setBusy(false);
    }
  };
  return (
    <>
      <ProbeView snapshot={snap} target={target} busy={busy} onRead={target ? read : undefined} />
      {err && <p className="probe-empty">{err}</p>}
      {snap && <PurgePreflightPanel snapshot={snap} />}
      {snap && snap.identify?.vid === PHISON_VID && <PhisonInfoPanel disk={phisonDiskNumber(snap, disk)} />}
    </>
  );
}

const PHISON_VID = 0x1987;

/** The number the Phison read takes: the Windows disk number, or N of /dev/nvmeN on Linux. Null if neither is known. */
function phisonDiskNumber(snap: ProbeSnapshot, disk: string | undefined): number | null {
  if (snap.disk_number != null) return snap.disk_number;
  const m = /nvme(\d+)/.exec(disk ?? snap.controller ?? "");
  return m ? Number(m[1]) : null;
}

/** A raw info-page byte with its name when it is a known value; "not found" when the page did not carry the byte. */
function phisonByteText(raw: number | null, name: string | null): string {
  if (raw == null) return "not found";
  return name ? `${raw} (${name})` : `${raw} (unnamed)`;
}

function PhisonInfoPanel({ disk }: { disk: number | null }) {
  const [optIn, setOptIn] = useState(false);
  const [busy, setBusy] = useState(false);
  const [report, setReport] = useState<PhisonInfoReport | null>(null);
  const [err, setErr] = useState<string | null>(null);
  if (disk == null) return null;
  const run = async () => {
    setBusy(true);
    setErr(null);
    setReport(null);
    try {
      setReport(await api.phisonInfoRead(disk, optIn));
    } catch (e) {
      setErr(String(e));
    } finally {
      setBusy(false);
    }
  };
  return (
    <details className="probe-purge-guard">
      <summary>Advanced: Phison vendor info (read only)</summary>
      <div className="probe-purge-body">
        <p className="probe-purge-warn">
          Sends the two vendor command blocks of the Phison E18 info read (check, then info page): fixed bytes only, nothing written. It needs administrator
          rights and is refused for any drive other than the captured and tested models.
        </p>
        <label>
          <input type="checkbox" checked={optIn} onChange={(e) => setOptIn(e.target.checked)} /> I understand this sends vendor-specific commands to disk {disk}
        </label>
        <button type="button" className="probe-read" disabled={!optIn || busy} onClick={run}>
          Read Phison info page
        </button>
        {err && <p className="probe-empty">{err}</p>}
        {report && (
          <dl className="probe-phison-result">
            <dt>Controller part</dt>
            <dd>{report.info.controller_part ?? "not found"}</dd>
            <dt>Firmware on page</dt>
            <dd>{report.info.firmware ?? "not found"}</dd>
            <dt>Security level (byte 377)</dt>
            <dd>{phisonByteText(report.info.security_level, report.info.security_level_name)}</dd>
            <dt>Protection state (byte 378)</dt>
            <dd>{phisonByteText(report.info.protection_state, report.info.protection_state_name)}</dd>
            <dt>Model / firmware (Identify)</dt>
            <dd>
              {report.identify.model} / {report.identify.firmware}
            </dd>
            <dt>Transfers</dt>
            <dd>{report.exchanges.map((x) => `${x.step} ${x.direction} ${x.spsp} ${x.length} B`).join("; ")}</dd>
            <dt>Not sent</dt>
            <dd>{report.not_sent.join("; ")}</dd>
            <dt>Info page (hex)</dt>
            <dd>
              <details>
                <summary>Show {report.info.raw_hex.length / 2} bytes</summary>
                <code className="probe-phison-hex">{report.info.raw_hex}</code>
              </details>
            </dd>
          </dl>
        )}
      </div>
    </details>
  );
}

function PurgePreflightPanel({ snapshot }: { snapshot: ProbeSnapshot }) {
  const [method, setMethod] = useState<PurgePreflightInput["method"]>("sanitize_block");
  const [confirm, setConfirm] = useState<PurgeConfirmState>(initialPurgeConfirm);
  const [nsid, setNsid] = useState<number>(snapshot.namespace_id ?? 0);
  const [notSystemDisk, setNotSystemDisk] = useState(false);
  const [noMountedVolumes, setNoMountedVolumes] = useState(false);
  const [checking, setChecking] = useState(false);
  const [result, setResult] = useState<PurgePreflightResult | null>(null);

  useEffect(() => {
    setNsid(method.startsWith("sanitize") ? 0 : (snapshot.namespace_id ?? 1));
  }, [method, snapshot.namespace_id]);

  const id = snapshot.identify;
  const ns = snapshot.namespace;
  const flbasIdx = ns ? (ns.flbas & 0x0f) : 0;
  const activeLbaf = ns?.lbaf?.[flbasIdx];

  const runPreflight = async () => {
    setChecking(true);
    try {
      const res = await api.probePurgePreflight({
        device_serial: id?.serial ?? "",
        device_model: id?.model ?? "",
        confirm_token: confirm.typed,
        method,
        nsid,
        lbaf: flbasIdx,
        sanicap: id?.sanicap ?? 0,
        fna: 0,
        oacs: id?.oacs ?? 0,
        nn: id?.nn ?? 1,
        flbas_index: flbasIdx,
        ms: activeLbaf?.ms ?? 0,
        pi_enabled: false,
        not_system_disk: notSystemDisk,
        no_mounted_volumes: noMountedVolumes,
      });
      setResult(res);
    } catch (e) {
      setResult({
        authorized: false,
        reason: String(e),
        note: "Purge preflight failed.",
      });
    } finally {
      setChecking(false);
    }
  };

  return (
    <details className="probe-purge-guard">
      <summary>NVMe erase preflight (guarded)</summary>
      <div className="probe-purge-body">
        <p className="probe-purge-warn">
          Evaluates all safety gates in <code>probe::purge::authorize()</code> (requires <code>MAPIO_PURGE_ENABLE=1</code>,{" "}
          <code>MAPIO_PURGE_ALLOWLIST</code>, non-system disk, no mounted volumes, and the ERASE confirmation). Dry-run preflight only — never sends destructive admin commands from the UI.
        </p>
        <div className="probe-purge-grid">
          <label>
            <span className="probe-purge-label">Method</span>
            <select value={method} onChange={(e) => setMethod(e.target.value as PurgePreflightInput["method"])}>
              <option value="sanitize_block">Sanitize — Block Erase (NSID 0)</option>
              <option value="sanitize_crypto">Sanitize — Crypto Erase (NSID 0)</option>
              <option value="sanitize_overwrite">Sanitize — Overwrite (NSID 0)</option>
              <option value="format_user_data">NVMe secure erase (user data)</option>
              <option value="format_crypto">NVMe secure erase (crypto)</option>
            </select>
          </label>
          <label>
            <span className="probe-purge-label">NSID</span>
            <input type="number" min={0} value={nsid} onChange={(e) => setNsid(Math.max(0, Number(e.target.value) || 0))} />
          </label>
        </div>
        <EraseConfirmLock id="probe-purge" value={confirm} onChange={setConfirm} drive={`the device with serial ${id?.serial?.trim() || "not recorded"}`} />
        <div className="probe-purge-checks">
          <div className="probe-purge-checkboxes">
            <label>
              <input type="checkbox" checked={notSystemDisk} onChange={(e) => setNotSystemDisk(e.target.checked)} />
              Confirmed not system / OS disk
            </label>
            <label>
              <input type="checkbox" checked={noMountedVolumes} onChange={(e) => setNoMountedVolumes(e.target.checked)} />
              Confirmed no mounted volumes
            </label>
          </div>
          <button type="button" onClick={runPreflight} disabled={checking || !confirmEnabled(confirm)}>
            {checking ? "Checking gates…" : "3. Confirm"}
          </button>
        </div>
        {result && (
          <div className={`probe-purge-result ${result.authorized ? "ok" : "blocked"}`}>
            <strong>{result.authorized ? "Authorized (Dry-Run)" : "Blocked by Safety Gate"}:</strong> {result.reason}
            {result.authorized && result.opcode != null && (
              <div className="probe-purge-cmd">
                opcode=<code>0x{result.opcode.toString(16)}</code> nsid=<code>{result.nsid}</code> cdw10=<code>0x{(result.cdw10 ?? 0).toString(16)}</code>
              </div>
            )}
          </div>
        )}
      </div>
    </details>
  );
}

/** The run's probe before the first pass and after the last, side by side, with the SMART change between them. */
export function ProbeCompare({ start, end }: { start?: ProbeSnapshot | null; end?: ProbeSnapshot | null }) {
  const rows = smartDeltaRows(start ?? undefined, end ?? undefined);
  const before = start ? buildCards(start) : [];
  const after = end ? buildCards(end) : [];
  return (
    <section className="probe-view probe-compare" aria-label="Drive probe before and after the run">
      <h2>Drive probe: before and after</h2>
      <table className="probe-smart">
        <thead>
          <tr>
            <th>SMART</th>
            <th>Before</th>
            <th>After</th>
            <th>Change</th>
          </tr>
        </thead>
        <tbody>
          {rows.map((r) => (
            <tr key={r.label}>
              <th scope="row">{r.label}</th>
              <td>{r.start}</td>
              <td>{r.end}</td>
              <td>{r.delta}</td>
            </tr>
          ))}
        </tbody>
      </table>
      {!start && !end && <p className="probe-empty">{NOT_RECORDED}</p>}
      <div className="probe-pair">
        {[
          { side: "Before", snap: start, cards: before },
          { side: "After", snap: end, cards: after },
        ].map((col) => (
          <div key={col.side} className="probe-side">
            <h3>{col.side}</h3>
            {!col.snap && <p className="probe-empty">{NOT_RECORDED}</p>}
            {col.cards.map((c) => (
              <article key={c.id} className={cardClass(c)}>
                <h4>{c.title}</h4>
                <dl>
                  {c.rows.map((r) => (
                    <div key={r.label} className="probe-row">
                      <dt>{r.label}</dt>
                      <dd>{r.value}</dd>
                    </div>
                  ))}
                </dl>
              </article>
            ))}
          </div>
        ))}
      </div>
    </section>
  );
}
