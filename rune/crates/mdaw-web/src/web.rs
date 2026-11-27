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
