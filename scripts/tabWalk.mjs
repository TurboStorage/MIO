import { createRequire } from 'node:module';
import { mkdir, writeFile } from 'node:fs/promises';

const require = createRequire(import.meta.url);
const { chromium } = require(process.env.PLAYWRIGHT_MODULE || 'playwright');
const url = process.env.MAPIO_PREVIEW_URL || 'http://127.0.0.1:1439';
if (new URL(url).port === '8190') throw new Error('Refusing the live app port');
const out = process.env.MAPIO_QA_DIR || 'output/playwright/mapio';
await mkdir(out, { recursive: true });
const browser = await chromium.launch({ headless: true, ...(process.env.MAPIO_CHROMIUM ? { executablePath: process.env.MAPIO_CHROMIUM } : {}) });
const page = await browser.newPage({ viewport: { width: 1600, height: 1000 } });
const errors = [];
let transition = 'startup';
let completed = 0;
page.on('pageerror', e => errors.push({ transition, message: e.stack || e.message }));
page.on('console', m => { if (m.type() === 'error') errors.push({ transition, message: m.text() }); });

const lanes = [
  { name: 'Live', views: ['Overview', 'All drives', 'Live feed', 'Memory', 'GPU'] },
  { name: 'Files', views: ['File tree', 'Rankings', 'Map', 'Routes', 'River', '3D Map'] },
  { name: 'Drives', views: ['Drive detail', 'Tuning'] },
  { name: 'Benchmark', views: ['Setup and run'] },
  { name: 'Results', views: ['Run library and charts', 'Replay activity'] },
];

async function checkView(label) {
  if (!(await page.locator('#root').innerText()).trim()) errors.push({ transition: label, message: 'Blank root' });
  if (await page.locator('[data-view-error]').count()) errors.push({ transition: label, message: 'Error boundary shown' });
}

async function chooseTheme(theme) {
  await page.getByRole('button', { name: 'Settings', exact: true }).click();
  await page.getByRole('button', { name: theme, exact: true }).click();
  await page.getByRole('button', { name: 'Close settings', exact: true }).click();
}

async function captureLane(lane, theme, size) {
  await page.locator(`.lane-button[aria-label="${lane}"]`).click();
  await page.waitForTimeout(100);
  await page.screenshot({ path: `${out}/${theme}-${size}-${lane.toLowerCase()}.png`, animations: 'disabled' });
}

try {
  await page.goto(url);
  await page.waitForTimeout(1500);
  for (const theme of ['Crystal Frost', 'Crystal Obsidian']) {
    await chooseTheme(theme);
    const themeKey = theme === 'Crystal Frost' ? 'light' : 'graphite';
    for (const viewport of [{ width: 1600, height: 1000, key: '1600x1000' }, { width: 1280, height: 800, key: '1280x800' }, { width: 960, height: 800, key: '960x800' }]) {
      await page.setViewportSize({ width: viewport.width, height: viewport.height });
      for (const lane of ['Live', 'Drives', 'Benchmark', 'Results']) await captureLane(lane, themeKey, viewport.key);
      await page.getByRole('button', { name: 'Files', exact: true }).click();
      await page.getByRole('tab', { name: '3D Map', exact: true }).click();
      await page.waitForTimeout(100);
      await page.screenshot({ path: `${out}/${themeKey}-${viewport.key}-files-3d-map.png`, animations: 'disabled' });
    }
  }

  for (const lane of lanes) {
    transition = `lane ${lane.name}`;
    await page.locator(`.lane-button[aria-label="${lane.name}"]`).click();
    const viewTabs = page.locator('.lane-view-nav [role="tab"]');
    const actual = await viewTabs.allTextContents();
    for (const view of lane.views) {
      transition = `${lane.name} -> ${view}`;
      if (!actual.some((name) => name.trim() === view)) {
        errors.push({ transition, message: 'Expected lane route is missing' });
        continue;
      }
      await page.getByRole('tab', { name: view, exact: true }).click();
      await checkView(transition);
      completed++;
    }
  }

  transition = 'Results empty-state actions';
  await page.locator('.lane-button[aria-label="Results"]').click();
  await page.getByRole('tab', { name: 'Run library and charts', exact: true }).click();
  await page.getByRole('button', { name: 'Import or compare runs', exact: true }).click();
  await page.getByText('Drop result files from fio', { exact: false }).waitFor({ state: 'visible' });
  await checkView(transition);
  await page.screenshot({ path: `${out}/results-empty-import.png`, animations: 'disabled' });
  await page.getByRole('button', { name: 'Open Benchmark setup', exact: true }).click();
  await page.getByRole('tab', { name: 'Setup and run', exact: true }).waitFor({ state: 'visible' });
  await checkView('Results empty-state benchmark route');

  transition = 'Ctrl+K command palette';
  await page.keyboard.press('Control+k');
  await page.getByRole('dialog').waitFor({ state: 'visible' });
  if (!(await page.getByRole('dialog').innerText()).trim()) errors.push({ transition, message: 'Command palette opened empty' });
  await page.keyboard.press('Escape');
  await page.getByRole('dialog').waitFor({ state: 'hidden' });

  // Exercise the error boundary as a separate fixture; its expected thrown error is not a product error.
  transition = 'error boundary recovery fixture';
  const fixture = await browser.newPage();
  await fixture.goto(new URL('/scripts/fixtures/errorBoundary.html', url).href);
  await fixture.getByRole('button', { name: 'Crash fixture view' }).click();
  await fixture.getByRole('alert').waitFor();
  if (!(await fixture.locator('nav').isVisible())) errors.push({ transition, message: 'Boundary hid navigation' });
  await fixture.screenshot({ path: `${out}/boundary-recovery.png`, animations: 'disabled' });
  await fixture.getByRole('button', { name: 'Reload view' }).click();
  await fixture.getByRole('button', { name: 'Crash fixture view' }).waitFor();
  if (await fixture.getByRole('alert').count()) errors.push({ transition, message: 'Boundary failed to recover' });
  await fixture.close();
} catch (error) {
  errors.push({ transition, message: error.stack || String(error) });
} finally {
  await writeFile(`${out}/errors.json`, JSON.stringify(errors, null, 2));
  await browser.close();
}
console.log(JSON.stringify({ routes: completed, errors }, null, 2));
if (errors.length) process.exitCode = 1;
