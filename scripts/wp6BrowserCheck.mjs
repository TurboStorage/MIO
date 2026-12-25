// Browser-fixture verification for WP6 first-run flow and accessibility (synthetic mock API, no live device actions).
import { build } from "vite";
import { spawn, spawnSync } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import http from "node:http";
import { tmpdir } from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const entry = path.join(root, "scripts", "checks", "layout", "wp6Harness.tsx");
const work = mkdtempSync(path.join(tmpdir(), "mapio-wp6-"));
let server = null;

const cleanup = () => {
  try {
    server?.close();
    server?.closeAllConnections();
  } catch { /* ignore */ }
  try {
    rmSync(work, { recursive: true, force: true });
  } catch { /* ignore */ }
};

const candidates = [
  process.env.MAPIO_CHROMIUM,
  "C:\\Program Files (x86)\\Microsoft\\Edge\\Application\\msedge.exe",
  "C:\\Program Files\\Microsoft\\Edge\\Application\\msedge.exe",
  "C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe",
  "C:\\Program Files (x86)\\Google\\Chrome\\Application\\chrome.exe",
  process.env.LOCALAPPDATA && path.join(process.env.LOCALAPPDATA, "Google", "Chrome", "Application", "chrome.exe"),
].filter(Boolean);
const browser = candidates.find((p) => existsSync(p));
if (!browser) {
  console.error("No Edge or Chrome executable found.");
  cleanup();
  process.exit(2);
}

try {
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
      lib: { entry, name: "MapioWp6", formats: ["iife"], fileName: () => "wp6.js", cssFileName: "wp6" },
    },
  });
} catch (err) {
  cleanup();
  throw err;
}

writeFileSync(
  path.join(work, "wp6.html"),
  '<!doctype html><html data-theme="dark"><head><meta charset="utf-8"><link rel="stylesheet" href="wp6.css"></head><body style="margin:0"><div id="host"></div><pre id="mapio-wp6-result">pending</pre><script src="wp6.js"></script></body></html>',
);

const TYPES = { "/wp6.html": "text/html; charset=utf-8", "/wp6.js": "text/javascript; charset=utf-8", "/wp6.css": "text/css; charset=utf-8" };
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
  const type = TYPES[url === "/" ? "/wp6.html" : url];
  const file = path.join(work, url === "/" ? "wp6.html" : url.slice(1));
  if (!type || !existsSync(file)) { res.writeHead(404).end(); return; }
  res.writeHead(200, { "content-type": type, "cache-control": "no-store" }).end(readFileSync(file));
});
await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
const pageUrl = `http://127.0.0.1:${server.address().port}/wp6.html`;

const profile = path.join(work, "profile");
mkdirSync(profile, { recursive: true });
const got = new Promise((resolve) => (onResult = resolve));
const child = spawn(browser, ["--headless=new", "--disable-gpu", "--no-first-run", "--no-default-browser-check", "--disable-extensions", `--user-data-dir=${profile}`, "--window-size=1280,800", pageUrl], { stdio: "ignore", windowsHide: true });
const timeout = new Promise((resolve) => setTimeout(() => resolve({ ok: false, error: "Timed out waiting for WP6 browser harness" }), 60000));
const res = await Promise.race([got, timeout]);
try {
  if (process.platform === "win32" && child.pid) spawnSync("taskkill", ["/pid", String(child.pid), "/T", "/F"], { stdio: "ignore" });
  else child.kill("SIGKILL");
} catch { /* ignore */ }
cleanup();

console.log(JSON.stringify(res, null, 2));
if (!res?.ok) process.exit(1);
