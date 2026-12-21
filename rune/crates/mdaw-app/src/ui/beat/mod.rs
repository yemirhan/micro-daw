//! Drum Rack (`BeatView`): compact pattern/loop strip; pads (header: drum track / kit /
//! pending chip / layout / key hints) with the missing-packs strip and the count-in overlay;
//! the pad editor; the step sequencer. Scales cleanly for both the split bottom drawer and
//! full-height maximized editing.

pub mod editor;
pub mod menus;
pub mod packs;
pub mod pads;
pub mod shaping;
pub mod steps;
pub mod transport;

use mdaw_model::beat_helpers::{PadLayout, pad_color, pad_label, pad_name};
use rune::{Cx, El, Shadow, col, el, icon, row, spacer, text};

use crate::app::{App, DrumPane, Menu};
use crate::icons;
use crate::icons_song;
use crate::theme::{R_MD, R_SM, css_color, t, ui};
use crate::ui::widgets::{Button, Segmented, Size, Variant};

/// Below this height (the normal split bottom drawer right under the Timeline), `Pads` and the
/// right-hand pane (`Steps` by default, or `Pad Sound`) sit side by side at full drawer height
/// so all 16 step rows are immediately usable. At or above this height (maximized Drum Rack),
/// `Pads` + `Pad Editor` stack over full-width `Steps`.
const SPLIT_MAX_H: f32 = 540.0;
/// Minimum `pads_row` height when maximized so `PadEditor` fits cleanly with zero clipping.
const EDITOR_FIT_H: f32 = 340.0;

/// The pads header (`group/padhead`).
fn pads_header(s: &App, chip: Option<El>, compact: bool) -> El {
    let th = t();
    let touch = crate::ui::is_touch();
    let layout = s.beat.layout;
    let pending = chip.is_some();
    let mut h = row()
        .key("pads-header")
        .h(if touch { 32.0 } else { 24.0 })
        .mb(if compact { 6.0 } else { 8.0 })
        .w_full()
        .min_w(0.0)
        .items_center()
        .gap(4.0)
        .child(menus::drum_track_trigger(s))
        .child(text("/").font(ui(13.0, 400.0)).color(th.muted_fg))
        .child(menus::kit_trigger(s, pending));
    if let Some(c) = chip {
        h = h.child(c);
    }
    // 4×4 is too narrow for both: the layout toggle and key hints step aside for the chip.
    let hide = layout == PadLayout::FourByFour && pending;
    if !hide {
        h = h.child(
            Segmented::new(
                "Pad layout",
                layout,
                vec![
                    (PadLayout::FourByFour, "4×4".into()),
                    (PadLayout::TwoByEight, "2×8".into()),
                ],
            )
            .height(if touch { 28.0 } else { 24.0 })
            .key("pad-layout")
            .build(|s: &mut App, l| s.set_layout(l)),
        );
    }
    let mut right = row().items_center().gap(2.0);
    if !hide && !touch {
        right = right.child(
            Button::new(Variant::Ghost, Size::IconXs)
                .icon(&icons::KEYCAP_HINT)
                .a11y("Computer-key hints")
                .tip(
                    if s.beat.show_keys {
                        "Hide computer-key hints"
                    } else {
                        "Show computer-key hints"
                    },
                    None,
                )
                .pressed(s.beat.show_keys)
                .key("key-hints")
                .build(|s: &mut App, _| s.toggle_key_hints()),
        );
    }
    right = right.child(
        Button::new(Variant::Ghost, Size::Xs)
            .label("⋯")
            .px(6.0)
            .a11y("Pad options")
            .tip(
                "Selected pad options (rename, color, load sample, clear)",
                None,
            )
            .key("pad-options-btn")
            .build(|s: &mut App, _| {
                let pad = s.selected_pad();
                s.beat.rename = rune::TextEdit::new("");
                let [_, _, _, sa_l] = crate::ui::safe_area();
                s.menu = Some(Menu::Pad {
                    pad,
                    x: sa_l + 180.0,
                    y: 160.0,
                    renaming: false,
                });
            }),
    );
    h.child(spacer()).child(right)
}

