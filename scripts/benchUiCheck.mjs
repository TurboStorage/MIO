import { createRequire } from 'node:module';
import { mkdir } from 'node:fs/promises';
const { chromium } = createRequire(import.meta.url)(process.env.PLAYWRIGHT_MODULE || 'playwright');
const browser = await chromium.launch({ headless:true, executablePath:process.env.MAPIO_CHROMIUM });
await mkdir('output/benchmark-qa',{recursive:true});
const errors=[];
for (const width of [1440,375]) {
  const page=await browser.newPage({viewport:{width,height:1000}});
  page.on('pageerror',e=>errors.push(e.message));
  page.on('console',m=>{if(m.type()==='error')errors.push(m.text())});
  await page.goto('http://127.0.0.1:1442');
  await page.locator('[data-layout="bench"]').click();
  await page.waitForTimeout(1500);
  await page.screenshot({path:`output/benchmark-qa/benchmark-${width}.png`});
  if(await page.locator('[data-view-error]').count()) errors.push('Benchmark boundary shown');
  await page.close();
}
await browser.close();
console.log(JSON.stringify(errors));
if(errors.length)process.exitCode=1;
