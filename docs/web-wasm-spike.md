# Web (wasm32) spike

Branch `web-wasm-spike`, 2026-11-27. Goal: see how far the Rust app gets in the browser through
Rune's experimental web target (`WEB.md` in the pinned Rune checkout). Not meant to ship. Every
web change is behind `cfg(target_arch = "wasm32")` or a target-specific dependency, and the
native build and tests are unchanged.

## Result

| Step | State |
| --- | --- |
| `mdaw-model`, `mdaw-dsp`, `mdaw-engine` compile for `wasm32-unknown-unknown` | yes (only uuid's `js` RNG was needed) |
| Whole workspace (`mdaw-app` included) compiles | yes |
| UI runs in Chromium (WebGPU) | yes: start screen, Beat view, Song view, Settings, transport, step sequencer |
| Sound | yes: pads and the sequencer play through an AudioWorklet; measured on the MiniFuse 4 (a pad on Outputs 5/6 arrives on the device's loopback) |
| MIDI | yes with a simulated Web MIDI device (note in → pad plays); real hardware not tried |
| Audio devices | yes: the browser's outputs and inputs listed in Settings; output chosen with `setSinkId` (the real MiniFuse 4 listed, chosen, 6 outputs, pairs 1/2 · 3/4 · 5/6) |
| Audio input / recording | yes, measured on the MiniFuse 4 in Chrome 156: input 2 → armed track → Outputs 5/6 → loopback, 48–60 ms later (it was 129 ms and more before the queue was paced); a take records and plays back. Inputs 1/2 only (Chrome's limit) |
| Files, projects, settings persistence, packs, plugins | no (see "Where it stops") |

Screenshots (headless Chrome, 1200×887 CSS px): `docs/web-wasm-spike/01-start.png` …
`12-real-input-take.png` (08–09: the real MiniFuse 4 as output; 11: the input menu on the real
MiniFuse; 12: a take recorded from its input 2).

Release wasm: 16.0 MB raw, 6.5 MB gzip (no `wasm-opt`). About 2 MB of it is the embedded piano
MP3s, ~0.4 MB the app fonts, ~0.14 MB the bundled pack catalog.

## Build and run

```sh
rustup target add wasm32-unknown-unknown
cargo install wasm-bindgen-cli --version 0.2.130 --locked   # the version in rune/Cargo.lock
cd rune
crates/mdaw-web/build.sh            # release; --dev for fast rebuilds
python3 -m http.server 8000 -d target/web   # open http://localhost:8000 in Chrome
```

`build.sh` runs Rune's `scripts/web-build.sh mdaw-web --no-html`, then copies
`crates/mdaw-web/web/{index.html,worklet.js}` and Rune's Inter faces into the output.

## How it works

- `mdaw-web` is a separate `cdylib` crate (empty on native) whose `#[wasm_bindgen(start)]` runs
  `mdaw_app::spec(true)`: the **headless** services (offline engine driven by the UI clock,
  in-memory settings, offline pack connector), but drawn in a real canvas.
- **Sound.** `Driver::Offline` already rendered the engine core on the UI thread up to the UI
  clock and threw the output away. On wasm32 each quantum goes to `mdaw_app::web_audio`, which
  hands each poll's blocks to the page; the page posts them to an AudioWorklet (`worklet.js`)
  that plays them from a FIFO. The worklet reports its queue every 256 frames; the report wakes
  the app, which renders just what brings the queue back to its target (six "Buffer size"
  buffers: 1536 frames, 32 ms, by default). So the audio clock paces the engine and the queue
  cannot grow. (The first version rendered up to the UI clock: after any main-thread stall the
  queue stayed 100–170 ms long.) A stall longer than the target is heard as a gap: 1536 frames
  hold while the transport plays, 1024 underrun several times a second. It is a stopgap (see
  next steps).
- **MIDI.** midir's Web MIDI backend (patched, `vendor/midir`). The browser build enables MIDI at
  session start; with no hot-plug thread, `MidiHost::poll` re-reads Web MIDI's port list every
  500 ms. midir asks for sysex access, so Chrome shows a permission prompt.
- **Devices.** The page enumerates `navigator.mediaDevices` (asking for the microphone once when
  the names are hidden: browsers show device names only after it) and reports the lists to
  `web_audio`, which the Settings page and the track input menus read like cpal's lists.
  Choosing an output calls `AudioContext.setSinkId`; the output worklet is rebuilt with the
  device's `destination.maxChannelCount` channels (discrete) and writes the mix to the chosen
  pair. Safari / Firefox have no `setSinkId` (the default output only).
- **Input.** While an audio track is armed, `web_audio::pump_input` asks the page to open the
  chosen input (`getUserMedia`, echo cancellation / noise suppression / AGC off). An input
  worklet interleaves it in 128-frame blocks, `audio_input_push` feeds them into the engine's
  `input_pair` queue, exactly where the cpal input callback pushes natively; monitoring and
  recording then work unchanged. The engine reads that queue in bursts (one per poll), so its
  cushion is told to cover a burst (`InputFeed::hint_block`, one and a half buffers: 384
  frames). Chrome gives a page at most 2 input channels: for the 6-input MiniFuse 4,
  `channelCount: {exact: 6}` or `{min: 3}` fails with `OverconstrainedError` and the track's
  capability is `max: 2`, so only inputs 1/2 exist in the browser (the track's input menu says
  so).
- **Measured latency** (MiniFuse 4, Chrome 156, 256-sample buffer; input 2's noise → armed
  track → Outputs 5/6 → the device's loopback, cross-correlated): 48–60 ms from the input to
  the output over nine runs, with no underrun in 6 s headless and an occasional input underrun
  in a visible window (0–2 per run of 6–20 s). `?cushion=512` had none in 20 s, for ~75 ms;
  `?target=N` sets the output queue. The record compensation uses an estimate of the same
  round trip (54 ms). ~18 ms of it is what Chrome reports as its own output latency.
- **Checks on the hardware**: `rune/crates/mdaw-web/hwtest/` (real Chrome + ffmpeg recording
  the MiniFuse's inputs; `mdawAudio.debug()` in the console gives the queues' counters and the
  input levels).

## cfg / stub list per crate

- **workspace `Cargo.toml`**: `rune` without features; `web-time = "1"`; `[patch]` `midir` →
  `vendor/midir`.
- **vendor/midir** (0.10.4): `|access: JsValue|` / `|_error: JsValue|` closure annotations
  (current wasm-bindgen no longer infers them); `#![allow(dead_code, deprecated)]` so the path
  dependency doesn't add warnings natively.
- **mdaw-model**: uuid `js` feature on wasm32; `task::detach` (thread on native, inline on
  wasm32); `web_time::Instant` in `settings.rs`; `fsio.rs` import tidy.
- **mdaw-dsp**: nothing (its `thread::scope` uses are in tests).
- **mdaw-engine**: `web_time::Instant`; `load_pad_buffer_async` and sampler loaders use
  `task::detach`; `preload_kit_buffers` is sequential on wasm32; `InputFeed::hint_block` (new,
  unused natively). The piano sample loader's
  `Builder::spawn` fails gracefully on wasm32, so the piano uses its synthesized fallback.
- **mdaw-audio-host**: `web_time::Instant` only. Not used on the web (the offline driver is).
  cpal compiles with its null host for wasm32.
- **mdaw-midi**: `web_time::Instant`; periodic port scan in `poll` on wasm32.
- **mdaw-packs**: rustls / webpki-roots native only; `http::TlsConnector` is a stub that fails
  every request on wasm32; the startup cleanup thread is skipped (the ready gate opens at once);
  `PackService` workers use `task::detach`. `std::time::SystemTime` stays in
  `installer.rs` / `lock.rs` / `store.rs` (it meets `fs::Metadata`): those paths panic on wasm32
  if reached, but they only run for installs, which can't download.
- **mdaw-plugin-host**: nothing (its non-macOS stub already compiles).
- **mdaw-app**: Rune's `native-file-dialog` / `tooling` features native only; `rusty-leveldb`
  native only (`electron_import::read_db` returns an error on wasm32); headless packs folder is a
  fixed path on wasm32; `web_audio` module (wasm32: output sink and its pacing, device lists,
  output / input hooks, input feed); on wasm32 `Services::advance` renders what the page's
  output queue lacks (the UI clock until audio starts), `apply_audio_settings` also goes to the
  page, `pump_audio_io`
  runs `web_audio::pump_input`, `refresh_audio_devices` asks the page, `App::poll` takes new
  device lists, and the output status line describes the browser output; `start_session`
  enables MIDI on wasm32 even headless; `web_time` for `Instant` / `SystemTime`; browser
  listing uses `task::detach`; the track input menu has a line about the browser's 2 inputs.
- **mdaw-web** (new): entry point, `set_audio_sink`, `audio_output_report`, `set_audio_hooks`,
  `audio_devices`, `audio_output_info`, `audio_input_opened` / `_failed` / `_push`,
  `audio_debug`, `audio_tune`; `web/index.html`, `web/worklet.js` (`mdaw-out`, `mdaw-in`),
  `build.sh`, `hwtest/`.

## Where it stops, and why

1. **Audio runs on the main thread**, which costs ~50 ms from input to output (measured, see
   above) and a gap whenever the page stalls for longer than the queue: too late to play a
   guitar through. The real design puts `mdaw_engine::core::Core` in the AudioWorklet (a few
   milliseconds, no main-thread gaps). The blocker: the control side talks to the core through SPSC rings whose
   commands carry `Arc` / `Box` payloads (pointers), so the core must share the app's wasm
   memory. That needs wasm threads: a shared `WebAssembly.Memory` (`+atomics,+bulk-memory`,
   nightly `-Z build-std`, the workspace pins stable 1.99.1), `SharedArrayBuffer` (COOP/COEP
   headers), and instantiating the same module inside the `AudioWorkletGlobalScope`. The
   alternative is a pointer-free (serialized) command protocol and a separate core-only wasm.
2. **No file system.** `std::fs` returns errors on wasm32: the sample browser ("Choose
   folder…"), project open/save, export, recovery and user kits do nothing. Needs the File System
   Access API / IndexedDB (OPFS) behind the existing `fsio` / `FsReader` seams.
3. **Nothing persists.** Settings are `SettingsStore::in_memory()`; a reload resets the app.
   localStorage/IndexedDB backing for `SettingsStore` is the smallest next step.
4. **Packs.** The HTTP client is blocking sockets + rustls on threads; the web needs `fetch`
   (async) and an async rework of `PackStore` / `PackInstaller` (threads, condvars, file locks).
5. **AU plugins**: AU hosting is macOS-only (Web Audio Modules would be the web equivalent).
   **Inputs beyond the first 2**: Chrome's `getUserMedia` stops at 2 channels per device
   (verified on the MiniFuse 4), so inputs 3–6 cannot be reached from a page; Safari / Firefox
   were not tried.
6. **UI copy** still describes the desktop app ("Audio is off in this run", "saved on this
   computer", update checks).
7. Only tested in Google Chrome 156 on macOS (headless and a visible window, fresh profiles).
   Safari / Firefox were not tried. On the real MiniFuse 4 everything was measured through the
   device's loopback (Outputs 5/6 → inputs 5/6), which proves the signal reaches the hardware
   on that pair; nobody listened on Outputs 1/2, and the input was the noise of a connected
   guitar, not playing. One report of "I can't hear the guitar on input 2" (track on In 2)
   could not be reproduced with these checks: `mdawAudio.debug()` in that browser's console
   shows whether the input is open, its levels and the queues.

## Next steps (rough effort)

| Step | Effort |
| --- | --- |
| Settings + autosaved project in localStorage / IndexedDB | 1 day |
| Web-specific UI copy, hide desktop-only items (updater, plugins, audio devices) | 0.5–1 day |
| Size: `wasm-opt -Oz`, fetch the piano MP3s instead of embedding, trim symphonia codecs | 1 day |
| Samples / projects via File System Access API + drag-and-drop, export as download | 3–5 days |
| Engine core in the AudioWorklet (shared memory + nightly build-std + COOP/COEP) | 1–2 weeks |
| Packs over `fetch` (async rework of store / installer, OPFS storage) | 3–5 days |
| Move the input into the worklet core (no main-thread hop) | 1–2 days (after the worklet core) |
| Inputs 3+ of an interface: not possible in Chrome; a native helper streaming them to the page, or Firefox / Safari if they pass more channels | unknown (try the other browsers first: 0.5 day) |
| Safari / Firefox and real-hardware MIDI pass | 1–2 days |
