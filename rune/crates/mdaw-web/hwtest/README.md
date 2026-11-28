# Web spike: checks on the real audio interface

`chain.cjs` runs the web build in the installed Google Chrome against an Arturia MiniFuse 4 and
measures what reaches the hardware: the device's inputs 5/6 are a loopback of its outputs 5/6,
so the app plays on "Outputs 5/6" and ffmpeg records all six inputs natively (no cable, nothing
audible).

```sh
cd rune
crates/mdaw-web/build.sh --out /tmp/mdaw-web
python3 -m http.server 8765 -d /tmp/mdaw-web &
PLAYWRIGHT_CORE=$(npm root -g)/playwright-core node crates/mdaw-web/hwtest/chain.cjs
```

It prints the level of input 2 and of the loopback (the armed track at its −6 dB fader), the
monitoring latency (`latency.cjs`: cross-correlation of the two), the queues' underrun counters
over 6 s, a pad's level, and a recorded take playing back with the track disarmed. Captures go
to `$TMPDIR/mdaw-hwtest`.

Things that cost time:

- Playwright starts headless Chrome with `--mute-audio`; `hw.cjs` removes it.
- The MiniFuse's input noise is mains hum, which is periodic: zero runs and correlation peaks
  repeat every 20 ms. Use the counters (`mdawAudio.debug()`) for dropouts, and the high-passed
  correlation for latency.
- Chrome's default microphone is per profile (it is not always the system default).
- The clicks are window positions: a changed layout needs new ones (`hw.cjs`).
