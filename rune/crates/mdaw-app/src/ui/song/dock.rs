//! Compact on-screen Play panel body (Bank A/B 8 pads + C2–C6 piano keyboard), hosted inside
//! the unified bottom drawer (`crate::ui::dock::drawer`) when `DrawerTab::Play` is active.

use mdaw_model::settings::{PadBank, write_dock_pad_bank};
use rune::{Color, Cx, El, col, el, row, text};

use crate::app::App;
use crate::theme::{R_MD, mono, t};
use crate::ui::beat::pads::{GridOpts, grid};

/// The Play drawer's body: compact Bank A/B 8 pads + C2–C6 playable keyboard.
pub fn play_body(s: &App, cx: Option<&mut Cx<App>>) -> El {
    let th = t();
    let touch = crate::ui::is_touch();
    let win_w = crate::ui::win_size()[0];
    let d = &s.song.dock;
    let mut body = row()
        .key("play-dock-body")
        .h(if touch { 164.0 } else { 156.0 })
        .w_full()
        .items_stretch()
        .gap(12.0)
        .px(12.0)
        .py(10.0)
        .border_sides([1.0, 0.0, 0.0, 0.0], th.hairline);
    if d.show_pads {
        body = body.child(dock_pads(s, cx, win_w));
    }
    if d.show_keys {
        body = body.child(
            row()
                .grow(1.0)
                .min_w(0.0)
                .items_end()
                .scroll_x()
                .child(crate::ui::dock::keyboard(s)),
        );
    }
    body
}

/// `DockPads`: the bank switch (B over A) and one bank of 8 compact pads.
fn dock_pads(s: &App, cx: Option<&mut Cx<App>>, win_w: f32) -> El {
    let th = t();
    let bank = if s.song.dock.bank_b { 'B' } else { 'A' };
    let mut sw = col()
        .key("dock-bank")
        .role("radiogroup")
        .label("Pad bank")
        .w(28.0)
        .gap(2.0)
        .padding(2.0)
        .radius(R_MD)
        .border(1.0, th.border)
        .fill(th.surface0);
    for b in ['B', 'A'] {
        let on = bank == b;
        sw = sw.child(
            row()
                .key(format!("dock-bank-{b}"))
                .role("radio")
                .label(format!("Bank {b} (pads {b}1–{b}8)"))
                .help(format!("Bank {b}: pads {b}1–{b}8"))
                .checked(on)
                .grow(1.0)
                .center()
                .radius(4.0)
                .fill(if on { th.surface3 } else { Color::TRANSPARENT })
                .child(text(b.to_string()).font(mono(11.0, 600.0)).color(if on {
                    th.fg
                } else {
                    th.muted_fg
                }))
                .on_press(move |s: &mut App| {
                    s.song.dock.bank_b = b == 'B';
                    let pb = if b == 'B' { PadBank::B } else { PadBank::A };
                    s.with_settings_mut(|st| {
                        let _ = write_dock_pad_bank(st, pb);
                    });
                }),
        );
    }
    let pads = s.kit().pads;
    let missing = crate::ui::beat::packs::missing_packs(s, &pads);
    let titles = crate::ui::beat::packs::missing_pack_titles(&missing, pads.len());
    let opts = GridOpts {
        layout: mdaw_model::beat_helpers::PadLayout::FourByFour,
        bank: Some(bank),
        compact: true,
        key_hints: false,
        full: false,
        prefix: "dock-pad-",
    };
    let g = match cx {
        Some(cx) => grid(s, cx, opts, &titles),
        None => el(),
    };
    row()
        .key("dock-pads")
        .w(if win_w < 820.0 { 260.0 } else { 340.0 })
        .items_stretch()
        .gap(6.0)
        .child(sw)
        .child(g.grow(1.0).min_w(0.0))
}
