use wasm_bindgen::JsCast;
use wasm_bindgen::prelude::*;

/// The page's entry point: the app as a headless run would build it (offline engine on the UI
/// clock, in-memory settings, no network), drawn in a full-viewport canvas.
#[wasm_bindgen(start)]
pub fn start() {
    // The engine is built at the rate the page found for its output device
    // (`globalThis.mdawEngineRate`, set by index.html before this module starts).
    if let Some(rate) =
        js_sys::Reflect::get(&js_sys::global(), &JsValue::from_str("mdawEngineRate"))
            .ok()
            .and_then(|v| v.as_f64())
    {
        mdaw_app::web_audio::set_engine_rate(rate as u32);
    }
    let spec = rune::AppSpec {
        min_size: None,
        ..mdaw_app::spec(true)
    };
    mdaw_app::app_with_hooks(spec, false).run();
}

/// `sink(left, right)`: receives each poll's rendered audio (two `Float32Array`s at the engine's rate). The
/// page posts them to a new, empty output worklet (`index.html`, `worklet.js`).
#[wasm_bindgen]
pub fn set_audio_sink(sink: js_sys::Function) {
    mdaw_app::web_audio::set_sink(Box::new(move |l: &[f32], r: &[f32]| {
        let (l, r) = (js_sys::Float32Array::from(l), js_sys::Float32Array::from(r));
        let _ = sink.call2(&JsValue::NULL, &l, &r);
    }));
}

/// The output worklet's report: frames queued and frames received so far. The app's next poll
/// renders what brings the queue back to its target.
#[wasm_bindgen]
pub fn audio_output_report(queued: u32, received: f64) {
    mdaw_app::web_audio::output_report(queued, received as u64);
}

/// The page's device hooks (an object with `refreshDevices()`, `setOutput(name | null,
/// channelOffset)`, `setInput(open, name | null)`, `setBuffer(frames)` and, for the shared-memory build,
/// `startEngine()`); see `web/index.html`.
#[wasm_bindgen]
pub fn set_audio_hooks(page: JsValue) {
    let call = move |name: &'static str| {
        let page = page.clone();
        move |args: &[JsValue]| {
            let f = js_sys::Reflect::get(&page, &JsValue::from_str(name))
                .ok()
                .and_then(|f| f.dyn_into::<js_sys::Function>().ok());
            if let Some(f) = f {
                let args: js_sys::Array = args.iter().collect();
                if let Err(e) = f.apply(&page, &args) {
                    console_error(&e);
                }
            }
        }
    };
    let (refresh, output, input) = (call("refreshDevices"), call("setOutput"), call("setInput"));
    let buffer = call("setBuffer");
    #[cfg(target_feature = "atomics")]
    let engine = call("startEngine");
    let opt = |s: Option<&str>| s.map_or(JsValue::NULL, JsValue::from_str);
    mdaw_app::web_audio::set_hooks(mdaw_app::web_audio::PageHooks {
        refresh_devices: Box::new(move || refresh(&[])),
        set_output: Box::new(move |name, offset| output(&[opt(name), JsValue::from(offset)])),
        set_input: Box::new(move |open| {
            let (is_open, name) = match open {
                Some(name) => (true, opt(name)),
                None => (false, JsValue::NULL),
            };
            input(&[JsValue::from(is_open), name])
        }),
        set_buffer: Box::new(move |frames| buffer(&[JsValue::from(frames)])),
        #[cfg(target_feature = "atomics")]
        start_engine: Box::new(move || engine(&[])),
    });
}

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(js_namespace = console, js_name = error)]
    fn console_error(e: &JsValue);
}

/// `{"outputs": [{"name", "isDefault", "channels"}], "inputs": [...]}`.
#[wasm_bindgen]
pub fn audio_devices(json: &str) {
    mdaw_app::web_audio::set_devices_json(json);
}