/// Top pads + editor row height in the stacked (maximized) Drum Rack layout.
pub fn pads_row_height(avail_h: f32) -> f32 {
    if avail_h < 420.0 {
        (avail_h * 0.56).clamp(220.0, 268.0)
    } else if avail_h < SPLIT_MAX_H {
        EDITOR_FIT_H
    } else {
        (avail_h * 0.46).clamp(EDITOR_FIT_H, 372.0)
    }
}

/// Segmented `Steps | Pad Sound` switch for the split bottom drawer's right pane.
fn pane_switch(
    s: &App,
    selected: usize,
    selected_settings: Option<&mdaw_model::types::PadSettings>,
) -> El {
    let th = t();
    let pane = s.beat.pane;
    let shaped = selected_settings.is_some_and(shaping::pad_has_shaping);
    let pad_accent = css_color(&pad_color(selected_settings, selected), th.primary);
    let pad_short = {
        let n = pad_name(selected_settings);
        if n.is_empty() { pad_label(selected) } else { n }
    };
    let steps_sel = pane == DrumPane::Steps;
    let sound_sel = pane == DrumPane::Sound;

    let mut steps_btn = row()
        .key("drum-pane-steps")
        .role("radio")
        .label("Steps")
        .checked(steps_sel)
        .h_full()
        .px(10.0)
        .gap(5.0)
        .items_center()
        .radius(R_SM)
        .help("Show the step sequencer beside the pads")
        .child(icon(&icons_song::GRID_3X3, 12.0).color(if steps_sel {
            th.primary
        } else {
            th.muted_fg
        }))
        .child(
            text("Steps")
                .font(ui(11.5, if steps_sel { 600.0 } else { 500.0 }))
                .color(if steps_sel { th.fg } else { th.muted_fg }),
        )
        .on_press(|s: &mut App| s.beat.pane = DrumPane::Steps);
    steps_btn = if steps_sel {
        steps_btn.fill(th.surface3)
    } else {
        steps_btn.hover(th.surface2)
    };

    let mut sound_btn = row()
        .key("drum-pane-sound")
        .role("radio")
        .label(format!("Pad Sound ({pad_short})"))
        .checked(sound_sel)
        .h_full()
        .px(10.0)
        .gap(5.0)
        .items_center()
        .radius(R_SM)
        .help(format!(
            "Edit sample trim, pitch, and sound shaping for {pad_short}"
        ))
        .child(icon(&icons::SLIDERS_HORIZONTAL, 12.0).color(if sound_sel {
            th.primary
        } else {
            th.muted_fg
        }))
        .child(
            text(format!("Pad Sound · {pad_short}"))
                .font(ui(11.5, if sound_sel { 600.0 } else { 500.0 }))
                .color(if sound_sel { th.fg } else { th.muted_fg })
                .truncate()
                .max_w(150.0),
        );
    if shaped {
        sound_btn = sound_btn.child(
            el().key("drum-pane-shaped-dot")
                .size(5.0, 5.0)
                .radius(2.5)
                .fill(pad_accent),
        );
    }
    sound_btn = sound_btn.on_press(|s: &mut App| s.beat.pane = DrumPane::Sound);
    sound_btn = if sound_sel {
        sound_btn.fill(th.surface3)
    } else {
        sound_btn.hover(th.surface2)
    };

    row()
        .key("drum-pane")
        .role("radiogroup")
        .label("Drum rack view")
        .h(28.0)
        .items_center()
        .gap(2.0)
        .padding(2.0)
        .radius(R_MD)
        .border(1.0, th.border)
        .fill(th.surface0)
        .child(steps_btn)
        .child(sound_btn)
}

