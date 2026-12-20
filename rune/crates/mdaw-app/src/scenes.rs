//! Headless scenes (`--snap out.png --scene NAME`): the states the phase-7 parity screenshots
//! compare with the Electron app (`scripts/parity-phase-7/`, same steps on both sides).

use mdaw_model::doc::LoopSettingsPatch;
use mdaw_model::types::{KitState, PadSample, PadSampleSource};

use crate::app::{App, Menu, StartPhase};

/// `init` of a headless run: the app at its start screen, offline engine.
pub fn headless_app() -> App {
    App::headless()
}

/// Past the start screen (`handleStart` done, intro gone).
pub fn started(s: &mut App) {
    s.start_session();
    s.start = StartPhase::Done;
    // The browser starts closed in the scenes (its Electron reference has no file system).
    s.browser_open = false;
}

/// The demo pattern of the screenshots: kick on beats, snare on 2 and 4, hats on 8ths
/// (one quiet hat), over the default 2 bars at 1/16.
/// The kick shaped in every section (a punchy, driven, tightened kick), with `tab` open.
pub fn shaped_kick(s: &mut App, tab: crate::ui::beat::shaping::ShapeTab) {
    started(s);
    s.beat.pane = crate::app::DrumPane::Sound;
    s.select_pad(0);
    s.edit_pad(
        0,
        serde_json::json!({
            "decay": 0.12, "filterCutoff": 6000,
            "ampAttack": 0.002, "ampHold": 0.03, "ampDecay": 0.35, "ampSustain": 0.4,
            "filterType": "lp", "filterResonance": 0.35, "filterEnv": 2.5, "filterEnvDecay": 0.15,
            "pitchEnv": 12, "pitchEnvDecay": 0.06, "drive": 0.35
        }),
    );
    s.end_pad_edit();
    s.beat.shape_tab = tab;
}

pub fn demo_pattern(s: &mut App) {
    let sb = 0.25;
    for step in (0..32).step_by(4) {
        s.toggle_step(0, step, sb);
    }
    for step in [4, 12, 20, 28] {
        s.toggle_step(1, step, sb);
    }
    for step in (0..32).step_by(2) {
        s.toggle_step(2, step, sb);
    }
    s.set_step_velocity(2, 6, sb, 0.35);
    s.toggle_step(3, 14, sb);
    s.toggle_step(3, 30, sb);
}

/// A kit whose first four pads play a pack that isn't installed.
pub fn missing_pack_kit(s: &mut App) {
    let mut kit: KitState = s.kit();
    for (i, file) in ["kick.wav", "snare.wav", "hat.wav", "clap.wav"]
        .iter()
        .enumerate()
    {
        kit.pads[i].sample = Some(PadSample {
            name: format!("Uzu {}", ["Kick", "Snare", "Hat", "Clap"][i]),
            source: PadSampleSource::Pack {
                pack_id: "uzu-drumkit".into(),
                file: (*file).into(),
            },
        });
    }
    kit.name = "Uzu Kit".into();
    s.load_kit(&kit);
    s.svc.packs.load_catalog(false);
    let _ = s
        .svc
        .packs
        .settle(&mut s.svc.engine, std::time::Duration::from_secs(5));
}

