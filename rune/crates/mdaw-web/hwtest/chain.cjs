// MiniFuse input 2 -> the web app (audio track, In 2, armed) -> Outputs 5/6 -> the loopback:
// levels, monitoring latency, the queues' counters; then a pad, a recorded take and its
// playback with the track disarmed.
// usage: node chain.cjs [url] [--headed]     (default url: http://localhost:8765/)
const path = require('path');
const { OUT, capture, launch, show, armInput2OnLoopback } = require('./hw.cjs');
const { latency } = require('./latency.cjs');

const argv = process.argv.slice(2);
const url = argv.find((a) => a.startsWith('http')) || 'http://localhost:8765/';

(async () => {
  const app = await launch({ headed: argv.includes('--headed') });
  const { page, click, debug, logs } = app;
  try {
    await armInput2OnLoopback(app, url);
    const before = await debug();
    let l = await capture(6, 'monitor');
    const after = await debug();
    console.log('monitoring   input 2:', show(l[1]), '| loopback:', show(l[4]));
    console.log('latency      ', JSON.stringify(latency(path.join(OUT, 'monitor.wav'), 2, 5)));
    console.log('in 6 s       input underruns +%d, dropped frames +%d, output underruns +%d',
      after.input.underruns - before.input.underruns, after.input.droppedFrames - before.input.droppedFrames, after.output.underruns - before.output.underruns);
    console.log('queues       ', JSON.stringify({ target: after.target, queued: after.queued, inputBlock: after.input.blockFrames, recordLatency: after.input.recordLatency }));

    const pad = capture(3, 'pad');
    await page.waitForTimeout(1200); await click(361, 840, 300);  // Kick pad
    console.log('pad          loopback:', show((await pad)[4]));

    await click(581, 21, 5000);                                   // record
    await page.keyboard.press('Space'); await page.waitForTimeout(1500);
    await click(319, 226, 1500);                                  // disarm
    console.log('disarmed     loopback:', show((await capture(2, 'idle'))[4]));
    await click(551, 21, 600); await click(551, 21, 600);         // stop twice: back to the start
    const play = capture(4, 'take');
    await page.waitForTimeout(800); await page.keyboard.press('Space');
    console.log('take plays   loopback:', show((await play)[4]));
    await page.screenshot({ path: path.join(OUT, 'take.png') });
    if (logs.length) console.log(logs.join('\n'));
  } finally { await app.browser.close(); }
})();
