// Overflow probe: for each lane/view and window size, report elements that extend past the viewport edge
// and are not inside an intentionally scrolling ancestor. Usage mirrors tabWalk.mjs (vite on 1439).
import { createRequire } from 'node:module';
import { mkdir } from 'node:fs/promises';
const require = createRequire(import.meta.url);
const { chromium } = require(process.env.PLAYWRIGHT_MODULE || 'playwright');
const url = process.env.MAPIO_PREVIEW_URL || 'http://127.0.0.1:1439';
if (new URL(url).port === '8190') throw new Error('Refusing the live app port');
const out = process.env.MAPIO_QA_DIR || 'output/playwright/overflow';
await mkdir(out, { recursive: true });
const browser = await chromium.launch({ headless: true });
const page = await browser.newPage({ viewport: { width: 1600, height: 1000 } });
const views = [
  ['Live', null], ['Files', 'File tree'], ['Files', '3D Map'], ['Drives', 'Drive detail'], ['Drives', 'Tuning'],
  ['Benchmark', null], ['Results', null],
];
const sizes = [[1920, 1080], [1440, 900], [1280, 800], [1024, 700]];
const report = [];
await page.goto(url);
await page.waitForTimeout(1500);
for (const [w, h] of sizes) {
  await page.setViewportSize({ width: w, height: h });
  for (const [lane, tab] of views) {
    await page.locator(`.lane-button[aria-label="${lane}"]`).click();
    if (tab) await page.getByRole('tab', { name: tab, exact: true }).click();
    await page.waitForTimeout(250);
    const bad = await page.evaluate(() => {
      const vw = document.documentElement.clientWidth;
      const scrolls = (el) => { for (let p = el.parentElement; p && p !== document.body; p = p.parentElement) { const o = getComputedStyle(p).overflowX; if (o === 'auto' || o === 'scroll') return true; } return false; };
      const hits = [];
      for (const el of document.querySelectorAll('#root *')) {
        const r = el.getBoundingClientRect();
        if (r.width < 8 || r.height < 8) continue;
        if (r.right > vw + 2 && !scrolls(el)) hits.push(`${el.tagName.toLowerCase()}.${String(el.className).split(' ').slice(0, 2).join('.')} right=${Math.round(r.right)}`);
        if (hits.length >= 6) break;
      }
      return { vw, docScroll: document.documentElement.scrollWidth, hits };
    });
    report.push({ size: `${w}x${h}`, lane, tab, ...bad });
    await page.screenshot({ path: `${out}/${w}x${h}-${lane}-${tab ?? 'main'}.png`.replace(/\s/g, '_'), animations: 'disabled' });
  }
}
console.log(JSON.stringify(report.filter((r) => r.hits.length || r.docScroll > r.vw + 1), null, 2));
console.log(`checked ${report.length} view/size combos`);
await browser.close();
