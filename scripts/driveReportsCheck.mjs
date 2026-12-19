// Fixture check of the Drive profile reports view (archive percentiles, fresh vs used).
// Usage: node scripts/driveReportsCheck.mjs <vite url> <reports dir> <fixture dir> <screenshot dir>
// <reports dir> holds the backend's answers for the fixture files (written by the Rust test
// drive_profile_fixture_files_feed_both_reports with MAPIO_DP_FIXTURE_OUT=<fixture dir>). The page's two backend calls are
// answered with them; the check types the fixture paths, runs both reports and asserts what the tables show and what was sent.
import { createRequire } from 'node:module';
import { readFileSync, mkdirSync } from 'node:fs';
import { join } from 'node:path';
const { chromium } = createRequire(import.meta.url)(process.env.PLAYWRIGHT_MODULE || 'playwright');
const [url, reportsDir, fixtureDir, shotDir] = process.argv.slice(2);
if (!url || !reportsDir || !fixtureDir || !shotDir) { console.error('usage: driveReportsCheck.mjs <url> <reports dir> <fixture dir> <screenshot dir>'); process.exit(2); }
const answers = {
  archive_percentile_report: JSON.parse(readFileSync(join(reportsDir, 'archive_percentile_report.json'), 'utf8')),
  compare_fresh_vs_used: JSON.parse(readFileSync(join(reportsDir, 'compare_fresh_vs_used.json'), 'utf8')),
};
mkdirSync(shotDir, { recursive: true });
const browser = await chromium.launch({ headless: true, ...(process.env.MAPIO_CHROMIUM ? { executablePath: process.env.MAPIO_CHROMIUM } : {}) });
const errors = [];
const ok = (cond, what) => { if (!cond) errors.push(what); };
for (const width of [1440, 375]) {
  const page = await browser.newPage({ viewport: { width, height: 1000 } });
  page.on('pageerror', (e) => errors.push(`${width}: ${e.message}`));
  page.on('console', (m) => { if (m.type() === 'error') errors.push(`${width}: ${m.text()}`); });
  await page.addInitScript((a) => {
    window.__calls = [];
    window.__TAURI_INTERNALS__ = {
      invoke: async (cmd, args) => { window.__calls.push({ cmd, args }); if (cmd in a) return a[cmd]; throw new Error(`fixture: no answer for ${cmd}`); },
      transformCallback: () => 0,
    };
  }, answers);
  await page.goto(new URL('/scripts/fixtures/driveReports.html', url).href);
  const files = ['fresh.json', 'used.json', 'third.json'].map((f) => join(fixtureDir, f));
  await page.getByLabel('Drive profile result paths').fill(files.join('\n'));
  await page.getByRole('button', { name: 'Build report' }).click();
  await page.getByText('3 drives').waitFor({ timeout: 5000 });
  const archiveRows = await page.locator('table').first().locator('tbody tr').allInnerTexts();
  ok(archiveRows.some((r) => /Burst write \(MB\/s\)\s+3\s+3000\.0\s+3560\.0\s+4400\.0\s+5800\.0/.test(r)), `${width}: burst row ${JSON.stringify(archiveRows[0])}`);
  ok(archiveRows.length === answers.archive_percentile_report.metrics.length, `${width}: ${archiveRows.length} archive rows`);
  await page.getByLabel('Fresh result path').fill(`"${files[0]}"`);
  await page.getByLabel('Used result path').fill(files[1]);
  await page.getByRole('button', { name: 'Compare' }).click();
  await page.getByText(/fresh \(.*\) vs used/).waitFor({ timeout: 5000 });
  const fvuRows = await page.locator('table').nth(1).locator('tbody tr').allInnerTexts();
  ok(fvuRows.some((r) => /First drop \(GB\)\s+120\.0\s+40\.0\s+-80\.0/.test(r)), `${width}: first-drop row ${JSON.stringify(fvuRows)}`);
  const calls = await page.evaluate(() => window.__calls);
  ok(JSON.stringify(calls[0]?.args?.paths) === JSON.stringify(files), `${width}: archive paths sent ${JSON.stringify(calls[0]?.args)}`);
  ok(calls[1]?.args?.freshPath === files[0] && calls[1]?.args?.usedPath === files[1], `${width}: quotes stripped, paths sent ${JSON.stringify(calls[1]?.args)}`);
  const overflow = await page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth);
  ok(overflow <= 0, `${width}: page scrolls sideways by ${overflow}px`);
  await page.screenshot({ path: join(shotDir, `drive-reports-${width}.png`), fullPage: true });
  await page.close();
}
await browser.close();
console.log(JSON.stringify({ errors }));
if (errors.length) process.exitCode = 1;
