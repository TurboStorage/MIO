// Opens a saved run on the Results page in several window sizes and checks that the time axis under its chart can be
// reached by scrolling. It uses the browser preview (made-up runs); nothing is measured.
//   npx vite build --outDir dist
//   PLAYWRIGHT_MODULE=playwright-core MAPIO_BROWSER_CHANNEL=msedge node scripts/resultsAxisCheck.mjs [dist] [picture.png]
import http from "node:http";
import fs from "node:fs";
import path from "node:path";
import { createRequire } from "node:module";

const { chromium } = createRequire(import.meta.url)(process.env.PLAYWRIGHT_MODULE || "playwright");
const root = path.resolve(process.argv[2] ?? "dist");
const picture = process.argv[3];
const types = { ".html": "text/html", ".js": "text/javascript", ".css": "text/css", ".svg": "image/svg+xml", ".json": "application/json", ".wasm": "application/wasm" };
const server = http.createServer((req, res) => {
  const wanted = path.join(root, decodeURIComponent(new URL(req.url, "http://x").pathname));
  const file = wanted.startsWith(root) && fs.existsSync(wanted) && fs.statSync(wanted).isFile() ? wanted : path.join(root, "index.html");
  res.writeHead(200, { "content-type": types[path.extname(file)] ?? "application/octet-stream" });
  res.end(fs.readFileSync(file));
}).listen(0, "127.0.0.1");
await new Promise((done) => server.once("listening", done));
const url = `http://127.0.0.1:${server.address().port}/`;
const browser = await chromium.launch({ headless: true, channel: process.env.MAPIO_BROWSER_CHANNEL, executablePath: process.env.MAPIO_CHROMIUM });

const SIZES = [[1920, 1080], [1600, 1000], [1366, 768], [1280, 720], [1000, 700], [700, 900]];
const results = await Promise.all(SIZES.map(async ([width, height]) => {
  const page = await browser.newPage({ viewport: { width, height }, colorScheme: "light" });
  await page.goto(url);
  await page.getByRole("button", { name: "Results", exact: true }).first().click();
  await page.getByText(/Burst protocol/).last().click();
  await page.locator(".analysis-chart-panel canvas").first().waitFor();
  await page.waitForTimeout(800);
  // Scrolls every part of the page that a person can scroll to its end, then asks whether the bottom of the chart is in sight.
  const seen = await page.evaluate(() => {
    document.activeElement?.blur();
    const charts = [...document.querySelectorAll(".analysis-chart-panel canvas")];
    const chart = charts.sort((a, b) => b.clientHeight - a.clientHeight)[0];
    let below = 0;
    for (let e = chart.parentElement; e; e = e.parentElement) {
      // The scrolling of the body belongs to the window, which is the last step here.
      if (e === document.body) continue;
      const how = getComputedStyle(e).overflowY;
      if (how === "visible" && e !== document.documentElement) continue;
      if (how === "auto" || how === "scroll" || e === document.documentElement) e.scrollTop += Math.max(0, chart.getBoundingClientRect().bottom - Math.min(innerHeight, e.getBoundingClientRect().bottom));
      const edge = e === document.documentElement ? innerHeight : e.getBoundingClientRect().bottom;
      below = Math.max(below, Math.round(chart.getBoundingClientRect().bottom - edge));
    }
    return { below, height: chart.clientHeight };
  });
  if (picture && width === 1920) {
    const clip = await page.evaluate(() => {
      document.querySelector(".analysis-workspace-column").scrollTop = 1e6;
      const chart = document.querySelector(".analysis-chart-panel").getBoundingClientRect();
      const head = [...document.querySelectorAll(".analysis-workspace-column > *")].map((e) => e.getBoundingClientRect()).find((r) => r.bottom < chart.top + 1 && r.bottom > chart.top - 30);
      return { x: chart.left - 12, y: head.top - 12, width: chart.width + 24, height: chart.bottom - head.top + 24 };
    });
    await page.waitForTimeout(300);
    await page.screenshot({ path: picture, clip });
  }
  await page.close();
  return { size: `${width}x${height}`, ...seen };
}));
await browser.close();
server.close();
const faults = results.filter((r) => r.below > 1 || r.height < 50);
for (const r of results) console.log(`${r.size}: chart ${r.height} px high, ${r.below > 1 ? `${r.below} px of it cannot be reached` : "time axis can be reached"}`);
process.exitCode = faults.length ? 1 : 0;
