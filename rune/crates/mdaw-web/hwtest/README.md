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
