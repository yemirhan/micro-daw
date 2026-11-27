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
/// page posts them to its AudioWorklet (`index.html`, `worklet.js`).
#[wasm_bindgen]
pub fn set_audio_sink(sink: js_sys::Function) {
    mdaw_app::web_audio::set_sink(Box::new(move |l: &[f32], r: &[f32]| {
        let (l, r) = (js_sys::Float32Array::from(l), js_sys::Float32Array::from(r));
        let _ = sink.call2(&JsValue::NULL, &l, &r);
    }));
}

/// The AudioWorklet wants more audio: wake the app so its next poll renders up to now.
#[wasm_bindgen]
pub fn audio_wake() {
    mdaw_app::web_audio::wake();
}
