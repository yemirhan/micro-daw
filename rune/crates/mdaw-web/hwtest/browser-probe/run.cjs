// node run.cjs <chromium|firefox|webkit> <url> [--headed] [--click]
// Opens the probe page and waits for the probe's 'done' line in the page's own reports.
const pw = require(process.env.PLAYWRIGHT_CORE);
const [name, url, ...flags] = process.argv.slice(2);
const headed = flags.includes('--headed');
const click = flags.includes('--click');

(async () => {
  const opts = { headless: !headed };
  if (name === 'firefox') {
    opts.firefoxUserPrefs = {
      'media.navigator.permission.disabled': true,
      'media.navigator.streams.fake': true,
      'dom.webgpu.enabled': true,
    };
  }
  if (name === 'chromium') {
    opts.channel = 'chrome';
    opts.args = ['--enable-unsafe-webgpu', '--use-fake-ui-for-media-stream', '--use-fake-device-for-media-stream'];
  }
  const browser = await pw[name].launch(opts);
  const page = await browser.newPage({ viewport: { width: 1280, height: 800 } });
  page.on('console', (m) => { if (['error', 'warning'].includes(m.type())) console.log(`[console.${m.type()}]`, m.text().slice(0, 400)); });
  page.on('pageerror', (e) => console.log('[pageerror]', String(e).slice(0, 400)));
  let done;
  const finished = new Promise((r) => { done = r; });
  page.on('request', (req) => {
    if (!req.url().endsWith('/__log')) return;
    const line = req.postData();
    console.log(line);
    if (line.includes('"kind":"done"') || line.includes('"status":"') && !line.includes('(removed')) done();
  });
  await page.goto(url);
  if (click) {
    // A real (trusted) click: the page's audio may start.
    await page.waitForTimeout(3000);
    await page.mouse.click(640, 400);
  }
  await Promise.race([finished, page.waitForTimeout(40000)]);
  await page.waitForTimeout(500);
  if (flags.includes('--shot')) await page.screenshot({ path: `${__dirname}/${name}.png` });
  await browser.close();
})().catch((e) => { console.error('run failed:', e); process.exit(1); });
