// Web spike, real-hardware checks: shared helpers.
//
// The checks drive the web build in the installed Google Chrome (headless, audio not muted)
// against an Arturia MiniFuse 4 and capture the device's six inputs natively with ffmpeg.
// Inputs 5/6 are the device's loopback of its outputs 5/6, so "play on Outputs 5/6" is heard by
// the capture without a cable, sample-exact, and silent in the room.
//
// Needs: the MiniFuse 4 connected (the page is told to use it whatever the system default is:
// `?out=MiniFuse&in=MiniFuse`, see index.html), ffmpeg (avfoundation), playwright-core (PLAYWRIGHT_CORE=/path/to/node_modules/playwright-core when it is not
// resolvable), and the build served on localhost (see README.md here).
const { chromium } = require(process.env.PLAYWRIGHT_CORE || 'playwright-core');
const cp = require('child_process');
const fs = require('fs');
const os = require('os');
const path = require('path');

const OUT = path.join(os.tmpdir(), 'mdaw-hwtest');
fs.mkdirSync(OUT, { recursive: true });
exports.OUT = OUT;

exports.readWav = (file) => {
  const buf = fs.readFileSync(file);
  let off = 12, fmt, data;
  while (off + 8 <= buf.length) {
    const id = buf.toString('ascii', off, off + 4), size = buf.readUInt32LE(off + 4);
    if (id === 'fmt ') fmt = { ch: buf.readUInt16LE(off + 10), rate: buf.readUInt32LE(off + 12), bits: buf.readUInt16LE(off + 22) };
    if (id === 'data') { data = buf.subarray(off + 8, Math.min(buf.length, off + 8 + size)); break; }
    off += 8 + size + (size & 1);
  }
  const n = Math.floor(data.length / 4 / fmt.ch);
  const chans = Array.from({ length: fmt.ch }, () => new Float64Array(n));
  for (let i = 0; i < n; i++) for (let c = 0; c < fmt.ch; c++) chans[c][i] = data.readFloatLE((i * fmt.ch + c) * 4);
  return { rate: fmt.rate, n, chans };
};

// Peak and RMS of every captured channel.
exports.levels = (file) => exports.readWav(file).chans.map((x) => {
  let peak = 0, sum = 0;
  for (const v of x) { peak = Math.max(peak, Math.abs(v)); sum += v * v; }
  return { peak, rms: Math.sqrt(sum / x.length) };
});
// RMS of channel `ch` (1-based) in consecutive windows of `ms` milliseconds.
exports.windows = (file, ch, ms) => {
  const { rate, n, chans } = exports.readWav(file);
  const x = chans[ch - 1], size = Math.round(rate * ms / 1000), out = [];
  for (let at = 0; at + size <= n; at += size) {
    let sum = 0;
    for (let i = at; i < at + size; i++) sum += x[i] * x[i];
    out.push(Math.sqrt(sum / size));
  }
  return out;
};
exports.show = (l) => `peak ${l.peak.toExponential(2)} rms ${l.rms.toExponential(2)}`;

// Records the MiniFuse's inputs for `secs` seconds (32-bit float); resolves to the levels.
exports.capture = (secs, name = 'cap') => new Promise((resolve, reject) => {
  const file = path.join(OUT, `${name}.wav`);
  cp.execFile('ffmpeg', ['-hide_banner', '-loglevel', 'error', '-y', '-f', 'avfoundation', '-i', ':MiniFuse 4', '-t', String(secs), '-c:a', 'pcm_f32le', file],
    (err) => (fs.existsSync(file) ? resolve(exports.levels(file)) : reject(err)));
});

// Playwright mutes headless Chrome by default: without `ignoreDefaultArgs` nothing reaches the device.
exports.launch = async ({ headed = false } = {}) => {
  const browser = await chromium.launch({ channel: 'chrome', headless: !headed, ignoreDefaultArgs: ['--mute-audio'],
    args: ['--use-fake-ui-for-media-stream', '--autoplay-policy=no-user-gesture-required'] });
  const ctx = await browser.newContext({ viewport: { width: 1200, height: 887 } });
  await ctx.grantPermissions(['microphone', 'midi', 'midi-sysex']).catch(() => {});
  const page = await ctx.newPage();
  const logs = [];
  page.on('console', (m) => { if ((m.type() === 'error' || m.type() === 'warning') && !/404/.test(m.text())) logs.push(`${m.type()}: ${m.text().slice(0, 300)}`); });
  page.on('pageerror', (e) => logs.push(`pageerror: ${String(e).slice(0, 300)}`));
  const click = async (x, y, wait = 900) => { await page.mouse.click(x, y); await page.waitForTimeout(wait); };
  const debug = () => page.evaluate(() => window.mdawAudio.debug());
  return { browser, page, logs, click, debug };
};

// The app's start screen -> a project with one audio track listening to In 2, armed, playing on
// Outputs 5/6. Positions are CSS pixels of the 1200x887 window (a new project, default settings).
exports.armInput2OnLoopback = async ({ page, click }, url) => {
  await page.goto(url + (url.includes('?') ? '&' : '?') + 'out=MiniFuse&in=MiniFuse');
  await page.waitForTimeout(4000);
  await click(600, 517, 2500);                              // Start session
  await click(24, 862, 1000);                               // Settings
  await click(880, 458); await click(867, 551, 1500);       // Output channels -> Outputs 5/6
  await click(24, 67, 1200);                                // back to the project
  await click(333, 21, 1000);                               // Song view
  await page.mouse.move(800, 400); await page.waitForTimeout(500);
  await click(350, 61, 700); await click(370, 194, 1000);   // Add track -> Audio
  await click(319, 226, 2500);                              // arm
  await click(333, 205, 800); await click(328, 287, 1500);  // input menu -> In 2
};
