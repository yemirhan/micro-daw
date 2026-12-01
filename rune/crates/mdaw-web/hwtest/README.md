# Web spike: checks on the real audio interface

`chain.cjs` runs the web build in the installed Google Chrome against an Arturia MiniFuse 4 and
measures what reaches the hardware: the device's inputs 5/6 are a loopback of its outputs 5/6,
so the app plays on "Outputs 5/6" and ffmpeg records all six inputs natively (no cable, nothing
audible).

```sh
cd rune
crates/mdaw-web/build.sh --threads --out /tmp/mdaw-web     # or without --threads
crates/mdaw-web/serve.py 8765 /tmp/mdaw-web &
PLAYWRIGHT_CORE=$(npm root -g)/playwright-core node crates/mdaw-web/hwtest/chain.cjs
```

It prints which thread the engine is on, the level of input 2 and of the loopback (the armed
track at its −6 dB fader), the monitoring latency (`latency.cjs`: cross-correlation of the two),
the queues' underrun counters over 6 s, how much of the loopback goes silent while the page's
main thread is blocked for a second, a pad's level, and a recorded take playing back with the
track disarmed. Captures go to `$TMPDIR/mdaw-hwtest`. `--monitor-only` stops after the latency.

The page is opened with `?out=MiniFuse&in=MiniFuse`: the device whose name contains that text
stands in for the system default, so the checks do not depend on (or change) the system's
devices.

Things that cost time:

- Playwright starts headless Chrome with `--mute-audio`; `hw.cjs` removes it.
- The MiniFuse's input noise is mains hum, which is periodic: zero runs and correlation peaks
  repeat every 20 ms. Use the counters (`mdawAudio.debug()`) for dropouts, and the high-passed
  correlation for latency.
- Chrome's default microphone is per profile (it is not always the system default), and the
  system default changes when a device is plugged in: hence `?out=` / `?in=`.
- A context at another rate than the device costs latency (48 kHz on the 44.1 kHz MiniFuse:
  11 ms): `?rate=N` forces the engine's rate to measure it.
- The clicks are window positions: a changed layout needs new ones (`hw.cjs`).

## Other browsers: `browser-probe/`

`probe.py PORT DIR LOGFILE` serves a build like `serve.py` and adds a script to the page
(`probe.js`) that posts what it finds to the log, one JSON line each: what the browser has
(isolation, WebGPU, `setSinkId`, Web MIDI), whether the app started, the audio context's state,
the engine's thread and quanta every 3 s, and messages from the engine worklet (its `initSync`,
its first `process`). The page starts its audio after a synthetic key event; where the context
stays suspended (no real gesture), the probe renders the engine for one second in an
`OfflineAudioContext` instead (same worklet, same shared memory) and reports the quanta.

```sh
crates/mdaw-web/hwtest/browser-probe/probe.py 8771 /tmp/mdaw-web /tmp/probe.log &
open -a Safari 'http://localhost:8771/?nudge'      # a browser nothing can drive: read the log
PLAYWRIGHT_CORE=… node crates/mdaw-web/hwtest/browser-probe/run.cjs webkit http://localhost:8771/ --click
```

`run.cjs <chromium|firefox|webkit> URL [--click] [--headed] [--shot]` opens the page in a
Playwright browser, clicks once (a real gesture, so the live context starts) and prints the
probe's lines. `?nudge` sends the page synthetic resize / focus events: a hidden tab gets no
animation frames, so the app never polls and never hands the core over without them.
`?offline` forces the offline render where the live context runs.