/// A named headless state.
pub type Scene = (&'static str, fn(&mut App));

pub static SCENES: &[Scene] = &[
    ("start", |_| {}),
    ("beat", started),
    ("browser", |s| {
        started(s);
        s.browser_open = true;
    }),
    ("pad-selected", |s| {
        started(s);
        s.beat.pane = crate::app::DrumPane::Sound;
        // Low Tom (B6): a tonal tail, so both apps show the same length (the factory Snap is
        // noise trimmed at −60 dBFS: its length changes with the noise, 210–216 ms).
        s.select_pad(13);
    }),
    ("pattern", |s| {
        started(s);
        demo_pattern(s);
    }),
    ("playing", |s| {
        started(s);
        demo_pattern(s);
        s.toggle_play();
    }),
    ("pad-menu", |s| {
        started(s);
        s.select_pad(0);
        s.menu = Some(Menu::Pad {
            pad: 0,
            x: 104.0,
            y: 415.0,
            renaming: false,
        });
    }),
    ("kit-menu", |s| {
        started(s);
        s.beat.kit_name = rune::TextEdit::new("");
        s.menu = Some(Menu::Kit);
    }),
    ("drum-track-menu", |s| {
        started(s);
        s.menu = Some(Menu::DrumTrack);
    }),
    ("quantize-menu", |s| {
        started(s);
        s.menu = Some(Menu::Quantize);
    }),
    ("chop", |s| {
        started(s);
        s.beat.pane = crate::app::DrumPane::Sound;
        s.select_pad(0);
        s.menu = Some(Menu::Chop);
        s.recompute_slices();
    }),
    ("missing-packs", |s| {
        started(s);
        missing_pack_kit(s);
    }),
    ("count-in", |s| {
        started(s);
        s.toggle_record();
    }),
    ("recording", |s| {
        started(s);
        s.set_loop_settings(LoopSettingsPatch {
            count_in_bars: Some(0),
            ..Default::default()
        });
        demo_pattern(s);
        s.toggle_record();
    }),
    ("note-repeat", |s| {
        started(s);
        s.toggle_note_repeat();
    }),
    ("key-hints", |s| {
        started(s);
        s.toggle_key_hints();
    }),
    ("layout-2x8", |s| {
        started(s);
        s.set_layout(mdaw_model::beat_helpers::PadLayout::TwoByEight);
    }),
    ("dock-open", |s| {
        started(s);
        s.open_play_drawer();
    }),
    ("edited-pad", |s| {
        started(s);
        s.beat.pane = crate::app::DrumPane::Sound;
        s.select_pad(0);
        s.edit_pad(
            0,
            serde_json::json!({ "gainDb": -6.0, "pitch": 5, "pan": -0.4, "startSec": 0.05 }),
        );
        s.end_pad_edit();
    }),
    // Pad sound shaping (docs/rune-port/pad-sound-shaping.md): one scene per section.
    ("pad-shaping", |s| {
        shaped_kick(s, crate::ui::beat::shaping::ShapeTab::Amp)
    }),
    ("pad-shaping-filter", |s| {
        shaped_kick(s, crate::ui::beat::shaping::ShapeTab::Filter)
    }),
    ("pad-shaping-pitch", |s| {
        shaped_kick(s, crate::ui::beat::shaping::ShapeTab::Pitch)
    }),
    ("pad-shaping-drive", |s| {
        shaped_kick(s, crate::ui::beat::shaping::ShapeTab::Drive)
    }),
    // Phase 8: the Song view (`scenes_song.rs`).
    ("song", crate::scenes_song::song),
    ("song-region-selected", crate::scenes_song::region_selected),
    ("song-regions-edited", crate::scenes_song::regions_edited),
    ("song-automation", crate::scenes_song::automation),
    ("song-markers-loop", crate::scenes_song::markers_loop),
    ("song-track-fx", crate::scenes_song::track_fx),
    ("song-piano-roll", crate::scenes_song::piano_roll),
    ("song-piano-velocity", crate::scenes_song::piano_velocity),
    ("song-piano-drums", crate::scenes_song::piano_drums),
    ("song-dock-keys", crate::scenes_song::dock_keys),
    ("song-mixer", crate::scenes_song::mixer),
    ("song-empty", crate::scenes_song::empty),
    ("song-automation-menu", crate::scenes_song::automation_menu),
    ("song-add-track-menu", crate::scenes_song::add_track_menu),
    ("song-instrument-menu", crate::scenes_song::instrument_menu),
    ("song-region-menu", crate::scenes_song::region_menu),
    ("song-grouped", crate::scenes_song::grouped),
    ("song-playing", crate::scenes_song::playing),
    ("song-track-io", crate::scenes_song::track_io),
    ("song-input-menu", crate::scenes_song::input_menu),
    ("song-plugin-menu", crate::scenes_song::plugin_menu),
    // Phase 9: the remaining views (`scenes_views.rs`).
    ("samples-empty", crate::scenes_views::samples_empty),
    ("designer-library", crate::scenes_views::designer_library),
    ("designer-send", crate::scenes_views::designer_send),
    ("designer-zap", crate::scenes_views::designer_zap),
    ("designer-sample", crate::scenes_views::designer_sample),
    ("packs", crate::scenes_views::packs),
    ("packs-builtin", crate::scenes_views::packs_builtin),
    ("packs-remote", crate::scenes_views::packs_remote),
    ("packs-search", crate::scenes_views::packs_search),
    ("settings", crate::scenes_views::settings),
    ("tuner", crate::scenes_views::tuner),
    ("tuner-note", crate::scenes_views::tuner_note),
    ("tuner-in-tune", crate::scenes_views::tuner_in_tune),
    ("dev", crate::scenes_views::dev),
    ("dev-events", crate::scenes_views::dev_events),
    ("palette", crate::scenes_views::palette),
    ("palette-search", crate::scenes_views::palette_search),
    ("export", crate::scenes_views::export),
    ("templates", crate::scenes_views::templates),
    ("controller", crate::scenes_views::controller),
    ("synth-editor", crate::scenes_views::synth_editor),
    ("instrument-menu", crate::scenes_views::instrument_menu),
    ("live-fx", crate::scenes_views::live_fx),
    ("song-audio", crate::scenes_views::song_audio),
    // Phase 10: the app shell (`scenes_shell.rs`).
    ("unsaved", crate::scenes_shell::unsaved),
    ("unsaved-untitled", crate::scenes_shell::unsaved_untitled),
    ("open-report", crate::scenes_shell::open_report),
    ("open-error", crate::scenes_shell::open_error),
    ("sidebar-recent", crate::scenes_shell::sidebar_recent),
    ("palette-recent", crate::scenes_shell::palette_recent),
    ("settings-update", crate::scenes_shell::settings_update),
    ("import-note", crate::scenes_shell::import_note),
    ("app-icon", crate::scenes_shell::app_icon),
    ("app-icon-white", crate::scenes_shell::app_icon_white),
];
