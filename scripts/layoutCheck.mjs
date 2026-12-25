// Layout check: renders the new meter, result-trust, comparison and pre-run-summary components with the app's real stylesheets
// in a headless Edge or Chrome, at several container widths in both themes, and fails on horizontal scroll, clipped text, or
// anything sticking out of its container. Uses the same Vite dependency as the desktop frontend and the system browser.
//
//   npm run layout
//   env MAPIO_CHROMIUM=<path to msedge.exe / chrome.exe>      (when the browser is not in a standard place)
//   env MAPIO_LAYOUT_VIEWPORTS=1400x900,700x900                (window sizes; the app's viewport breakpoints apply at 700)
//
// How the result gets back: the script serves the test page from a local port on 127.0.0.1 and the page POSTs its measurements
// to it. (Reading the browser's stdout does not work reliably with Edge on Windows.)
// Exit code: 0 all clear, 1 a layout problem (or a broken checker), 2 no browser or no result.
import { build } from "vite";
import { spawn, spawnSync } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import http from "node:http";
import { tmpdir } from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const entry = path.join(root, "scripts", "checks", "layout", "harness.tsx");
const work = mkdtempSync(path.join(tmpdir(), "mapio-layout-"));
let server = null;
const cleanup = () => {
  try {
    server?.close();
    server?.closeAllConnections();
  } catch {
    /* already closed */
  }
  try {
    rmSync(work, { recursive: true, force: true });
  } catch {
    /* a browser may still hold a file; the temp folder is harmless */
  }
};

const candidates = [
  process.env.MAPIO_CHROMIUM,
  "C:\\Program Files (x86)\\Microsoft\\Edge\\Application\\msedge.exe",
  "C:\\Program Files\\Microsoft\\Edge\\Application\\msedge.exe",
  "C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe",
  "C:\\Program Files (x86)\\Google\\Chrome\\Application\\chrome.exe",
  process.env.LOCALAPPDATA && path.join(process.env.LOCALAPPDATA, "Google", "Chrome", "Application", "chrome.exe"),
  "/usr/bin/google-chrome",
  "/usr/bin/chromium",
  "/usr/bin/chromium-browser",
  "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
  "/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge",
].filter(Boolean);
const browser = candidates.find((p) => existsSync(p));
if (!browser) {
  console.error("No Edge or Chrome found. Set MAPIO_CHROMIUM to the browser's .exe path and run again.\nLooked in:\n  " + candidates.join("\n  "));
  cleanup();
  process.exit(2);
}

// 1. Bundle the harness with the real components and stylesheets.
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
      lib: {
        entry, name: "MapioLayout", formats: ["iife"],
        fileName: () => "harness.js", cssFileName: "harness",
      },
    },
  });
} catch (error) {
  cleanup();
  throw error;
}
writeFileSync(
  path.join(work, "harness.html"),
  '<!doctype html><html data-theme="dark"><head><meta charset="utf-8"><link rel="stylesheet" href="harness.css"></head><body style="margin:0;padding:8px"><div id="host" style="box-sizing:border-box"></div><pre id="mapio-layout-result">pending</pre><script src="harness.js"></script></body></html>',
);

// 2. A tiny local server: it hands out the page and receives the result.
const TYPES = { "/harness.html": "text/html; charset=utf-8", "/harness.js": "text/javascript; charset=utf-8", "/harness.css": "text/css; charset=utf-8" };
let onResult = null;
server = http.createServer((req, res) => {
  const url = (req.url || "/").split("?")[0];
  if (req.method === "POST" && url === "/result") {
    const chunks = [];
    req.on("data", (c) => chunks.push(c));
    req.on("end", () => {
      try {
        onResult?.(JSON.parse(Buffer.concat(chunks).toString("utf8")));
      } catch (e) {
        onResult?.({ error: `the page sent a result that could not be read: ${e}` });
      }
      res.writeHead(204).end();
    });
    return;
  }
  const type = TYPES[url === "/" ? "/harness.html" : url];
  const file = path.join(work, url === "/" ? "harness.html" : url.slice(1));
  if (!type || !existsSync(file)) {
    res.writeHead(404).end();
    return;
  }
  res.writeHead(200, { "content-type": type, "cache-control": "no-store" }).end(readFileSync(file));
});
await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
const pageUrl = `http://127.0.0.1:${server.address().port}/harness.html`;

function killTree(child) {
  try {
    if (process.platform === "win32" && child.pid) spawnSync("taskkill", ["/pid", String(child.pid), "/T", "/F"], { stdio: "ignore" });
    else child.kill("SIGKILL");
  } catch {
    /* already gone */
  }
}

