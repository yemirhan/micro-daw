//! iPad mini (`1133 × 744` landscape & `744 × 1133` portrait) layout, safe area, multi-touch,
//! and touch-ergonomics tests.

use rune::{Env, Runtime, TouchPhase};

use super::harness::*;
use crate::app::{App, AppMode, DrawerTab};
use crate::ui;

const IPAD_LANDSCAPE: (f32, f32) = (1133.0, 744.0);
const IPAD_PORTRAIT: (f32, f32) = (744.0, 1133.0);
const IPAD_SAFE_AREA: [f32; 4] = [24.0, 0.0, 20.0, 0.0];

fn poll(s: &mut App, t: f64, tx: &mut rune::Tx) -> bool {
    s.poll(t, tx)
}

fn ipad_rt(size: (f32, f32), safe_area: [f32; 4], touch: bool) -> Runtime<App> {
    let mut app = App::headless();
    crate::scenes_song::song(&mut app);
    let mut rt = Runtime::with_text(app, ui::view, size, Env::new(true, 1.0), text_system());
    rt.poll = Some(poll);
    rt.on_key = Some(crate::keys::on_key);
    rt.set_safe_area(safe_area);
    rt.frame(0.0);
    frames(&mut rt, 3);
    if touch {
        // Sending a quick touch contact on a neutral corner switches primary pointer to Touch
        // (`cx.touch_controls() == true`, `cx.hover_none() == true`).
        rt.touch(999, TouchPhase::Started, size.0 - 2.0, size.1 - 2.0, 0.0);
        rt.touch(999, TouchPhase::Ended, size.0 - 2.0, size.1 - 2.0, 0.01);
        frames(&mut rt, 3);
    }
    rt
}

fn assert_layout_sane(rt: &Runtime<App>, size: (f32, f32), label: &str) {
    let root = rect(rt, "root");
    assert!(
        root.iter().all(|v| v.is_finite()),
        "{label}: non-finite root rect {root:?}"
    );
    assert!(
        (root[2] - size.0).abs() < 1.0 && (root[3] - size.1).abs() < 1.0,
        "{label}: unexpected root size {root:?} vs {size:?}"
    );
    for e in rt.elements() {
        if e.exiting {
            continue;
        }
        let r = e.rect;
        assert!(
            r.iter().all(|v| v.is_finite()),
            "{label}: non-finite rect {r:?} on {:?}",
            e.key
        );
        assert!(
            r[2] >= -0.01 && r[3] >= -0.01,
            "{label}: negative rect {r:?} on {:?}",
            e.key
        );
    }
}