pub fn view(s: &App, cx: &mut Cx<App>, avail_h: f32) -> El {
    let th = t();
    let win_w = crate::ui::win_size()[0];
    let touch = crate::ui::is_touch();
    let split_mode = avail_h < SPLIT_MAX_H;
    let stack_narrow = win_w < 820.0;
    let stack_2x8 = layout_stacks(s.beat.layout, split_mode, win_w);
    let stacked_pads = stack_narrow || stack_2x8;
    let pad_inset = if split_mode { 10.0 } else { 12.0 };

    let kit = s.kit();
    let missing = packs::missing_packs(s, &kit.pads);
    let titles = packs::missing_pack_titles(&missing, kit.pads.len());
    let selected = s.selected_pad();
    let selected_settings = kit.pads.get(selected);
    let selected_missing = missing.iter().find(|m| m.pads.contains(&selected)).cloned();
    let layout = s.beat.layout;
    let chip_w = cx.layout_size("pending-load").map_or(200.0, |w| w[0]);
    let chip = packs::pending_chip(s, chip_w);

    let mut transport = row()
        .w_full()
        .px(12.0)
        .py(if split_mode { 6.0 } else { 8.0 })
        .items_center()
        .gap(10.0)
        .fill(th.surface1)
        .border_sides([0.0, 0.0, 1.0, 0.0], th.border)
        .child(transport::view(s, cx).grow(1.0).min_w(0.0));
    if split_mode {
        transport = transport.child(pane_switch(s, selected, selected_settings));
    }

    let grid_opts = pads::GridOpts {
        layout,
        bank: None,
        compact: false,
        key_hints: s.beat.show_keys && !touch,
        full: true,
        prefix: "pad-",
    };
    let mut grid = pads::grid(s, cx, grid_opts, &titles).min_h(0.0);
    grid = if layout == PadLayout::TwoByEight {
        grid.h(if split_mode || win_w < 1200.0 {
            118.0
        } else {
            220.0
        })
    } else if stacked_pads {
        grid.h(if split_mode { 184.0 } else { 220.0 })
    } else {
        grid.grow(1.0)
    };
    let mut pads_sec = col()
        .key("pads")
        .role("region")
        .label("Pads")
        .min_h(0.0)
        .padding(pad_inset)
        .clip_rounded(0.0)
        .child(pads_header(s, chip, split_mode));
    if stacked_pads {
        pads_sec = pads_sec
            .w_full()
            .border_sides([0.0, 0.0, 1.0, 0.0], th.border);
    } else {
        pads_sec = pads_sec
            .w(if layout == PadLayout::FourByFour {
                376.0
            } else {
                600.0
            })
            .h_full()
            .border_sides([0.0, 1.0, 0.0, 0.0], th.border);
    }
    if let Some(strip) = packs::strip(s, &missing, s.active_track().is_some()) {
        pads_sec = pads_sec.child(strip);
    }
    if layout == PadLayout::TwoByEight && !stacked_pads {
        pads_sec = pads_sec.child(spacer()).child(grid).child(spacer());
    } else {
        pads_sec = pads_sec.child(grid);
    }
    let count = s.count_in();
    if count > 0 {
        pads_sec = pads_sec.child(
            row()
                .key("count-in-overlay")
                .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                .center()
                .fill(th.surface0.alpha(0.45))
                .inert()
                .child(
                    text(count.to_string())
                        .font(ui(132.0, 700.0).lh(132.0))
                        .color(th.rec)
                        .box_shadow(Shadow {
                            x: 0.0,
                            y: 4.0,
                            blur: 24.0,
                            spread: 0.0,
                            color: th.black.alpha(0.6),
                            inset: false,
                        }),
                ),
        );
    }

    let compact_editor = avail_h < 680.0;
    let main: El = if split_mode {
        let right_pane: El = match s.beat.pane {
            DrumPane::Steps => steps::view(s, cx),
            DrumPane::Sound => col()
                .grow(1.0)
                .min_w(0.0)
                .h_full()
                .min_h(0.0)
                .padding(12.0)
                .child(editor::view(
                    s,
                    cx,
                    selected_missing.as_ref(),
                    compact_editor,
                )),
        };
        if stacked_pads {
            col()
                .grow(1.0)
                .min_w(0.0)
                .min_h(0.0)
                .child(pads_sec)
                .child(right_pane)
        } else {
            row()
                .key("pads-row")
                .grow(1.0)
                .w_full()
                .min_w(0.0)
                .min_h(0.0)
                .clip_rounded(0.0)
                .child(pads_sec)
                .child(right_pane)
        }
    } else {
        let top_h = pads_row_height(avail_h);
        let editor = col()
            .grow(1.0)
            .min_w(0.0)
            .h_full()
            .min_h(0.0)
            .padding(pad_inset)
            .child(editor::view(
                s,
                cx,
                selected_missing.as_ref(),
                compact_editor,
            ));
        let pads_row = if stacked_pads {
            col()
                .key("pads-row")
                .w_full()
                .clip_rounded(0.0)
                .border_sides([0.0, 0.0, 1.0, 0.0], th.border)
                .child(pads_sec)
                .child(col().w_full().h(260.0).min_h(0.0).child(editor))
        } else {
            row()
                .key("pads-row")
                .w_full()
                .h(top_h)
                .clip_rounded(0.0)
                .border_sides([0.0, 0.0, 1.0, 0.0], th.border)
                .child(pads_sec)
                .child(editor)
        };
        col()
            .grow(1.0)
            .min_w(0.0)
            .min_h(0.0)
            .child(pads_row)
            .child(steps::view(s, cx))
    };

    col()
        .key("beat-view")
        .grow(1.0)
        .min_h(0.0)
        .w_full()
        .fill(th.surface0)
        .child(transport)
        .child(row().grow(1.0).min_h(0.0).child(main))
        .child(el().h(0.0))
}

