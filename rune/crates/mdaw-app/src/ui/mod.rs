//! The root view (`App.tsx`'s layout): start screen until the session starts, then the top
//! bar, sidebar and the DAW (browser + Beat view + instrument dock). Popovers and menus are
//! drawn last at the root, anchored to their triggers.

pub mod beat;
pub mod browser;
pub mod dock;
pub mod knob;
pub mod p9;
pub mod piano;
pub mod shell;
pub mod sidebar;
pub mod song;
pub mod start;
pub mod topbar;
pub mod tuner;
pub mod widgets;

use std::cell::Cell;

use rune::{Color, Cx, El, KeyEvent, Tx, col, el, row, text};

use crate::app::{App, AppMode, Menu, StartPhase};
use crate::theme::{t, ui};

/// Snapshot of view-time environment metrics read from `Cx` at the root of `ui::view`,
/// available to sub-builders without threading `Cx` through every helper.
#[derive(Clone, Copy, Debug)]
pub struct UiEnv {
    pub touch: bool,
    pub hover_none: bool,
    pub safe_area: [f32; 4],
    pub keyboard_inset: f32,
    pub win: [f32; 2],
}

impl Default for UiEnv {
    fn default() -> Self {
        Self {
            touch: false,
            hover_none: false,
            safe_area: [0.0; 4],
            keyboard_inset: 0.0,
            win: [1440.0, 900.0],
        }
    }
}

thread_local! {
    static UI_ENV: Cell<UiEnv> = Cell::new(UiEnv::default());
}

pub fn ui_env() -> UiEnv {
    UI_ENV.get()
}

pub fn is_touch() -> bool {
    UI_ENV.get().touch
}

pub fn is_hover_none() -> bool {
    UI_ENV.get().hover_none
}

pub fn safe_area() -> [f32; 4] {
    UI_ENV.get().safe_area
}

pub fn keyboard_inset() -> f32 {
    UI_ENV.get().keyboard_inset
}

pub fn win_size() -> [f32; 2] {
    UI_ENV.get().win
}

pub fn bottom_inset() -> f32 {
    let e = UI_ENV.get();
    e.safe_area[2].max(e.keyboard_inset)
}

fn daw(s: &App, cx: &mut Cx<App>, win_w: f32, avail_h: f32) -> El {
    let overlay_browser = s.browser_open && win_w < 1200.0;
    let mut r = row().grow(1.0).min_h(0.0).min_w(0.0);
    if s.browser_open && !overlay_browser {
        r = r.child(browser::view(s));
    }
    r = r.child(song::view(s, cx, avail_h));
    if overlay_browser {
        let mut layer = el().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0));
        if s.sample_drag.is_none() {
            layer = layer.child(
                el().key("browser-scrim")
                    .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                    .fill(Color::BLACK.alpha(0.45))
                    .on_press(|s: &mut App| s.toggle_browser()),
            );
        }
        layer = layer.child(
            el().pin(Some(0.0), Some(0.0), None, Some(0.0))
                .child(browser::view(s)),
        );
        r = r.child(layer);
    }
    r
}

fn overlays(s: &App, cx: &mut Cx<App>, win: [f32; 2]) -> Vec<El> {
    let mut out = Vec::new();
    match &s.menu {
        Some(Menu::DrumTrack) => out.push(beat::menus::drum_track_menu(s)),
        Some(Menu::Kit) => out.push(beat::menus::kit_menu(s)),
        Some(Menu::Quantize) => out.push(beat::transport::quantize_menu(s)),
        Some(Menu::RepeatRate) => out.push(beat::transport::rate_menu(s)),
        Some(Menu::RecOptions) => out.push(beat::transport::rec_options_menu(s)),
        Some(Menu::Choke) => out.push(beat::editor::choke_menu(s)),
        Some(Menu::Chop) => out.push(beat::editor::chop_menu(s, cx)),
        Some(Menu::Pad {
            pad,
            x,
            y,
            renaming,
        }) => out.push(beat::menus::pad_menu(s, *pad, *x, *y, *renaming, win)),

        Some(Menu::Song(m)) => out.extend(song::overlay(s, m, win)),
        Some(Menu::P9(m)) => out.push(p9::menu(s, *m)),
        Some(Menu::Routing) => out.push(dock::routing_menu(s)),
        Some(Menu::Project) => out.push(topbar::project_menu(s)),
        None => {}
    }
    if let Some(d) = &s.sample_drag {
        let th = t();
        out.push(
            row()
                .key("sample-drag-ghost")
                .absolute(d.at[0] + 12.0, d.at[1] + 8.0)
                .px(8.0)
                .py(4.0)
                .radius(4.0)
                .fill(th.popover)
                .border(1.0, th.border)
                .inert()
                .child(text(d.name.clone()).font(ui(12.0, 500.0)).color(th.fg)),
        );
    }
    if let Some(d) = p9::dialog(s, win) {
        out.push(d);
    }
    // Phase 10: the notes, the load report and the unsaved prompt (topmost).
    out.extend(shell::layers(s));
    out
}

