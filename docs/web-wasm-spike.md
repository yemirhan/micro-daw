# Web (wasm32) spike

Branch `web-wasm-spike`, 2026-11-27 to 29. Goal: see how far the Rust app gets in the browser
through Rune's experimental web target (`WEB.md` in the pinned Rune checkout). Not meant to
ship. Every web change is behind `cfg(target_arch = "wasm32")` or a target-specific dependency,
and the native build and tests are unchanged.

There are two web builds. `build.sh --threads` runs the engine core on the browser's audio
thread (shared wasm memory); the plain `build.sh` keeps it on the main thread and needs no
special toolchain or hosting.

## Result

| Step | State |
| --- | --- |
| `mdaw-model`, `mdaw-dsp`, `mdaw-engine` compile for `wasm32-unknown-unknown` | yes (only uuid's `js` RNG was needed) |
| Whole workspace (`mdaw-app` included) compiles | yes |
| UI runs in Chromium (WebGPU) | yes: start screen, Beat view, Song view, Settings, transport, step sequencer |
| Sound | yes: pads and the sequencer play through an AudioWorklet, with `--threads` rendered on the audio thread itself; measured on the MiniFuse 4 (a pad on Outputs 5/6 arrives on the device's loopback) |
| MIDI | yes with a simulated Web MIDI device (note in → pad plays); real hardware not tried |
| Audio devices | yes: the browser's outputs and inputs listed in Settings; output chosen with `setSinkId` (the real MiniFuse 4 listed, chosen, 6 outputs, pairs 1/2 · 3/4 · 5/6) |
| Audio input / recording | yes, measured on the MiniFuse 4 in Chrome 156 (input 2 → armed track → Outputs 5/6 → loopback). With `--threads`: 17 ms later at a 256-sample buffer, 14 ms at 128, and a page blocked for a second is not heard. Without: 48–60 ms, and the sound stops while the page is blocked. A take records and plays back. Inputs 1/2 only (Chrome's limit) |
| Files, projects, settings persistence, packs, plugins | no (see "Where it stops") |

Screenshots (headless Chrome, 1200×887 CSS px): `docs/web-wasm-spike/01-start.png` …
`12-real-input-take.png` (08–09: the real MiniFuse 4 as output; 11: the input menu on the real
MiniFuse; 12: a take recorded from its input 2).

Release wasm: 16.0 MB raw, 6.5 MB gzip (no `wasm-opt`), 16.6 MB / 6.5 MB with `--threads`. About
2 MB of it is the embedded piano MP3s, ~0.4 MB the app fonts, ~0.14 MB the bundled pack catalog.

## Build and run

```sh
rustup target add wasm32-unknown-unknown
rustup component add rust-src                               # --threads builds the standard library
cargo install wasm-bindgen-cli --version 0.2.130 --locked   # the version in rune/Cargo.lock
cd rune
crates/mdaw-web/build.sh --threads          # release; --dev for fast rebuilds
crates/mdaw-web/serve.py 8000 target/web    # open http://localhost:8000 in Chrome
```

`build.sh` runs Rune's `scripts/web-build.sh mdaw-web --no-html`, then copies
`crates/mdaw-web/web/` (the page and its worklets) and Rune's Inter faces into the output.
`serve.py` is a static server that sends the two cross-origin isolation headers the shared
memory needs. Without `--threads` the build needs neither `rust-src` nor `serve.py` (any static
server will do), and the engine stays on the main thread.

## How it works

- `mdaw-web` is a separate `cdylib` crate (empty on native) whose `#[wasm_bindgen(start)]` runs
  `mdaw_app::spec(true)`: the **headless** services (offline engine driven by the UI clock,
  in-memory settings, offline pack connector), but drawn in a real canvas.
- **Sound, main-thread build.** `Driver::Offline` already rendered the engine core on the UI thread up to the UI
  clock and threw the output away. On wasm32 each quantum goes to `mdaw_app::web_audio`, which
  hands each poll's blocks to the page; the page posts them to an AudioWorklet (`worklet.js`)
  that plays them from a FIFO. The worklet reports its queue every 256 frames; the report wakes
  the app, which renders just what brings the queue back to its target (six "Buffer size"
  buffers: 1536 frames, 32 ms, by default). So the audio clock paces the engine and the queue
  cannot grow. (The first version rendered up to the UI clock: after any main-thread stall the
  queue stayed 100–170 ms long.) A stall longer than the target is heard as a gap: 1536 frames
  hold while the transport plays, 1024 underrun several times a second.
- **Sound, `--threads`: the core on the audio thread.** The control side talks to the core
  through lock-free rings whose commands carry pointers (`Arc`, `Box`), so the core can only
  move to another thread that sees the same memory. The build therefore has a shared wasm
  memory, and the page's AudioWorklet instantiates the same wasm module on it a second time
  (`web/engine-worklet.js`: `initSync({ module, memory })`; wasm-bindgen gives that instance
  its own stack and thread-local storage and runs the start function on the first thread
  only). Nothing in the engine changed for it:
  - Until the page's audio runs, the core follows the UI clock as before. Then the page asks
    for it (`audio_engine_request`), the next poll takes it out of `Driver::Offline` for good
    (`Driver::AudioThread`, `web_audio::audio_thread::Engine::adopt`) and the page builds the
    `mdaw-engine` worklet node.
  - Each render quantum the worklet copies the input into the wasm memory, calls
    `audio_engine_process` (the core's own `process`, 128 frames) and copies the output out.
    No queue on either side. There is no wall clock in a worklet, so the core runs untimed,
    as it did offline: a pad or a key is applied at the next quantum (at most 2.9 ms later).
  - The audio thread allocates nothing, takes no lock and calls no JavaScript. An input feed
    it replaces goes back to the main thread to be freed.
  - What the build needs: the `atomics` target feature and a standard library built with it
    (`-Z build-std`; `RUSTC_BOOTSTRAP=1` lets the pinned stable toolchain do that); the
    linker's shared-memory options spelled out (with the feature alone rustc 1.99.1 linked a
    private memory); Rune with three small changes (`crates/mdaw-web/rune-atomics.patch`,
    applied by `build.sh` to a copy of the pinned checkout and used through `cargo --config`
    with its own lockfile, so no workspace file changes); and a cross-origin isolated page.
    The Rune changes: its promise-blocking task wait is off (js-sys has no JSPI with
    `atomics`), one static of wgpu instances is marked `Sync` (wgpu's web types are not
    `Send` with `atomics`), and `Live` no longer demands lock-free 128-bit atomics on wasm.
  - The worklet's global scope has no `TextDecoder` / `TextEncoder`, which the wasm-bindgen
    glue makes when it loads: `web/worklet-env.js` defines them first.
- **Sample rate and buffer size.** The engine is built at the rate of the page's default
  output device (the page reads it from a throwaway `AudioContext` before the app starts) and
  the real context is made at that rate, so Chrome resamples neither direction: on the 44.1 kHz
  MiniFuse a 48 kHz context cost 11 ms from input to output. With `--threads`, Settings →
  Buffer size is the context's own buffer (`latencyHint`); changing it closes the context and
  makes a new one (a new audio thread, which instantiates the wasm again).
- **MIDI.** midir's Web MIDI backend (patched, `vendor/midir`). The browser build enables MIDI at
  session start; with no hot-plug thread, `MidiHost::poll` re-reads Web MIDI's port list every
  500 ms. midir asks for sysex access, so Chrome shows a permission prompt.
- **Devices.** The page enumerates `navigator.mediaDevices` (asking for the microphone once when
  the names are hidden: browsers show device names only after it) and reports the lists to
  `web_audio`, which the Settings page and the track input menus read like cpal's lists.
  Choosing an output calls `AudioContext.setSinkId`; the output worklet is rebuilt with the
  device's `destination.maxChannelCount` channels (discrete) and writes the mix to the chosen
  pair. Safari 27.2 has no `AudioContext.setSinkId` (checked): there the page plays on the system's
  default output only.
- **Input.** While an audio track is armed, `web_audio::pump_input` asks the page to open the
  chosen input (`getUserMedia`, echo cancellation / noise suppression / AGC off). Main-thread
  build: an input
  worklet interleaves it in 128-frame blocks, `audio_input_push` feeds them into the engine's
  `input_pair` queue, exactly where the cpal input callback pushes natively; monitoring and
  recording then work unchanged. The engine reads that queue in bursts (one per poll), so its
  cushion is told to cover a burst (`InputFeed::hint_block`, one and a half buffers: 384
  frames). With `--threads` the input is connected to the engine's own worklet node, which
  pushes each quantum into the queue right before the core reads it
  (`InputFeed::set_synchronous`: no cushion, nothing delayed by the queue). Chrome gives a page at most 2 input channels: for the 6-input MiniFuse 4,
  `channelCount: {exact: 6}` or `{min: 3}` fails with `OverconstrainedError` and the track's
  capability is `max: 2`, so only inputs 1/2 exist in the browser (the track's input menu says
  so).
- **Measured latency** (MiniFuse 4 at 44.1 kHz, Chrome 156; input 2's noise → armed track →
  Outputs 5/6 → the device's loopback, cross-correlated):

  | Build | Buffer size | Input → output | Page blocked for 1 s |
  | --- | --- | --- | --- |
  | main thread | 256 | 48–60 ms (ten runs) | 15 of 63 50 ms windows silent |
  | `--threads` | 256 | 17 ms (five runs, 17.0–17.2) | nothing lost |
  | `--threads` | 128 | 14 ms (two runs, 14.1 and 14.2) | not run |
  | `--threads` | 512 | 28.5 ms (one run) | not run |

  `--threads`: no input underrun and no gap in any run, including 20 s in a visible window
  with the transport playing at 128 and at 256. What is left is the device and Chrome: the
  context reports 15 ms of output latency at 256 and 9 ms at 128. The record compensation is
  that figure plus one quantum (17.7 ms at 256): within 2.5 ms of the measured round trip at
  the three buffer sizes.
  Main thread: no underrun in 6 s headless, an occasional input underrun in a visible window
  (0–2 per run of 6–20 s); `?cushion=512` had none in 20 s, for ~75 ms; `?target=N` sets the
  output queue; the record compensation estimates 54 ms.
- **Checks on the hardware**: `rune/crates/mdaw-web/hwtest/` (real Chrome + ffmpeg recording
  the MiniFuse's inputs; `mdawAudio.debug()` in the console says which thread the engine is
  on and gives the counters and the input levels).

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
  `task::detach`; `preload_kit_buffers` is sequential on wasm32; `InputFeed::hint_block` and
  `InputFeed::set_synchronous` (new, unused natively; the second has a native test). The piano sample loader's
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
  For `--threads` (`cfg(target_feature = "atomics")` inside the wasm32 code):
  `web_audio::audio_thread` (the core's hand-over, the render call, the input feed's
  hand-off), `Driver::AudioThread`, and the engine's rate comes from the page
  (`web_audio::engine_rate`, both web builds).
- **mdaw-web** (new): entry point, `set_audio_sink`, `audio_output_report`, `set_audio_hooks`,
  `audio_devices`, `audio_output_info`, `audio_input_opened` / `_failed` / `_push`,
  `audio_input_latency`, `audio_buffer_frames`, `audio_debug`, `audio_tune`; with `atomics`
  also `audio_engine_handles` / `_request` / `_attach` / `_input` / `_output` / `_process`;
  `web/index.html`, `web/worklet.js` (`mdaw-out`, `mdaw-in`), `web/engine-worklet.js`
  (`mdaw-engine`), `web/worklet-env.js`, `build.sh`, `serve.py`, `rune-atomics.patch`,
  `hwtest/`.

## Where it stops, and why

1. **The audio thread build is a build recipe, not a product.** It works and measures well
   (above), and what it rests on is fragile:
   - It compiles Rune from a patched copy. A Rune update can break the patch, and with
     `atomics` Rune's task work cannot wait on a promise at all (the first change): nothing in
     this spike uses that, but it was not tested beyond the checks listed here.
   - `RUSTC_BOOTSTRAP=1` unlocks `-Z build-std` on a stable compiler. It is the same compiler
     as the native build, but an unsupported way to use it.
   - The page must be cross-origin isolated (COOP `same-origin`, COEP `require-corp`), which
     also blocks cross-origin resources that do not opt in. The memory is capped at 2 GiB.
   - If the audio context stops (the device disappears, the browser suspends it), the engine's
     clock stops with it; the main-thread build has the same hole. A buffer size change makes
     a new audio thread and leaves the old one's stack allocated.
   - A lazily built table (`LazyLock`) first used by both threads at the same instant would
     make one of them wait, which neither thread may do in a browser. No such trap was seen
     in the runs here.
   - 14–17 ms is still more than the desktop app's round trip, and it is the browser's and the
     device's own.
2. **No file system.** `std::fs` returns errors on wasm32: the sample browser ("Choose
   folder…"), project open/save, export, recovery and user kits do nothing. Needs the File System
   Access API / IndexedDB (OPFS) behind the existing `fsio` / `FsReader` seams.
3. **Nothing persists.** Settings are `SettingsStore::in_memory()`; a reload resets the app.
   localStorage/IndexedDB backing for `SettingsStore` is the smallest next step.
4. **Packs.** The HTTP client is blocking sockets + rustls on threads; the web needs `fetch`
   (async) and an async rework of `PackStore` / `PackInstaller` (threads, condvars, file locks).
5. **AU plugins**: AU hosting is macOS-only (Web Audio Modules would be the web equivalent).
   **Inputs beyond the first 2**: Chrome's `getUserMedia` stops at 2 channels per device
   (verified on the MiniFuse 4), so inputs 3–6 cannot be reached from a page; no input was
   opened in another browser.
6. **UI copy** still describes the desktop app ("Audio is off in this run", "saved on this
   computer", update checks).
7. **Browsers.** Everything above was measured in Google Chrome 156 on macOS (headless and a
   visible window, fresh profiles; the hardware checks tell the page to use the MiniFuse,
   whatever the system default is). The other browsers got one pass with a page that reports
   what it finds (`hwtest/browser-probe/`), on macOS 27.2:
   - **Safari 27.2** (the installed one, in a hidden tab because the screen was locked): the
     page is cross-origin isolated behind `serve.py`, WebGPU is there, the app starts, and
     Safari's AudioWorklet instantiates the module on the shared memory. The core, handed to
     the audio thread, rendered one second in an offline context there (345 quanta, finite
     output; 0.29 s of wall time, cold and in a hidden tab, against 0.03 s in Chrome). The live
     context never ran: no click was possible, and Safari reported it `interrupted`.
   - **WebKit 27.2** (Playwright's headless build, with a real click): the UI draws, the live
     context runs with the core on the audio thread at exactly the device's pace (689 quanta
     in 2.00 s at 44.1 kHz; `baseLatency` 2.9 ms, `outputLatency` 13 ms on the built-in
     speakers); the main-thread build runs too (no underruns in the 7 s it played).
   - Missing in both: `AudioContext.setSinkId` (no choice of output device: the system
     default only) and Web MIDI (`navigator.requestMIDIAccess`), so no MIDI keyboard or pads.
   - Not checked in Safari: sound on a real device, the input (`getUserMedia`, its channel
     count), latency, the output pairs beyond 1/2, a page that Safari interrupts and resumes.
   - **Firefox**: not run. It is not installed here, and Playwright's Firefox 159 build exits
     with "Could not find profile folder" on macOS 27.2, however it is given a profile.
   On the real MiniFuse 4 everything was measured through the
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
| Rune that compiles with `atomics` upstream (the three changes), so the build needs no patched copy | 0.5–1 day plus review |
| Packs over `fetch` (async rework of store / installer, OPFS storage) | 3–5 days |
| Audio thread build: resume after a lost device or a suspended context; hosting with COOP/COEP | 1–2 days |
| Inputs 3+ of an interface: not possible in Chrome; a native helper streaming them to the page, or Firefox / Safari if they pass more channels | unknown (try the other browsers first: 0.5 day) |
| Safari on the real interface (input, latency, resume after an interruption); Firefox at all; real-hardware MIDI pass (Chrome; Safari has no Web MIDI) | 1–2 days |