fn layout_stacks(layout: PadLayout, split_mode: bool, win_w: f32) -> bool {
    layout == PadLayout::TwoByEight && (split_mode || win_w < 1200.0)
}

#[cfg(test)]
mod tests {
    use rune::{Env, Runtime};

    use super::*;

    fn beat_rt(size: (f32, f32)) -> Runtime<App> {
        let mut app = App::headless();
        crate::scenes::started(&mut app);
        let mut rt = Runtime::with_text(
            app,
            crate::ui::view,
            size,
            Env::new(true, 1.0),
            rune::text::TextSystem::new(crate::theme::FONTS, crate::theme::FAMILIES),
        );
        rt.frame(0.0);
        for _ in 0..3 {
            rt.frame(1.0 / 60.0);
        }
        rt
    }

    #[test]
    fn pads_row_scales_for_maximized_drum_rack() {
        let split_sm = pads_row_height(360.0);
        assert!((220.0..=290.0).contains(&split_sm), "{split_sm}");
        let full = pads_row_height(820.0);
        assert_eq!(full, 372.0);
    }

    #[test]
    fn split_drawer_defaults_to_full_height_steps_beside_pads_and_switches_to_sound() {
        let mut rt = beat_rt((1440.0, 900.0));
        // Default split drawer shows 4×4 Pads on the left and full-height Step Sequencer on the right.
        let pads = rt.presented("pads").expect("pads").0;
        let steps = rt.presented("step-sequencer").expect("step-sequencer").0;
        assert!(
            steps[0] >= pads[0] + pads[2] - 0.5,
            "steps ({steps:?}) should sit right of pads ({pads:?})"
        );
        assert!(
            steps[3] >= 300.0,
            "steps should get full drawer height: {steps:?}"
        );
        assert!(rt.presented("pad-editor").is_none());

        // Switching to Pad Sound shows the full, unclipped Pad Editor beside the pads.
        rt.state.beat.pane = DrumPane::Sound;
        rt.invalidate();
        for _ in 0..3 {
            rt.frame(1.0 / 60.0);
        }
        let ed = rt.presented("pad-editor").expect("pad-editor").0;
        let shape = rt.presented("shape-row").expect("shape-row").0;
        let trim = rt.presented("trim").expect("trim").0;
        let pads_row = rt.presented("pads-row").expect("pads-row").0;
        assert!(
            shape[1] + shape[3] <= ed[1] + ed[3] + 0.5
                && shape[1] + shape[3] <= pads_row[1] + pads_row[3] + 0.5,
            "shape-row {shape:?} should fit inside pad-editor {ed:?} and pads-row {pads_row:?}"
        );
        assert!(trim[3] >= 96.0 - 0.5, "trim height {trim:?} >= 96");
    }

    #[test]
    fn split_drawer_has_no_duplicate_controller_and_no_overlap() {
        let rt = beat_rt((1440.0, 860.0));
        let keys: Vec<_> = rt.elements().into_iter().filter_map(|e| e.key).collect();
        assert!(keys.iter().any(|k| k == "key-hints"));
        assert!(!keys.iter().any(|k| k == "pads-controller"));
        let pads = rt.presented("pads").expect("pads").0;
        let steps = rt.presented("step-sequencer").expect("step-sequencer").0;
        assert!(steps[0] >= pads[0] + pads[2] - 0.5);
        assert!(steps[3] >= 300.0, "steps must be spacious: {steps:?}");
    }
}
