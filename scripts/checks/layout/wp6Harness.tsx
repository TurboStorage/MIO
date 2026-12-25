import "../../../src/styles.css";
import { createRoot } from "react-dom/client";
import { flushSync } from "react-dom";
import BenchRunner from "../../../src/components/BenchRunner";
import BenchSaveWarning from "../../../src/components/BenchSaveWarning";
import { BenchmarkProvider } from "../../../src/BenchmarkContext";
import { installFocusTrap } from "../../../src/focusTrap";
import { api } from "../../../src/api";
import type { BenchRun, DriveInfo } from "../../../src/types";

const settle = async () => {
  await (document as any).fonts?.ready;
  await new Promise((r) => setTimeout(r, 30));
};

const report = (obj: unknown) => {
  const text = JSON.stringify(obj);
  document.getElementById("mapio-wp6-result")!.textContent = text;
  fetch("/result", { method: "POST", headers: { "content-type": "application/json" }, body: text }).catch(() => {});
};

function assert(cond: unknown, msg: string): asserts cond {
  if (!cond) throw new Error(msg);
}

async function main() {
  const cleanupTrap = installFocusTrap(document);
  let benchStartCalls = 0;

  const mockDrives: DriveInfo[] = [
    { d: "S:", label: "Synthetic fixture target (no disk I/O)", total: 256e9, free: 180e9, removable: false, fs: "NTFS", iface: "NVMe" },
  ];
  const savedRun: BenchRun = {
    id: 701,
    label: "Saved short read fixture",
    drive: "S:",
    when: Date.UTC(2026, 11, 18, 1, 0, 0),
    size_mb: 256,
    secs: 3,
    status: "completed",
    fixture_only: true,
    total_bytes_r: 512e6,
    total_bytes_w: 0,
    results: [
      {
        name: "SEQ 1M Q8 T1 read",
        engine: "iocp",
        bs: 1048576,
        qd: 8,
        threads: 1,
        passes: 1,
        pass_mbps: [3.2e9],
        seq: true,
        read_pct: 100,
        secs: 3,
        bytes_r: 512e6,
        bytes_w: 0,
        ops_r: 500,
        ops_w: 0,
        mbps: 3.2e9,
        iops: 3051,
        lat_avg_us: 2600,
        p50_us: 2400,
        p95_us: 3200,
        p99_us: 4100,
        p999_us: 0,
        p9999_us: 0,
        p99999_us: 0,
        p999999_us: 0,
        p9999999_us: 0,
        p99999999_us: 0,
        p999999999_us: 0,
        max_us: 6000,
        pre: false,
        slowest_pct: null,
        retested: false,
        steady: null,
        steady_at_s: 0,
        hist: [],
        series: [],
        flags: [],
      },
    ],
  };

  let emitSaveErr: ((msg: string) => void) | undefined;
  api.onBenchSaveError = async (cb) => { emitSaveErr = cb; return () => {}; };
  api.benchHistory = async () => [savedRun];
  api.benchEngineStatuses = async () => [
    { name: "fio", available: false, version: null, path: null },
    { name: "diskspd", available: false, version: null, path: null },
    { name: "iometer", available: false, version: null, path: null },
    { name: "elbencho", available: false, version: null, path: null },
  ] as any;
  api.benchPhysicalCores = async () => 8;
  api.probeDrive = async () => ({ volume: "S:", bus: "NVMe", model: "Fixture", serial: "FIXTURE", revision: "1.0", letters: ["S:"] } as any);
  api.benchStart = async () => { benchStartCalls += 1; return 1; };

  const host = document.getElementById("host")!;
  const root = createRoot(host);
  flushSync(() => {
    root.render(
      <BenchmarkProvider>
        <div className="app-main" style={{ padding: 12 }}>
          <BenchSaveWarning />
          <BenchRunner target="S:" drives={mockDrives} />
        </div>
      </BenchmarkProvider>,
    );
  });
  await settle();

  // 1. Short file-read quick start populates profile & shows target, setup writes, duration, permissions, unavailable engines
  const quickBtn = [...host.querySelectorAll<HTMLButtonElement>("button")].find((b) => b.textContent?.includes("Use short file-read check"));
  assert(quickBtn, "Missing quick-start short file-read button");
  flushSync(() => quickBtn.click());
  await settle();

  const text = host.textContent ?? "";
  assert(text.includes("First-run quick start: Short file-read check"), "Missing quick-start heading");
  assert(text.includes("Standard user permissions"), "Missing permissions disclosure");
  assert(text.includes("Microsoft DiskSpd, fio, Iometer, elbencho"), "Missing unavailable engines disclosure");
  assert(text.includes("256 MiB") || text.includes("268 MB"), "Missing 256 MiB setup write disclosure");

  // 2. Open Review & Start dialog, verify alertdialog + Escape + Cancel + focus restoration, and ZERO benchStart calls
  const reviewBtn = host.querySelector<HTMLButtonElement>(".bw-start-btn");
  assert(
    reviewBtn && !reviewBtn.disabled,
    `Review & Start button disabled (exists=${!!reviewBtn}, disabled=${reviewBtn?.disabled}, fieldsetDisabled=${reviewBtn?.closest("fieldset")?.disabled}, alert=${host.querySelector('[role="alert"]')?.textContent ?? "none"})`,
  );
  reviewBtn.focus();
  flushSync(() => reviewBtn.click());
  await settle();

  const dialog = document.querySelector<HTMLElement>('[role="alertdialog"][aria-modal="true"]');
  assert(dialog, "Confirm benchmark alertdialog did not open");
  assert(dialog.getAttribute("aria-labelledby") === "bench-review-title", "Missing aria-labelledby on alertdialog");

  const cancelBtn = [...dialog.querySelectorAll<HTMLButtonElement>("button")].find((b) => b.textContent?.trim() === "Cancel");
  assert(cancelBtn, "Missing distinct Cancel button in alertdialog");
  cancelBtn.focus();
  dialog.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true }));
  await settle();
  assert(!document.querySelector('[role="alertdialog"][aria-modal="true"]'), "Escape did not close alertdialog");
  assert(document.activeElement === reviewBtn, "Focus did not restore to Review & Start button after Escape");

  flushSync(() => reviewBtn.click());
  await settle();
  const dialog2 = document.querySelector<HTMLElement>('[role="alertdialog"][aria-modal="true"]')!;
  const cancelBtn2 = [...dialog2.querySelectorAll<HTMLButtonElement>("button")].find((b) => b.textContent?.trim() === "Cancel")!;
  flushSync(() => cancelBtn2.click());
  await settle();
  assert(!document.querySelector('[role="alertdialog"][aria-modal="true"]'), "Cancel did not close alertdialog");
  assert(document.activeElement === reviewBtn, "Focus did not restore to Review & Start button after Cancel");
  assert(benchStartCalls === 0, "benchStart must never be called during review/cancel");

  // 2b. Changed target while review dialog is open must block Confirm and prevent benchStart
  const twoDrives: DriveInfo[] = [
    ...mockDrives,
    { d: "T:", label: "Second synthetic fixture target", total: 256e9, free: 180e9, removable: false, fs: "NTFS", iface: "NVMe" },
  ];
  flushSync(() => {
    root.render(
      <BenchmarkProvider>
        <div className="app-main" style={{ padding: 12 }}>
          <BenchSaveWarning />
          <BenchRunner target="S:" drives={twoDrives} />
        </div>
      </BenchmarkProvider>,
    );
  });
  await settle();
  const reviewBtnChanged = host.querySelector<HTMLButtonElement>(".bw-start-btn")!;
  flushSync(() => reviewBtnChanged.click());
  await settle();
  flushSync(() => {
    root.render(
      <BenchmarkProvider>
        <div className="app-main" style={{ padding: 12 }}>
          <BenchSaveWarning />
          <BenchRunner target="T:" drives={twoDrives} />
        </div>
      </BenchmarkProvider>,
    );
  });
  await settle();
  const changedDialog = document.querySelector<HTMLElement>('[role="alertdialog"][aria-modal="true"]');
  assert(changedDialog, "Review alertdialog closed unexpectedly before target-change block assertion");
  assert(changedDialog.textContent?.includes("The target or profile changed"), "Missing target-changed alert text in review dialog");
  const confirmChangedBtn = [...changedDialog.querySelectorAll<HTMLButtonElement>("button")].find((b) => /Confirm and start/i.test(b.textContent ?? ""));
  assert(confirmChangedBtn && confirmChangedBtn.disabled, "Confirm button must be disabled when target changes during review");
  const cancelChangedBtn = [...changedDialog.querySelectorAll<HTMLButtonElement>("button")].find((b) => b.textContent?.trim() === "Cancel")!;
  flushSync(() => cancelChangedBtn.click());
  await settle();
  flushSync(() => {
    root.render(
      <BenchmarkProvider>
        <div className="app-main" style={{ padding: 12 }}>
          <BenchSaveWarning />
          <BenchRunner target="S:" drives={mockDrives} />
        </div>
      </BenchmarkProvider>,
    );
  });
  await settle();
  assert(benchStartCalls === 0, "benchStart must remain 0 after target-changed review block");

  // 3. Error announcement via role="alert"
  assert(emitSaveErr, "Save error listener not installed");
  flushSync(() => emitSaveErr!("Simulated disk full"));
  await settle();
  const alertEl = host.querySelector('[role="alert"]');
  assert(alertEl?.textContent?.includes("Simulated disk full"), "Error announcement missing from role=alert");

  // 4. Saved-result reopening from Saved runs drawer
  const savedBtn = [...host.querySelectorAll<HTMLButtonElement>("button")].find((b) => b.textContent?.includes("Saved runs"));
  assert(savedBtn, "Saved runs button not found");
  flushSync(() => savedBtn.click());
  await settle();
  const runCard = host.querySelector<HTMLButtonElement>(".br-run-main");
  assert(runCard?.textContent?.includes("Saved short read fixture"), "Saved run card not rendered");
  flushSync(() => runCard.click());
  await settle();
  assert(host.textContent?.includes("SEQ 1M Q8 T1 read"), "Clicking saved run did not reopen its results");

  // 5. Small-screen overflow & unclipped primary control check on Setup + Results
  const overflowFailures: string[] = [];
  const checkWidth = async (phase: string, w: number) => {
    host.style.width = `${w}px`;
    await settle();
    if (host.scrollWidth > host.clientWidth + 1) {
      overflowFailures.push(`${phase} width ${w}: host scrollWidth=${host.scrollWidth} > clientWidth=${host.clientWidth}`);
    }
    const hr = host.getBoundingClientRect();
    for (const btn of host.querySelectorAll<HTMLButtonElement>("button.primary, .bw-quickstart button")) {
      if (btn.offsetParent === null) continue;
      const br = btn.getBoundingClientRect();
      if (br.width > 0 && br.right > hr.right + 1) {
        overflowFailures.push(`${phase} width ${w}: button "${btn.textContent?.trim()}" clipped (${Math.round(br.right)} > ${Math.round(hr.right)})`);
      }
    }
  };
  for (const w of [480, 700, 1280]) await checkWidth("results", w);
  const setupBtn = [...host.querySelectorAll<HTMLButtonElement>("button")].find((b) => b.textContent?.includes("Show progress in Setup") || b.textContent?.includes("Back to setup"));
  if (setupBtn) {
    flushSync(() => setupBtn.click());
    for (const w of [480, 700, 1280]) await checkWidth("setup", w);
  }

  cleanupTrap();
  report({ ok: overflowFailures.length === 0, overflowFailures, benchStartCalls });
}

main().catch((err) => {
  report({ ok: false, error: err instanceof Error ? err.stack || err.message : String(err) });
});
