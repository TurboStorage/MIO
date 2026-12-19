// The one save path for every export (CSV, JSON, PNG, SVG, HTML, Markdown).
// In the Tauri app: a native Save dialog opened by the Rust command `save_export`, which writes the bytes only to the path
// that dialog returned; the webview never names a path. Outside Tauri (the browser preview): an anchor download.
import { invoke } from "@tauri-apps/api/core";

export const EXPORT_FOLDER_KEY = "mapio.exportFolder";

export type SaveOutcome =
  | { status: "saved"; path: string }
  | { status: "cancelled" }
  | { status: "downloaded"; name: string };

export function isTauriRuntime(): boolean {
  return typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;
}

const MIME_EXT: Record<string, string> = {
  "text/csv": "csv",
  "application/json": "json",
  "image/png": "png",
  "image/svg+xml": "svg",
  "text/html": "html",
  "text/markdown": "md",
  "text/plain": "txt",
};

export function extensionForMime(mime: string): string | null {
  return MIME_EXT[mime.split(";")[0].trim().toLowerCase()] ?? null;
}

/** A file name that is plain ASCII on every OS: anything else becomes "-" (the Rust side sanitizes again). */
export function safeExportName(raw: string): string {
  const cleaned = raw.replace(/[^A-Za-z0-9._ ()-]+/g, "-").replace(/\s+/g, " ").trim();
  let out = cleaned.replace(/^[.\s-]+|[.\s]+$/g, "") || "export";
  if (out.length > 120) {
    // Keep the extension when cutting a long name (the Rust side applies the same rule).
    const ext = /\.[A-Za-z0-9]{1,8}$/.exec(out)?.[0] ?? "";
    out = out.slice(0, 120 - ext.length) + ext;
  }
  return out;
}

/** The folder the last export was saved into (remembered in local storage), or null for the Documents\MapIO exports default. */
export function rememberedExportFolder(): string | null {
  try {
    return window.localStorage.getItem(EXPORT_FOLDER_KEY);
  } catch {
    return null;
  }
}

/** Remembers the folder of a path an export was saved to (for a save made by another backend command). */
export function rememberExportFolder(savedPath: string): void {
  rememberFolder(savedPath);
}

function rememberFolder(savedPath: string): void {
  const cut = Math.max(savedPath.lastIndexOf("/"), savedPath.lastIndexOf("\\"));
  if (cut <= 0) return;
  try {
    window.localStorage.setItem(EXPORT_FOLDER_KEY, savedPath.slice(0, cut));
  } catch {
    // Storage can be unavailable (private windows); the next export then uses the default folder.
  }
}

function toBytes(data: string | Uint8Array): Uint8Array {
  return typeof data === "string" ? new TextEncoder().encode(data) : data;
}

function anchorDownload(name: string, bytes: Uint8Array, mime: string): void {
  const blob = new Blob([bytes as BlobPart], { type: mime });
  const url = URL.createObjectURL(blob);
  const a = document.createElement("a");
  a.href = url;
  a.download = name;
  a.style.display = "none";
  document.body.appendChild(a);
  a.click();
  setTimeout(() => {
    a.remove();
    URL.revokeObjectURL(url);
  }, 1000);
}

/**
 * Saves one file. `suggestedName` is the file name without a forced extension; the MIME type decides the extension
 * (a name that already ends in it is kept). Resolves to what happened: saved to a path, cancelled, or downloaded
 * by the browser.
 */
export async function saveFile(suggestedName: string, data: string | Uint8Array, mime: string): Promise<SaveOutcome> {
  const ext = extensionForMime(mime);
  if (!ext) throw new Error(`Export type not allowed: ${mime}`);
  const base = safeExportName(suggestedName);
  const name = base.toLowerCase().endsWith(`.${ext}`) ? base : `${base}.${ext}`;
  const bytes = toBytes(data);
  if (!isTauriRuntime()) {
    anchorDownload(name, bytes, mime);
    return { status: "downloaded", name };
  }
  const headers: Record<string, string> = {
    "x-export-name": encodeURIComponent(name),
    "x-export-mime": mime,
  };
  const folder = rememberedExportFolder();
  if (folder) headers["x-export-folder"] = encodeURIComponent(folder);
  const saved = await invoke<string | null>("save_export", bytes, { headers });
  if (!saved) return { status: "cancelled" };
  rememberFolder(saved);
  return { status: "saved", path: saved };
}

/** Encodes a canvas as PNG bytes (the canvas itself is not changed). */
export function canvasToPngBytes(canvas: HTMLCanvasElement): Promise<Uint8Array> {
  return new Promise((resolve, reject) => {
    canvas.toBlob(async (blob) => {
      if (!blob) {
        reject(new Error("The canvas is empty or cannot be read."));
        return;
      }
      resolve(new Uint8Array(await blob.arrayBuffer()));
    }, "image/png");
  });
}
