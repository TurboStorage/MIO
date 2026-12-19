import { restoredImportedRuns, uniqueImportedRuns, type ImportedRun } from "./contracts";

const KEY = "mapio.imported";
const DB = "mapio-evidence";
const STORE = "imports";
const SOURCE_STORE = "raw-sources";
const VERSION = 2;
const CHANGE_EVENT = "mapio:imported-evidence-changed";
const CHANNEL = "mapio-imported-evidence";

export interface ImportedSourceText { digest: string; text: string; }

export function loadLegacyImportedEvidence(): ImportedRun[] {
  try {
    const value = JSON.parse(localStorage.getItem(KEY) ?? "[]");
    return Array.isArray(value) ? value.filter((run) => run && typeof run.tool === "string" && Array.isArray(run.rows)) : [];
  } catch { return []; }
}

export async function sha256TextDigest(text: string): Promise<string> {
  if (!globalThis.crypto?.subtle) throw new Error("This runtime cannot verify imported source content.");
  const digest = await globalThis.crypto.subtle.digest("SHA-256", new TextEncoder().encode(text));
  return `sha256:${Array.from(new Uint8Array(digest), (byte) => byte.toString(16).padStart(2, "0")).join("")}`;
}

export async function verifySourceText(digest: string, text: string): Promise<boolean> {
  return await sha256TextDigest(text) === digest;
}

function openDb(): Promise<IDBDatabase> {
  if (typeof indexedDB === "undefined") return Promise.reject(new Error("IndexedDB is unavailable."));
  return new Promise((resolve, reject) => {
    const request = indexedDB.open(DB, VERSION);
    request.onupgradeneeded = () => {
      if (!request.result.objectStoreNames.contains(STORE)) request.result.createObjectStore(STORE);
      if (!request.result.objectStoreNames.contains(SOURCE_STORE)) request.result.createObjectStore(SOURCE_STORE);
    };
    request.onsuccess = () => resolve(request.result);
    request.onerror = () => reject(request.error ?? new Error("Imported evidence database could not be opened."));
    request.onblocked = () => reject(new Error("Imported evidence storage upgrade is blocked by another app window."));
  });
}

async function readDurable(): Promise<{ runs: ImportedRun[] | null; sources: Map<string, string> }> {
  const db = await openDb();
  return new Promise((resolve, reject) => {
    const transaction = db.transaction([STORE, SOURCE_STORE], "readonly");
    const importedRequest = transaction.objectStore(STORE).get(KEY);
    let runs: ImportedRun[] | null = null;
    const sources = new Map<string, string>();
    importedRequest.onsuccess = () => {
      runs = Array.isArray(importedRequest.result) ? importedRequest.result as ImportedRun[] : null;
      for (const digest of new Set((runs ?? []).flatMap((run) => run.source_digest ? [run.source_digest] : []))) {
        const request = transaction.objectStore(SOURCE_STORE).get(digest);
        request.onsuccess = () => { if (typeof request.result === "string") sources.set(digest, request.result); };
      }
    };
    transaction.oncomplete = () => { db.close(); resolve({ runs, sources }); };
    transaction.onerror = () => { db.close(); reject(transaction.error ?? new Error("Imported evidence read failed.")); };
    transaction.onabort = () => { db.close(); reject(transaction.error ?? new Error("Imported evidence read was aborted.")); };
  });
}

/** The returned source status is a transient projection; raw text remains in its own object store. */
export async function loadImportedEvidence(): Promise<ImportedRun[]> {
  const durable = await readDurable();
  const runs = uniqueImportedRuns([], restoredImportedRuns(durable.runs, loadLegacyImportedEvidence())).added;
  const projected: ImportedRun[] = [];
  for (const run of runs) {
    const text = run.source_digest ? durable.sources.get(run.source_digest) : undefined;
    if (text !== undefined && !await verifySourceText(run.source_digest!, text)) {
      throw new Error(`Original source content failed SHA-256 verification for ${run.source_file}; the canonical evidence record is blocked.`);
    }
    projected.push({ ...run, source_status: text === undefined ? "unavailable" : "available_verified" });
  }
  return projected;
}

function notifyChanged() {
  if (typeof window !== "undefined") window.dispatchEvent(new Event(CHANGE_EVENT));
  if (typeof BroadcastChannel !== "undefined") {
    const channel = new BroadcastChannel(CHANNEL);
    channel.postMessage("changed");
    channel.close();
  }
}

/** One read/write transaction persists normalized rows and original source text together. */
export function writeImportedEvidenceTransaction(db: Pick<IDBDatabase, "transaction">, normalizedRuns: ImportedRun[], sourceTexts: readonly ImportedSourceText[]): Promise<void> {
  return new Promise<void>((resolve, reject) => {
    const transaction = db.transaction([STORE, SOURCE_STORE], "readwrite");
    transaction.objectStore(STORE).put(normalizedRuns, KEY);
    const rawStore = transaction.objectStore(SOURCE_STORE);
    const referencedDigests = new Set(normalizedRuns.flatMap((run) => run.source_digest ? [run.source_digest] : []));
    const keysRequest = rawStore.getAllKeys();
    keysRequest.onsuccess = () => {
      for (const key of keysRequest.result) if (typeof key === "string" && !referencedDigests.has(key)) rawStore.delete(key);
    };
    for (const source of sourceTexts) {
      if (!/^sha256:[0-9a-f]{64}$/.test(source.digest)) { transaction.abort(); reject(new Error("Original source digest is malformed.")); return; }
      rawStore.put(source.text, source.digest);
    }
    transaction.oncomplete = () => resolve();
    transaction.onerror = () => reject(transaction.error ?? new Error("Imported evidence and source write failed."));
    transaction.onabort = () => reject(transaction.error ?? new Error("Imported evidence and source write were aborted."));
  });
}

/** Saves normalized records and their original source strings atomically in one IndexedDB transaction. */
export async function saveImportedEvidence(runs: ImportedRun[], sourceTexts: readonly ImportedSourceText[] = []): Promise<void> {
  if (sourceTexts.some((source) => !/^sha256:[0-9a-f]{64}$/.test(source.digest))) throw new Error("Original source digest is malformed.");
  for (const source of sourceTexts) if (!await verifySourceText(source.digest, source.text)) throw new Error("Original source text does not match its SHA-256 digest.");
  const db = await openDb();
  const normalizedRuns = runs.map(({ source_status: _sourceStatus, ...run }) => run);
  try { await writeImportedEvidenceTransaction(db, normalizedRuns, sourceTexts); }
  catch (error) { db.close(); throw error; }
  db.close();
  try { localStorage.setItem(KEY, JSON.stringify(normalizedRuns)); } catch { /* IndexedDB remains canonical. */ }
  notifyChanged();
}

export function subscribeImportedEvidenceChanged(listener: () => void): () => void {
  if (typeof window === "undefined") return () => {};
  window.addEventListener(CHANGE_EVENT, listener);
  const channel = typeof BroadcastChannel !== "undefined" ? new BroadcastChannel(CHANNEL) : null;
  if (channel) channel.addEventListener("message", listener);
  return () => {
    window.removeEventListener(CHANGE_EVENT, listener);
    channel?.close();
  };
}
