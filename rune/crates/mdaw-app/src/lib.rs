//! micro-daw's Rune app (phases 7–9 of the port: UI shell, Beat view, Song view, the remaining
//! views). See `docs/rune-port/phase-7-beat-ui.md` … `phase-9-views.md`.

pub mod actions;
pub mod app;
pub mod audio_io;
pub mod buffers;
pub mod designer;
pub mod electron_import;
pub mod icons;
pub mod icons_io;
pub mod icons_song;
pub mod icons_views;
pub mod instance;
pub mod io;
pub mod keys;
pub mod kit_preview;
pub mod leveldb_check;
pub mod menu;
pub mod piano;
pub mod plugins;
pub mod project;
pub mod recovery;
pub mod samples;
pub mod scenes;
pub mod scenes_shell;
pub mod scenes_song;
pub mod scenes_views;
pub mod services;
pub mod shell;
pub mod smoke;
pub mod song;
pub mod song_keys;
pub mod sound_preview;
pub mod theme;
pub mod track_io;
pub mod ui;
pub mod updater;
pub mod views;
#[cfg(target_arch = "wasm32")]
pub mod web_audio;

#[cfg(test)]
mod tests;

use rune::{AppSpec, Tx};

pub use app::App;

fn poll(s: &mut App, t: f64, tx: &mut Tx) -> bool {
    s.smoke(t, tx);
    menu::sync(s);
    s.poll(t, tx)
}

fn setup(s: &mut App, waker: rune::Waker) {
    // MIDI input (and the outbox thread) wake the UI so `MidiUi::pump` runs at once.
    let w = waker.clone();
    s.svc.midi.host.set_waker(std::sync::Arc::new(move || w()));
    s.browser.waker = Some(waker.clone());
    s.p9.samples.set_waker(waker.clone());
    s.io.set_waker(waker.clone());
    s.svc.audio_io.set_waker(waker.clone());
    #[cfg(target_arch = "wasm32")]
    web_audio::set_waker(waker.clone());
    s.waker = Some(waker);
}

/// The `rune::App` around `spec` with the close / quit hooks (`beforeunload` + `before-quit`,
/// phase 10's close guard: [`App::on_window_close`], [`App::shutdown`]). A window run keeps
/// running when its window closes (Rune cannot veto a close: the guard shows the window again),
/// and its state holds the app's handle to do so.
pub fn app_with_hooks(spec: AppSpec<App>, window: bool) -> rune::App<App> {
    let app = rune::App::new(spec)
        .on_close(|s: &mut App, tx: &mut Tx| s.on_window_close(tx))
        .on_quit(|s: &mut App, _tx: &mut Tx| s.shutdown())
        .on_reopen(|s: &mut App, _visible: bool, _tx: &mut Tx| {
            s.on_reopen();
            false
        });
    if !window {
        return app;
    }
    let handle = app.handle();
    // The menu bar from the first frame (`menu::sync` then keeps its checkmarks).
    let app = menu::items(&menu::Checks::default())
        .into_iter()
        .fold(app, |app, item| app.menu_item(item));
    app.titlebar(titlebar())
        .keep_running()
        .init(move || App::window_with(Some(handle)))
}

/// The window's titlebar: the app draws it (the topbar row, `.window_drag()`), and Rune keeps
/// the macOS traffic lights vertically centred in that row (through resizes, full screen and
/// focus changes: `traffic_lights::Spot` re-places them after AppKit's own layouts) and turns a
/// double click on its bare parts into `AppleActionOnDoubleClick` (zoom / minimise / nothing).
/// Without it the native 28 pt band kept the lights near the top of the 44 pt row.
pub fn titlebar() -> rune::Titlebar {
    rune::Titlebar::new(ui::topbar::HEIGHT)
}

/// The window app's spec. `headless`: offline engine, in-memory settings (`--snap`,
/// `--tree`, `--script`).
pub fn spec(headless: bool) -> AppSpec<App> {
    let init: fn() -> App = if headless {
        scenes::headless_app
    } else {
        App::window
    };
    AppSpec {
        // `minWidth: 1360, minHeight: 768` (Electron's `hiddenInset` window: the content fills
        // the whole frame, as Rune's transparent title bar does).
        min_size: Some((1360.0, 768.0)),
        fonts: theme::FONTS,
        families: theme::FAMILIES,
        setup: Some(setup),
        poll: Some(poll),
        on_key: Some(keys::on_key),
        scenes: scenes::SCENES,
        // `width: 1360, height: 800`, `title: 'Untitled - Micro DAW'`.
        ..AppSpec::new("Untitled - Micro DAW", (1360.0, 800.0), init, ui::view)
    }
}
