// Interactive degraded-startup GUI walkthrough for L50 (both Windows & Linux synthetic scenarios, real headless Chromium/Edge).
import { build } from "vite";
import { spawn } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import http from "node:http";
import { tmpdir } from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../..");
const entry = path.join(root, "scripts", "checks", "layout", "degradedStartupHarness.tsx");
const work = mkdtempSync(path.join(tmpdir(), "mapio-l50-"));
let server = null;

const cleanup = () => {
  try { server?.close(); server?.closeAllConnections(); } catch { /* ignore */ }
  setTimeout(() => { try { rmSync(work, { recursive: true, force: true }); } catch { /* ignore */ } }, 300);
};

const candidates = [
  process.env.MAPIO_CHROMIUM,
  "C:\\Program Files (x86)\\Microsoft\\Edge\\Application\\msedge.exe",
  "C:\\Program Files\\Microsoft\\Edge\\Application\\msedge.exe",
  "C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe",
  "C:\\Program Files (x86)\\Google\\Chrome\\Application\\chrome.exe",
].filter(Boolean);
const browser = candidates.find((p) => existsSync(p));
if (!browser) {
  console.error("No Edge or Chrome executable found.");
  cleanup();
  process.exit(2);
}

await build({
  root,
  configFile: false,
  publicDir: false,
  logLevel: "warn",
  define: { "process.env.NODE_ENV": '"production"' },
  oxc: { jsx: { runtime: "automatic" } },
  build: {
    outDir: work,
    emptyOutDir: false,
    lib: { entry, name: "MapioL50", formats: ["iife"], fileName: () => "l50.js", cssFileName: "l50" },
    rollupOptions: { output: { codeSplitting: false } },
  },
});

writeFileSync(
  path.join(work, "l50.html"),
  '<!doctype html><html data-theme="dark"><head><meta charset="utf-8"><link rel="stylesheet" href="l50.css"></head><body style="margin:0"><div id="host"></div><pre id="mapio-l50-result">pending</pre><script src="l50.js"></script></body></html>',
);

const TYPES = { "/l50.html": "text/html; charset=utf-8", "/l50.js": "text/javascript; charset=utf-8", "/l50.css": "text/css; charset=utf-8" };
let onResult = null;
server = http.createServer((req, res) => {
  const url = (req.url || "/").split("?")[0];
  if (req.method === "POST" && url === "/result") {
    const chunks = [];
    req.on("data", (c) => chunks.push(c));
    req.on("end", () => {
      try { onResult?.(JSON.parse(Buffer.concat(chunks).toString("utf8"))); }
      catch (e) { onResult?.({ ok: false, error: String(e) }); }
      res.writeHead(204).end();
    });
    return;
  }
  const type = TYPES[url === "/" ? "/l50.html" : url];
  const file = path.join(work, url === "/" ? "l50.html" : url.slice(1));
  if (!type || !existsSync(file)) { res.writeHead(404).end(); return; }
  res.writeHead(200, { "content-type": type, "cache-control": "no-store" }).end(readFileSync(file));
});
await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
const pageUrl = `http://127.0.0.1:${server.address().port}/l50.html`;

const profile = path.join(work, "profile");
mkdirSync(profile, { recursive: true });
const got = new Promise((resolve) => (onResult = resolve));
const child = spawn(browser, ["--headless=new", "--disable-gpu", "--no-first-run", "--no-default-browser-check", "--disable-extensions", `--user-data-dir=${profile}`, "--window-size=1280,800", pageUrl], { stdio: "ignore", windowsHide: true });
const timeout = new Promise((resolve) => setTimeout(() => resolve({ ok: false, error: "Timed out waiting for L50 degraded-startup harness" }), 45000));

const result = await Promise.race([got, timeout]);
try { child.kill(); } catch { /* ignore */ }
cleanup();
console.log(JSON.stringify(result, null, 2));
if (!result?.ok) process.exit(1);
