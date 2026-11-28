use wasm_bindgen::JsCast;
use wasm_bindgen::prelude::*;

/// The page's entry point: the app as a headless run would build it (offline engine on the UI
/// clock, in-memory settings, no network), drawn in a full-viewport canvas.
#[wasm_bindgen(start)]
pub fn start() {
    let spec = rune::AppSpec {
        min_size: None,
        ..mdaw_app::spec(true)
    };
    mdaw_app::app_with_hooks(spec, false).run();
}

/// `sink(left, right)`: receives each poll's rendered audio (two `Float32Array`s, 48 kHz). The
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
/// channelOffset)`, `setInput(open, name | null)`); see `web/index.html`.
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

/// The input could not be opened.
#[wasm_bindgen]
pub fn audio_input_failed(error: String) {
    mdaw_app::web_audio::input_failed(error);
}

/// Interleaved input frames at 48 kHz.
#[wasm_bindgen]
pub fn audio_input_push(frames: &[f32]) {
    mdaw_app::web_audio::input_push(frames);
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