// 3. Open the page in the browser at each window size and wait for the result.
async function runAt(width, height) {
  const notes = [];
  for (const headless of ["--headless=new", "--headless"]) {
    const profile = path.join(work, `profile-${width}-${headless.replace(/\W/g, "")}`);
    mkdirSync(profile, { recursive: true });
    const got = new Promise((resolve) => (onResult = resolve));
    const child = spawn(browser, [headless, "--disable-gpu", "--no-first-run", "--no-default-browser-check", "--disable-extensions", "--disable-background-networking", `--user-data-dir=${profile}`, `--window-size=${width},${height}`, pageUrl], { stdio: "ignore", windowsHide: true });
    let exitCode = "running";
    child.on("error", (e) => notes.push(`${headless}: could not start the browser: ${e.message}`));
    // A browser that quit without posting anything will not post later: give it a moment, then stop waiting.
    const quit = new Promise((resolve) =>
      child.on("exit", (code) => {
        exitCode = code;
        setTimeout(() => resolve(null), 3000);
      }),
    );
    let timeoutId;
    const timeout = new Promise((resolve) => {
      timeoutId = setTimeout(() => resolve(null), 90000);
    });
    const result = await Promise.race([got, quit, timeout]);
    clearTimeout(timeoutId);
    killTree(child);
    onResult = null;
    if (result) return result;
    notes.push(`${headless}: no result (browser exit code: ${exitCode})`);
  }
  return { error: notes.join("\n") };
}

const viewports = (process.env.MAPIO_LAYOUT_VIEWPORTS || "1400x900,700x900").split(",").map((s) => s.trim().split("x").map(Number));
const all = [];
let hardError = null;
for (const [w, h] of viewports) {
  console.log(`Checking in ${path.basename(browser)} at window ${w}x${h} ...`);
  const out = await runAt(w, h);
  if (out.error) {
    hardError = `window ${w}x${h}: ${out.error}`;
    break;
  }
  for (const r of out.results) all.push({ ...r, window: `${w}x${h}` });
}
cleanup();
if (hardError) {
  console.error("\nCould not complete the check: " + hardError);
  process.exit(2);
}

// 4. Judge.
const real = all.filter((r) => !r.canary);
const canary = all.filter((r) => r.canary);
let canaryBroken = false;
for (const c of canary) {
  const kinds = new Set(c.findings.map((f) => f.kind));
  if (!kinds.has("clipped") || (c.width < 400 && !kinds.has("horizontal-scroll") && !kinds.has("outside"))) canaryBroken = true;
}
if (canary.length === 0) canaryBroken = true;

const group = (rows) => {
  const map = new Map();
  for (const r of rows) {
    for (const f of r.findings) {
      const key = `${r.fixture}|${r.width}|${f.kind}|${f.el}|${f.detail}`;
      const e = map.get(key) ?? { fixture: r.fixture, width: r.width, f, where: new Set() };
      e.where.add(`${r.theme}, window ${r.window}`);
      map.set(key, e);
    }
  }
  return [...map.values()];
};
const failing = group(real.filter((r) => !r.stress));
const stress = group(real.filter((r) => r.stress));
const tested = real.filter((r) => !r.stress).length;

const print = (rows, label) => {
  for (const e of rows) console.log(`${label}  ${e.fixture} @ ${e.width}px  [${[...e.where].join(" | ")}]\n        ${e.f.kind}: ${e.f.el} (${e.f.detail})${e.f.text ? `  "${e.f.text}"` : ""}`);
};
console.log("");
print(failing, "FAIL");
if (stress.length) {
  console.log(`\nInformation only (240px is narrower than the app's smallest supported window):`);
  print(stress, "note");
}

mkdirSync(path.join(root, "output", "layout-check"), { recursive: true });
writeFileSync(path.join(root, "output", "layout-check", "report.json"), JSON.stringify({ browser, viewports, tested, failing: failing.length, stress: stress.length, canaryBroken, failures: failing.map((e) => ({ fixture: e.fixture, width: e.width, ...e.f, where: [...e.where] })) }, null, 2));

console.log(`\n${tested} fixture/width/theme combinations checked, ${failing.length} problem${failing.length === 1 ? "" : "s"}.`);
if (canaryBroken) {
  console.error("The checker did not detect its own deliberate canary: the result cannot be trusted. Do not read the line above as a pass.");
  process.exit(1);
}
if (failing.length) process.exit(1);
console.log("No horizontal scroll, clipped text or overflow found.");