#[test]
fn ipad_mini_landscape_renders_all_views_cleanly() {
    let mut rt = ipad_rt(IPAD_LANDSCAPE, IPAD_SAFE_AREA, true);
    assert_layout_sane(&rt, IPAD_LANDSCAPE, "song-default");

    // TopBar extends behind the status bar, shows Master Volume at 1133 pt, hides key-piano on touch.
    let tb = rect(&rt, "topbar");
    assert!(
        (tb[3] - (ui::topbar::HEIGHT + IPAD_SAFE_AREA[0])).abs() < 0.5,
        "topbar height {tb:?}"
    );
    assert!(has(&rt, "volume"), "master volume visible at 1133 pt");
    assert!(!has(&rt, "key-piano"), "key-piano hidden on touch");
    assert!(has(&rt, "song-home"), "return-to-start button present");
    let sb = rect(&rt, "safe-area-bottom");
    assert!(
        (sb[3] - IPAD_SAFE_AREA[2]).abs() < 0.5,
        "bottom safe area {sb:?}"
    );

    // Split Beat drawer & Maximized Beat (Drum Rack).
    rt.state.open_drums_drawer();
    rt.invalidate();
    frames(&mut rt, 3);
    assert_layout_sane(&rt, IPAD_LANDSCAPE, "beat-split");
    assert!(has(&rt, "pad-0"));
    assert!(has(&rt, "step-grid"));
    assert!(has(&rt, "pad-options-btn"));
    assert!(!has(&rt, "key-hints"), "key-hints hidden on touch");

    rt.state.toggle_drawer_maximized();
    rt.invalidate();
    frames(&mut rt, 3);
    assert_layout_sane(&rt, IPAD_LANDSCAPE, "beat-maximized");
    assert!(has(&rt, "pad-editor"));
    assert!(has(&rt, "editor-load-sample"));
    assert!(has(&rt, "shape-row"));
    let ed = rect(&rt, "pad-editor");
    let sr = rect(&rt, "shape-row");
    assert!(
        sr[0] + sr[2] <= ed[0] + ed[2] + 1.0,
        "shaping row {sr:?} overflows editor {ed:?} at 1133 pt"
    );

    // Piano Roll drawer: toolbar fits cleanly, zoom slider hidden below 1200 pt.
    rt.state.toggle_drawer_maximized();
    rt.state.open_piano_drawer();
    rt.invalidate();
    frames(&mut rt, 3);
    assert_layout_sane(&rt, IPAD_LANDSCAPE, "piano-roll");
    assert!(has(&rt, "pr-toolbar"));
    assert!(has(&rt, "pr-grid"));
    assert!(!has(&rt, "pr-zoom-slider"));

    // Sound Designer
    rt.state.switch_mode(AppMode::Samples);
    rt.invalidate();
    frames(&mut rt, 3);
    assert_layout_sane(&rt, IPAD_LANDSCAPE, "sound-designer");
    assert!(has(&rt, "samples-view"));

    // Packs
    rt.state.switch_mode(AppMode::Packs);
    rt.invalidate();
    frames(&mut rt, 3);
    assert_layout_sane(&rt, IPAD_LANDSCAPE, "packs");
    assert!(has(&rt, "packs-view"));

    // Tuner
    rt.state.switch_mode(AppMode::Tuner);
    rt.invalidate();
    frames(&mut rt, 3);
    assert_layout_sane(&rt, IPAD_LANDSCAPE, "tuner");
    assert!(has(&rt, "tuner-card"));
}

#[test]
fn ipad_mini_portrait_renders_beat_and_song_without_zero_sized_panes() {
    let mut rt = ipad_rt(IPAD_PORTRAIT, IPAD_SAFE_AREA, true);
    assert_layout_sane(&rt, IPAD_PORTRAIT, "portrait-song");
    let lanes = rect(&rt, "song-lanes");
    assert!(lanes[2] > 200.0 && lanes[3] > 200.0, "song-lanes {lanes:?}");

    // Split Beat drawer stacks pads above step sequencer in portrait so steps aren't crushed.
    rt.state.open_drums_drawer();
    rt.invalidate();
    run(&mut rt, 0.6);
    assert_layout_sane(&rt, IPAD_PORTRAIT, "portrait-beat-split");
    let pads = rect(&rt, "pads");
    let steps = rect(&rt, "step-sequencer");
    assert!(pads[2] > 300.0 && pads[3] > 120.0, "pads {pads:?}");
    assert!(steps[2] > 300.0 && steps[3] > 100.0, "steps {steps:?}");
    assert!(
        steps[1] >= pads[1] + pads[3] - 1.0,
        "portrait should stack steps ({steps:?}) below pads ({pads:?})"
    );

    // Maximized Beat in portrait also stays valid.
    rt.state.toggle_drawer_maximized();
    rt.invalidate();
    run(&mut rt, 0.6);
    assert_layout_sane(&rt, IPAD_PORTRAIT, "portrait-beat-max");
    let ed = rect(&rt, "pad-editor");
    assert!(ed[2] > 300.0 && ed[3] > 150.0, "editor {ed:?}");
}