/// The output the page now plays on.
#[wasm_bindgen]
pub fn audio_output_info(device: String, rate: u32, channels: u16) {
    mdaw_app::web_audio::set_output_info(device, rate, channels);
}

/// The input is open: its name, channel count, the devices' round-trip latency (seconds) and
/// the frames per [`audio_input_push`] block.
#[wasm_bindgen]
pub fn audio_input_opened(device: String, channels: u16, latency: f64, block: u32) {
    mdaw_app::web_audio::input_opened(device, channels, latency, block);
}

/// The open input's round-trip device latency changed (seconds).
#[wasm_bindgen]
pub fn audio_input_latency(latency: f64) {
    mdaw_app::web_audio::input_latency(latency);
}

/// The input could not be opened.
#[wasm_bindgen]
pub fn audio_input_failed(error: String) {
    mdaw_app::web_audio::input_failed(error);
}

/// Interleaved input frames at the engine's rate.
#[wasm_bindgen]
pub fn audio_input_push(frames: &[f32]) {
    mdaw_app::web_audio::input_push(frames);
}

/// Settings → Audio → Buffer size in frames.
#[wasm_bindgen]
pub fn audio_buffer_frames() -> u32 {
    mdaw_app::web_audio::buffer_frames()
}

/// Counters and input levels of the audio paths as JSON (`mdawAudio.debug()` in the console).
#[wasm_bindgen]
pub fn audio_debug() -> String {
    mdaw_app::web_audio::debug_json()
}

/// Tuning: the output queue's target and the input queue's cushion in frames (0: the
/// defaults). The page reads them from `?target=N&cushion=N`.
#[wasm_bindgen]
pub fn audio_tune(target: u32, cushion: u32) {
    mdaw_app::web_audio::set_output_target(target);
    mdaw_app::web_audio::set_input_cushion(cushion);
}

/// The shared-memory build (`build.sh --threads`): the engine core on the audio thread. The
/// page's AudioWorklet (`web/engine-worklet.js`) instantiates this module again on the same
/// memory and renders the core there (`mdaw_app::web_audio::audio_thread`).
#[cfg(target_feature = "atomics")]
mod engine {
    use mdaw_app::web_audio::{self, audio_thread::Engine};
    use wasm_bindgen::prelude::*;

    /// `[module, memory]`: what the worklet needs to instantiate this module on this memory.
    #[wasm_bindgen]
    pub fn audio_engine_handles() -> js_sys::Array {
        js_sys::Array::of2(&wasm_bindgen::module(), &wasm_bindgen::memory())
    }

    /// The page's audio runs: the app gives the core to the audio thread at its next poll,
    /// then calls the hooks' `startEngine()`.
    #[wasm_bindgen]
    pub fn audio_engine_request() {
        web_audio::request_engine();
    }

    /// A new worklet processor takes over the core: its id (0: the core is not there yet).
    #[wasm_bindgen]
    pub fn audio_engine_attach() -> u32 {
        Engine::get().map_or(0, Engine::attach)
    }

    /// Address of the input buffers in the shared memory (32 channels × 128 `f32`, planar).
    #[wasm_bindgen]
    pub fn audio_engine_input() -> u32 {
        Engine::get().map_or(0, Engine::input_addr)
    }

    /// Address of the output buffers (left, right: 2 × 128 `f32`).
    #[wasm_bindgen]
    pub fn audio_engine_output() -> u32 {
        Engine::get().map_or(0, Engine::output_addr)
    }

    /// One render quantum, called by the worklet processor `id` on the audio thread: reads
    /// `frames` frames of `in_channels` input channels from the input buffers, renders the core
    /// into the output buffers. False: the processor was replaced and must stop.
    #[wasm_bindgen]
    pub fn audio_engine_process(id: u32, in_channels: u32, frames: u32) -> bool {
        // SAFETY: the page calls this from its one AudioWorklet processor only.
        Engine::get()
            .is_some_and(|e| unsafe { e.process(id, in_channels as usize, frames as usize) })
    }
}
