//! The unified DAW workspace: Timeline (Arrangement) always on top unless the contextual
//! bottom drawer is maximized, Track FX as a push flex sibling on the right of the timeline,
//! and ONE unified contextual bottom drawer (`Drums`, `Piano Roll`, `Mixer`, `Play`). The
//! global transport sits in the TopBar (`transport.rs`). Menus and popovers are drawn at the
//! root (`overlay`).

pub mod dock;
pub mod fx;
pub mod headers;
pub mod io;
pub mod menus;
pub mod mixer;
pub mod timeline;
pub mod toolbar;
pub mod transport;

pub use fx::knob_value;

use rune::{Color, Cx, El, col, row, text};

use crate::app::App;
use crate::song::{HEADER_W, RULER_H, SongMenu};
use crate::theme::{daw_label, mono, t, ui};

/// CSS `color-mix(in oklab, a p%, b)` (premultiplied alpha, as the spec mixes).
pub fn cmix(a: Color, b: Color, p: f32) -> Color {
    let (la, lb) = (a.to_oklab(), b.to_oklab());
    let (wa, wb) = (p, 1.0 - p);
    let alpha = la[3] * wa + lb[3] * wb;
    if alpha <= 0.0 {
        return Color::TRANSPARENT;
    }
    let ch = |i: usize| (la[i] * la[3] * wa + lb[i] * lb[3] * wb) / alpha;
    Color::from_oklab([ch(0), ch(1), ch(2), alpha])
}

/// A track / region / marker colour string (`oklch(...)` or hex).
pub fn track_color(s: &str) -> Color {
    crate::theme::css_color(s, t().primary)
}

/// The unified DAW main column: Timeline on top (unless bottom drawer is maximized) +
/// the contextual bottom drawer.
pub fn view(s: &App, cx: &mut Cx<App>, win_h: f32) -> El {
    let mut c = col().key("song").grow(1.0).min_w(0.0).min_h(0.0);
    let maximized = s.drawer_maximized && s.drawer.is_some();
    if !maximized {
        c = c.child(arrangement(s, cx));
    }
    c.child(crate::ui::dock::drawer(s, cx, win_h))
}

/// `ArrangementView`: toolbar, then the header column beside the ruler + lanes, and the FX
/// drawer over the right edge.
fn arrangement(s: &App, cx: &mut Cx<App>) -> El {
    let th = t();
    if let Some(size) = cx.layout_size("song-lanes") {
        s.song.viewport.set(size);
    }
    let tracks = s.tracks();
    let header = col()
        .key("song-headers")
        .w(HEADER_W)
        .h_full()
        .fill(th.surface1)
        .border_sides([0.0, 1.0, 0.0, 0.0], th.border)
        .box_shadow(rune::Shadow {
            x: 2.0,
            y: 0.0,
            blur: 8.0,
            spread: -4.0,
            color: Color::BLACK.alpha(0.5),
            inset: false,
        })
        .child(
            row()
                .h(RULER_H)
                .w_full()
                .items_center()
                .justify_between()
                .px(12.0)
                .border_sides([0.0, 0.0, 1.0, 0.0], th.border)
                .child(
                    text("Tracks")
                        .font(daw_label(11.0))
                        .text_case(rune::TextCase::Uppercase)
                        .color(th.muted_fg),
                )
                .child(
                    text(tracks.len().to_string())
                        .key("song-track-count")
                        .font(mono(10.0, 400.0))
                        .color(th.muted_fg),
                ),
        )
        .child(headers::column(s));
    let mut body = row()
        .key("song-body")
        .grow(1.0)
        .min_h(0.0)
        .child(header)
        .child(timeline::view(s));
    if let Some(id) = &s.song.fx_track
        && let Some(track) = s.find_track(id)
    {
        let win_w = crate::ui::win_size()[0];
        if win_w < 1000.0 {
            body = body
                .child(
                    rune::el()
                        .key("track-fx-scrim")
                        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                        .fill(Color::BLACK.alpha(0.45))
                        .on_press(|s: &mut App| s.song.fx_track = None),
                )
                .child(fx::view(s, track, cx).absolute_right());
        } else {
            // Push flex sibling on the right of the timeline so Track FX never covers clips.
            body = body.child(fx::view(s, track, cx));
        }
    }
    col()
        .key("arrangement")
        .grow(1.0)
        .min_h(0.0)
        .min_w(0.0)
        .fill(th.surface0)
        .child(toolbar::view(s))
        .child(body)
}

/// Extension: pin an element to its parent's right edge, full height.
pub trait PinRight {
    fn absolute_right(self) -> El;
}

impl PinRight for El {
    fn absolute_right(self) -> El {
        self.pin(None, Some(0.0), Some(0.0), Some(0.0))
    }
}

/// The Song view's popovers / menus at the root.
pub fn overlay(s: &App, m: &SongMenu, win: [f32; 2]) -> Option<El> {
    match m {
        SongMenu::Region {
            x,
            y,
            track,
            region,
        } => Some(menus::region_menu(s, *x, *y, track, region, win)),
        SongMenu::Marker {
            x,
            y,
            marker,
            renaming,
        } => menus::marker_menu(s, *x, *y, marker, *renaming, win),
        SongMenu::Automation { track } => Some(headers::automation_menu(s, track)),
        SongMenu::Instrument { track } => Some(headers::instrument_menu(s, track)),
        SongMenu::Input { track } => Some(io::input_menu(s, track)),
        SongMenu::AddPlugin { track } => Some(io::add_plugin_menu(s, track)),
        SongMenu::AddTrack => Some(toolbar::add_track_menu()),
        SongMenu::AddEffect => Some(fx::add_effect_menu(s)),
        SongMenu::Snap => Some(toolbar::snap_menu(s)),
        SongMenu::MarkerJump => Some(transport::marker_jump_menu(s)),
        SongMenu::FilterType => Some(fx::filter_type_menu(s)),
        SongMenu::LfoWave => Some(fx::lfo_wave_menu(s)),
        SongMenu::PrGrid => Some(crate::ui::piano::toolbar::grid_menu(s)),
        SongMenu::PrLength => Some(crate::ui::piano::toolbar::length_menu(s)),
        SongMenu::PrShortcuts => Some(crate::ui::piano::toolbar::shortcuts_popover()),
    }
}

/// A small text helper (`text-[size] font-[weight]`).
pub fn label(s: impl rune::IntoTextStr, size: f32, weight: f32, c: Color) -> El {
    text(s).font(ui(size, weight)).color(c)
}