#[test]
fn polyphonic_multi_touch_on_drum_pads_and_play_keyboard() {
    let mut rt = ipad_rt(IPAD_LANDSCAPE, IPAD_SAFE_AREA, true);
    rt.state.open_drums_drawer();
    rt.invalidate();
    run(&mut rt, 0.6);

    let (x0, y0) = at(&rt, "pad-0");
    let (x1, y1) = at(&rt, "pad-1");

    // Two simultaneous fingers on pad-0 (id=1) and pad-1 (id=2).
    rt.touch(1, TouchPhase::Started, x0, y0, 0.10);
    rt.touch(2, TouchPhase::Started, x1, y1, 0.11);
    frames(&mut rt, 2);
    assert_eq!(rt.state.beat.touch_pads.get(&1), Some(&0));
    assert_eq!(rt.state.beat.touch_pads.get(&2), Some(&1));
    assert_eq!(rt.state.beat.touch_pads.len(), 2);

    // Release finger 1 independently: finger 2 stays held.
    rt.touch(1, TouchPhase::Ended, x0, y0, 0.20);
    frames(&mut rt, 2);
    assert_eq!(rt.state.beat.touch_pads.get(&1), None);
    assert_eq!(rt.state.beat.touch_pads.get(&2), Some(&1));

    // Release finger 2.
    rt.touch(2, TouchPhase::Ended, x1, y1, 0.25);
    frames(&mut rt, 2);
    assert!(rt.state.beat.touch_pads.is_empty());

    // Play drawer polyphonic multi-touch on two piano keys simultaneously.
    rt.state.set_drawer(Some(DrawerTab::Play));
    rt.invalidate();
    run(&mut rt, 0.6);
    let [kx, ky, _, kh] = rect(&rt, "dock-keys");
    let y_mid = ky + kh * 0.75;
    rt.touch(10, TouchPhase::Started, kx + 16.0, y_mid, 0.30);
    rt.touch(11, TouchPhase::Started, kx + 16.0 + 33.0 * 2.0, y_mid, 0.31);
    frames(&mut rt, 2);
    assert_eq!(rt.state.touch_notes.len(), 2);
    assert_ne!(rt.state.touch_notes.get(&10), rt.state.touch_notes.get(&11));

    rt.touch(10, TouchPhase::Ended, kx + 16.0, y_mid, 0.40);
    frames(&mut rt, 2);
    assert_eq!(rt.state.touch_notes.len(), 1);
    assert!(rt.state.touch_notes.contains_key(&11));

    rt.touch(11, TouchPhase::Ended, kx + 16.0 + 33.0 * 2.0, y_mid, 0.45);
    frames(&mut rt, 2);
    assert!(rt.state.touch_notes.is_empty());
}

#[test]
fn step_sequencer_vel_toggle_drags_velocity_without_alt() {
    let mut app = App::headless();
    crate::scenes::started(&mut app);
    let mut rt = Runtime::with_text(
        app,
        ui::view,
        IPAD_LANDSCAPE,
        Env::new(true, 1.0),
        text_system(),
    );
    rt.poll = Some(poll);
    rt.on_key = Some(crate::keys::on_key);
    rt.set_safe_area(IPAD_SAFE_AREA);
    rt.frame(0.0);
    frames(&mut rt, 3);
    rt.state.toggle_drawer_maximized();
    rt.invalidate();
    run(&mut rt, 0.6);

    // Put a step on pad 0, step 0 via grid toggle.
    let sb = mdaw_model::beat_helpers::step_beats_for(rt.state.beat.grid);
    rt.state.toggle_step(0, 0, sb);
    rt.invalidate();
    frames(&mut rt, 2);
    let before = notes(&rt)
        .into_iter()
        .find(|(p, b, _)| *p == 0 && (*b - rt.state.pattern_start()).abs() < 1e-6)
        .expect("step on pad 0, step 0")
        .2;

    // Enable Vel mode without holding Alt.
    assert!(!rt.state.beat.vel_mode);
    click(&mut rt, "steps-vel-mode");
    assert!(rt.state.beat.vel_mode);

    let [gx, gy, _, _] = rect(&rt, "step-grid");
    let (cw, rh) = rt.state.steps_geometry.get();
    let cx = gx + cw * 0.5;
    let cy = gy + rh * 0.5;
    // Drag downwards to lower velocity without Alt modifier.
    drag(&mut rt, cx, cy, 0.0, 60.0);

    let after = notes(&rt)
        .into_iter()
        .find(|(p, b, _)| *p == 0 && (*b - rt.state.pattern_start()).abs() < 1e-6)
        .expect("step still present")
        .2;
    assert!(
        after < before - 0.1,
        "expected Vel mode drag to reduce velocity: before={before}, after={after}"
    );
}
