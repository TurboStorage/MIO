// Changes every control of the benchmark setup page once and checks that a test can still be started afterwards.
// It uses the browser preview (made-up drives); nothing is measured.
//   npx vite build --outDir dist
//   PLAYWRIGHT_MODULE=playwright-core MAPIO_BROWSER_CHANNEL=msedge node scripts/setupStartCheck.mjs [dist]
import http from "node:http";
import fs from "node:fs";
import path from "node:path";
import { createRequire } from "node:module";

const { chromium } = createRequire(import.meta.url)(process.env.PLAYWRIGHT_MODULE || "playwright");
const root = path.resolve(process.argv[2] ?? "dist");
const types = { ".html": "text/html", ".js": "text/javascript", ".css": "text/css", ".svg": "image/svg+xml", ".json": "application/json", ".wasm": "application/wasm" };
const server = http.createServer((req, res) => {
  const wanted = path.join(root, decodeURIComponent(new URL(req.url, "http://x").pathname));
  const file = wanted.startsWith(root) && fs.existsSync(wanted) && fs.statSync(wanted).isFile() ? wanted : path.join(root, "index.html");
  res.writeHead(200, { "content-type": types[path.extname(file)] ?? "application/octet-stream" });
  res.end(fs.readFileSync(file));
}).listen(0, "127.0.0.1");
await new Promise((done) => server.once("listening", done));
const url = `http://127.0.0.1:${server.address().port}/`;

/**
 * Changes after which the start is refused on purpose, with the reason. A line here must name a combination that MapIO
 * really cannot run; a setting that is merely empty or unknown to the check is a fault.
 */
const REFUSED_ON_PURPOSE = [];

const browser = await chromium.launch({ headless: true, channel: process.env.MAPIO_BROWSER_CHANNEL, executablePath: process.env.MAPIO_CHROMIUM });
const CONTROLS = ".bw-shell select, .bw-shell input, .be select, .be input";

async function open() {
  const page = await browser.newPage({ viewport: { width: 1600, height: 1000 } });
  // Long enough for a busy computer; a control that cannot be changed is reported, not waited out.
  page.setDefaultTimeout(30000);
  await setUp(page);
  return page;
}
/** A fresh page with a target chosen and every part of the setup unfolded. */
async function setUp(page) {
  await page.goto(url);
  await page.evaluate(() => localStorage.clear());
  await page.reload();
  await page.getByRole("button", { name: "Benchmark", exact: true }).first().click();
  await page.locator("#bench-target button", { hasText: "D:" }).first().click();
  for (let round = 0; round < 3; round++) {
    await page.evaluate(() => {
      for (const d of document.querySelectorAll(".bw-shell details, .be details")) d.open = true;
      for (const b of document.querySelectorAll('.bw-shell button[aria-expanded="false"], .be button[aria-expanded="false"]')) if (!b.disabled) b.click();
    });
    await page.waitForTimeout(150);
  }
}
const state = (page) => page.evaluate(() => ({
  start: [...document.querySelectorAll(".bw-start-btn")].some((b) => !b.disabled),
  notice: [...document.querySelectorAll('.notice[role="alert"]')].map((n) => n.textContent.trim()).join(" "),
}));
const list = (page) => page.evaluate((css) => [...document.querySelectorAll(css)].map((e, i) => {
  const label = (e.getAttribute("aria-label") ?? e.closest("label")?.textContent ?? e.title ?? e.placeholder ?? "").replace(/\s+/g, " ").trim().slice(0, 90);
  return { i, tag: e.tagName, type: e.type, label, off: e.disabled || e.readOnly || e.offsetParent === null, options: e.tagName === "SELECT" ? [...e.options].filter((o) => !o.disabled).map((o) => o.value) : [] };
}), CONTROLS);

const first = await open();
const before = await state(first);
const controls = await list(first);
await first.close();
if (!before.start) {
  console.log("The start button is off before anything is changed:", JSON.stringify(before));
  process.exit(1);
}
const todo = controls.filter((c) => !c.off && !["file", "radio", "search", "range"].includes(c.type));
const seen = [];
const LIMIT = { timeout: 5000 };
async function worker() {
  const page = await open();
  for (let c = todo.shift(); c; c = todo.shift()) {
    await setUp(page);
    const el = page.locator(CONTROLS).nth(c.i);
    const steps = c.tag === "SELECT" ? c.options.map((v) => [`choose ${v || "(empty)"}`, () => el.selectOption(v, LIMIT)])
      : c.type === "checkbox" ? [["switch", () => el.click(LIMIT)], ["switch back", () => el.click(LIMIT)]]
      : c.type === "number" ? [["empty", () => el.fill("", LIMIT)], ["1", () => el.fill("1", LIMIT)], ["64", () => el.fill("64", LIMIT)]]
      : [["empty", () => el.fill("", LIMIT)], ["text", () => el.fill("test", LIMIT)]];
    for (const [what, act] of steps) {
      let note = "";
      try {
        await act();
        await el.blur().catch(() => {});
        await page.waitForTimeout(60);
      } catch (e) {
        note = `not changed: ${String(e.message).split("\n")[0].slice(0, 80)}`;
      }
      seen.push({ control: c.label || `(${c.tag} ${c.i})`, what, note, ...(await state(page)) });
      if (note) break;
    }
  }
  await page.close();
}
await Promise.all(Array.from({ length: Number(process.env.MAPIO_CHECK_PAGES ?? 4) }, worker));
await browser.close();
server.close();

const said = (r) => `${r.control} | ${r.what}`;
const refused = seen.filter((r) => !r.start || r.notice);
const faults = refused.filter((r) => !REFUSED_ON_PURPOSE.some(([re]) => re.test(said(r))));
const skipped = seen.filter((r) => r.note);
console.log(`${controls.length} controls, ${controls.filter((c) => c.off).length} off or hidden, ${seen.length} changes made, ${refused.length - faults.length} refused on purpose, ${skipped.length} could not be changed, ${faults.length} faults`);
for (const r of skipped) console.log("not changed:", said(r), r.note);
for (const r of faults) console.log("FAULT:", said(r), "| start", r.start ? "on" : "off", "|", r.notice.slice(0, 140));
process.exitCode = faults.length || seen.length < 50 ? 1 : 0;
