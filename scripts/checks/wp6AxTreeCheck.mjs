import http from "node:http";
import fs from "node:fs";
import path from "node:path";
import os from "node:os";
import { spawn } from "node:child_process";
import { fileURLToPath } from "node:url";
import { build } from "vite";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../..");
const entry = path.join(root, "scripts", "checks", "layout", "wp6Harness.tsx");
const tmp = fs.mkdtempSync(path.join(os.tmpdir(), "mapio-axtree-"));

const edgeCandidates = [
  process.env.MAPIO_CHROMIUM,
  "C:\\Program Files (x86)\\Microsoft\\Edge\\Application\\msedge.exe",
  "C:\\Program Files\\Microsoft\\Edge\\Application\\msedge.exe",
  "C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe",
].filter(Boolean);
const edge = edgeCandidates.find((p) => fs.existsSync(p));
if (!edge) throw new Error("msedge.exe not found");

await build({
  root,
  logLevel: "silent",
  build: {
    outDir: tmp,
    emptyOutDir: true,
    minify: false,
    lib: { entry, formats: ["iife"], name: "wp6", fileName: () => "wp6.js" },
    rollupOptions: { output: { codeSplitting: false, assetFileNames: "wp6.[ext]" } },
  },
  define: { "process.env.NODE_ENV": '"production"' },
});

const outJs = path.join(tmp, "wp6.js");
const outCss = path.join(tmp, "wp6.css");
const html = `<!doctype html><html lang="en"><head><meta charset="utf-8"><title>MapIO AXTree</title>${
  fs.existsSync(outCss) ? `<link rel="stylesheet" href="/wp6.css">` : ""
}</head><body><main><div id="host"></div></main><pre id="mapio-wp6-result"></pre><script src="/wp6.js"></script></body></html>`;

const server = http.createServer((req, res) => {
  if (req.url === "/wp6.js") { res.writeHead(200, { "content-type": "text/javascript" }); fs.createReadStream(outJs).pipe(res); return; }
  if (req.url === "/wp6.css" && fs.existsSync(outCss)) { res.writeHead(200, { "content-type": "text/css" }); fs.createReadStream(outCss).pipe(res); return; }
  if (req.url === "/result" && req.method === "POST") { req.resume(); res.writeHead(204); res.end(); return; }
  res.writeHead(200, { "content-type": "text/html" });
  res.end(html);
});

await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
const port = server.address().port;
const dbgPort = 9229 + Math.floor(Math.random() * 500);

const proc = spawn(edge, [
  "--headless=new",
  "--disable-gpu",
  "--no-first-run",
  `--user-data-dir=${path.join(tmp, "profile")}`,
  `--remote-debugging-port=${dbgPort}`,
  `http://127.0.0.1:${port}/`,
], { stdio: "ignore" });

async function waitForJson(url, tries = 40) {
  for (let i = 0; i < tries; i++) {
    try {
      const r = await fetch(url);
      if (r.ok) return r.json();
    } catch { /* not up yet: ask again */ }
    await new Promise((r) => setTimeout(r, 150));
  }
  throw new Error(`Timed out waiting for ${url}`);
}

try {
  const targets = await waitForJson(`http://127.0.0.1:${dbgPort}/json/list`);
  const page = targets.find((t) => t.type === "page");
  if (!page) throw new Error("No page target");
  const ws = new WebSocket(page.webSocketDebuggerUrl);
  await new Promise((resolve, reject) => { ws.onopen = resolve; ws.onerror = reject; });
  let id = 0;
  const send = (method, params = {}) => new Promise((resolve, reject) => {
    const mid = ++id;
    const onMsg = (ev) => {
      const msg = JSON.parse(ev.data);
      if (msg.id === mid) {
        ws.removeEventListener("message", onMsg);
        if (msg.error) reject(new Error(msg.error.message));
        else resolve(msg.result);
      }
    };
    ws.addEventListener("message", onMsg);
    ws.send(JSON.stringify({ id: mid, method, params }));
  });

  await send("Page.enable");
  await send("Accessibility.enable");

  for (let i = 0; i < 60; i++) {
    const res = await send("Runtime.evaluate", {
      expression: "document.getElementById('mapio-wp6-result')?.textContent || ''",
      returnByValue: true,
    });
    if (res.result.value) break;
    await new Promise((r) => setTimeout(r, 200));
  }

  const ax = await send("Accessibility.getFullAXTree");
  const nodes = ax.nodes.filter((n) => !n.ignored);
  const byRole = (role) => nodes.filter((n) => n.role?.value === role);
  const named = (n) => (n.name?.value ?? "").trim();

  const buttons = byRole("button");
  const unnamedButtons = buttons.filter((b) => !named(b));
  const headings = byRole("heading");
  const unnamedHeadings = headings.filter((h) => !named(h));
  const alerts = byRole("alert");
  const landmarks = nodes.filter((n) => ["main", "navigation", "complementary", "banner"].includes(n.role?.value));
  const tabs = byRole("tab");
  const unnamedTabs = tabs.filter((t) => !named(t));

  console.log(JSON.stringify({
    ok: unnamedButtons.length === 0 && unnamedHeadings.length === 0 && unnamedTabs.length === 0 && alerts.length >= 1,
    totalAXNodes: nodes.length,
    buttons: buttons.length,
    unnamedButtons: unnamedButtons.length,
    headings: headings.length,
    unnamedHeadings: unnamedHeadings.length,
    tabs: tabs.length,
    unnamedTabs: unnamedTabs.length,
    alerts: alerts.map((a) => ({ name: named(a), description: a.description?.value ?? "" })),
    landmarks: landmarks.map((l) => l.role?.value),
  }, null, 2));

  ws.close();
  if (unnamedButtons.length || unnamedHeadings.length || unnamedTabs.length || alerts.length === 0) {
    process.exitCode = 1;
  }
} finally {
  proc.kill();
  server.close();
  try {
    await new Promise((r) => setTimeout(r, 200));
    fs.rmSync(tmp, { recursive: true, force: true });
  } catch { /* Edge may still hold profile lock briefly */ }
}