/// The app's view.
pub fn view(s: &App, cx: &mut Cx<App>) -> El {
    let th = t();
    let (ws_w, ws_h) = cx.window_size();
    let win = if ws_w > 0.0 && ws_h > 0.0 {
        [ws_w, ws_h]
    } else {
        cx.layout_size("root").unwrap_or([1440.0, 900.0])
    };
    let sa = cx.safe_area();
    let [sa_t, sa_r, sa_b, sa_l] = sa;
    let kb = cx.keyboard_inset();
    let bottom_pad = sa_b.max(kb);
    let touch = cx.touch_controls();
    let hover_none = cx.hover_none();
    UI_ENV.set(UiEnv {
        touch,
        hover_none,
        safe_area: sa,
        keyboard_inset: kb,
        win,
    });
    s.song.touch_mode.set(touch);
    let avail_h = (win[1] - sa_t - bottom_pad).max(320.0);

    if let Some(bg) = s.shell.icon_scene {
        return shell::app_icon(win).fill(bg).key("root");
    }
    if matches!(s.start, StartPhase::Idle | StartPhase::Starting) {
        // The shell's dialogs show over the start screen too (a restored unsaved project's
        // close prompt, a load report, the notes: review finding 12).
        let mut root = el()
            .key("root")
            .w_full()
            .h_full()
            .child(start::view(s).w_full().h_full());
        for l in shell::layers(s) {
            root = root.child(l);
        }
        return root;
    }
    let main: El = match s.mode {
        AppMode::Daw => daw(s, cx, win[0], avail_h),
        _ => p9::page(s, cx, avail_h),
    };
    let inset = cx.titlebar_inset();
    let traffic_inset = if !cfg!(target_os = "ios") && inset > 0.0 {
        76.0
    } else {
        0.0
    };
    let overlay_sidebar = s.sidebar_open && win[0] < 1200.0;
    let mut workspace = row()
        .grow(1.0)
        .min_h(0.0)
        .min_w(0.0)
        .pl(sa_l)
        .pr(sa_r)
        .child(if overlay_sidebar {
            sidebar::rail(s)
        } else {
            sidebar::view(s)
        })
        .child(col().grow(1.0).min_w(0.0).min_h(0.0).child(main));
    if overlay_sidebar {
        workspace = workspace
            .child(
                el().key("sidebar-scrim")
                    .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                    .fill(Color::BLACK.alpha(0.45))
                    .on_press(|s: &mut App| s.sidebar_open = false),
            )
            .child(
                el().pin(Some(sa_l), Some(0.0), None, Some(0.0))
                    .child(sidebar::view(s)),
            );
    }
    let mut root = col()
        .key("root")
        .w_full()
        .h_full()
        .fill(th.surface0)
        .child(topbar::view(s, win[0], traffic_inset, [sa_t, sa_r, sa_l]))
        .child(workspace);
    if bottom_pad > 0.0 {
        root = root.child(
            el().key("safe-area-bottom")
                .w_full()
                .h(bottom_pad)
                .fill(th.surface1),
        );
    }
    root = root
        // Phase 10: a `.mdaw` dropped anywhere opens it (behind the unsaved prompt); audio
        // files keep going to the pads (their own targets).
        .on_drop_files(|s: &mut App, files: &[std::path::PathBuf], tx: &mut Tx| {
            if let Some(f) = files.first() {
                let p = f.to_string_lossy().into_owned();
                s.request_project_op(crate::project::ProjectOp::OpenPath(p), tx);
            }
        })
        .accepts_extensions(&["mdaw"])
        .on_key(|s: &mut App, ev: &KeyEvent, tx: &mut Tx| crate::keys::pointer_focus_key(s, ev, tx))
        .on_key_up(|s: &mut App, ev: &KeyEvent, tx: &mut Tx| crate::keys::on_key_up(s, ev, tx))
        .on_window_focus(|s: &mut App, focused: bool, _tx: &mut Tx| {
            if !focused {
                s.release_held_keys();
                s.release_pad_hold();
                s.release_dock_note();
            }
        });
    for o in overlays(s, cx, win) {
        root = root.child(o);
    }
    if let StartPhase::Exiting { .. } = s.start {
        root = root.child(
            el().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                .inert()
                .child(start::view(s)),
        );
    }
    root
}
