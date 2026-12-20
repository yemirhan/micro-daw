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

use mdaw_model::beat_helpers::PadLayout;
use rune::{Cx, El, Shadow, col, el, row, spacer, text};

use crate::app::App;
use crate::icons;
use crate::theme::{t, ui};
use crate::ui::widgets::{Button, Segmented, Size, Variant};

/// Threshold below which the Drum Rack uses compact split-drawer padding and proportions.
const COMPACT_H: f32 = 540.0;
/// Minimum `pads_row` height at which `PadEditor` (header + 96px waveform + knobs + shaping row)
/// fits without vertical scrolling.
const EDITOR_FIT_H: f32 = 316.0;

/// The pads header (`group/padhead`).
fn pads_header(s: &App, chip: Option<El>, compact: bool) -> El {
    let th = t();
    let layout = s.beat.layout;
    let pending = chip.is_some();
    let mut h = row()
        .key("pads-header")
        .h(24.0)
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
            .height(24.0)
            .key("pad-layout")
            .build(|s: &mut App, l| s.set_layout(l)),
        );
    }
    let mut right = row().items_center().gap(2.0);
    if !hide {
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
    h.child(spacer()).child(right)
}

/// Top pads + editor row height for a given available Drum Rack height.
/// At standard split-drawer height (`avail_h >= 460`, e.g. ~480px), keeps `EDITOR_FIT_H` so
/// `PadEditor`'s waveform (≥96px) + shaping row fit cleanly without clipping while leaving
/// ~120px+ for the Step Sequencer below. Below 460px, shrinks further and enables scroll on
/// the editor so pads, editor, and steps never overlap.
pub fn pads_row_height(avail_h: f32) -> f32 {
    if avail_h < 420.0 {
        (avail_h * 0.56).clamp(220.0, 268.0)
    } else if avail_h < COMPACT_H {
        EDITOR_FIT_H
    } else {
        (avail_h * 0.46).clamp(EDITOR_FIT_H, 372.0)
    }
}

pub fn view(s: &App, cx: &mut Cx<App>, avail_h: f32) -> El {
    let th = t();
    let compact = avail_h < COMPACT_H;
    let pad_inset = if compact { 8.0 } else { 12.0 };
    let top_h = pads_row_height(avail_h);

    let kit = s.kit();
    let missing = packs::missing_packs(s, &kit.pads);
    let titles = packs::missing_pack_titles(&missing, kit.pads.len());
    let selected = s.selected_pad();
    let selected_missing = missing.iter().find(|m| m.pads.contains(&selected)).cloned();
    let layout = s.beat.layout;
    let chip_w = cx.layout_size("pending-load").map_or(200.0, |w| w[0]);
    let chip = packs::pending_chip(s, chip_w);

    let transport = row()
        .w_full()
        .px(12.0)
        .py(if compact { 6.0 } else { 8.0 })
        .fill(th.surface1)
        .border_sides([0.0, 0.0, 1.0, 0.0], th.border)
        .child(transport::view(s, cx));

    let grid_opts = pads::GridOpts {
        layout,
        bank: None,
        compact: false,
        key_hints: s.beat.show_keys,
        full: true,
        prefix: "pad-",
    };
    let mut grid = pads::grid(s, cx, grid_opts, &titles).min_h(0.0);
    grid = if layout == PadLayout::TwoByEight {
        let two_by_eight_h = if compact {
            (top_h - 52.0).clamp(112.0, 220.0)
        } else {
            220.0
        };
        grid.h(two_by_eight_h)
    } else {
        grid.grow(1.0)
    };
    let mut pads_sec = col()
        .key("pads")
        .role("region")
        .label("Pads")
        .w(if layout == PadLayout::FourByFour {
            392.0
        } else {
            600.0
        })
        .h_full()
        .min_h(0.0)
        .padding(pad_inset)
        .clip_rounded(0.0)
        .border_sides([0.0, 1.0, 0.0, 0.0], th.border)
        .child(pads_header(s, chip, compact));
    if let Some(strip) = packs::strip(s, &missing, s.active_track().is_some()) {
        pads_sec = pads_sec.child(strip);
    }
    if layout == PadLayout::TwoByEight {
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
    let scroll_editor = top_h < EDITOR_FIT_H;
    let editor = if scroll_editor {
        let editor_inner =
            col()
                .w_full()
                .padding(pad_inset)
                .child(editor::view(s, cx, selected_missing.as_ref()));
        col()
            .grow(1.0)
            .min_w(0.0)
            .h_full()
            .min_h(0.0)
            .child(editor_inner)
            .scroll(rune::ScrollSpec {
                stick_bottom: false,
            })
    } else {
        col()
            .grow(1.0)
            .min_w(0.0)
            .h_full()
            .min_h(0.0)
            .padding(pad_inset)
            .child(editor::view(s, cx, selected_missing.as_ref()))
    };
    let pads_row = row()
        .key("pads-row")
        .w_full()
        .h(top_h)
        .clip_rounded(0.0)
        .border_sides([0.0, 0.0, 1.0, 0.0], th.border)
        .child(pads_sec)
        .child(editor);
    let main = col()
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .child(pads_row)
        .child(steps::view(s, cx));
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
    fn pads_row_scales_for_split_drawer_and_full_height() {
        let split_sm = pads_row_height(360.0);
        assert!((220.0..=290.0).contains(&split_sm), "{split_sm}");
        let split_std = pads_row_height(480.0);
        assert_eq!(split_std, EDITOR_FIT_H);
        assert!(480.0 - 44.0 - split_std >= 116.0, "leaves room for steps");
        let full = pads_row_height(820.0);
        assert_eq!(full, 372.0);
    }

    #[test]
    fn split_drawer_480_fits_pad_editor_shaping_and_steps() {
        // Window height 524 = ~44px topbar + 480px beat view (matches split drawer body_h).
        let rt = beat_rt((1440.0, 524.0));
        let ed = rt.presented("pad-editor").expect("pad-editor").0;
        let shape = rt.presented("shape-row").expect("shape-row").0;
        let trim = rt.presented("trim").expect("trim").0;
        let pads_rect = rt.presented("pads-row").expect("pads-row").0;
        let steps_rect = rt.presented("step-sequencer").expect("step-sequencer").0;
        assert!(
            shape[1] + shape[3] <= ed[1] + ed[3] + 0.5
                && shape[1] + shape[3] <= pads_rect[1] + pads_rect[3] + 0.5,
            "shape-row {shape:?} should fit inside pad-editor {ed:?} and pads-row {pads_rect:?} without clipping"
        );
        assert!(trim[3] >= 96.0 - 0.5, "trim height {trim:?} >= 96");
        assert!(
            steps_rect[1] >= pads_rect[1] + pads_rect[3] - 0.5,
            "steps ({steps_rect:?}) must not overlap pads ({pads_rect:?})"
        );
        assert!(
            steps_rect[3] >= 80.0,
            "steps must show multiple rows: {steps_rect:?}"
        );
    }

    #[test]
    fn compact_beat_layout_has_no_duplicate_controller_and_no_overlap() {
        let rt = beat_rt((1440.0, 440.0));
        let keys: Vec<_> = rt.elements().into_iter().filter_map(|e| e.key).collect();
        assert!(keys.iter().any(|k| k == "key-hints"));
        assert!(!keys.iter().any(|k| k == "pads-controller"));
        let pads_rect = rt.presented("pads-row").expect("pads-row").0;
        let steps_rect = rt.presented("step-sequencer").expect("step-sequencer").0;
        assert!(
            pads_rect[3] >= 220.0 && pads_rect[3] <= EDITOR_FIT_H,
            "{pads_rect:?}"
        );
        assert!(
            steps_rect[1] >= pads_rect[1] + pads_rect[3] - 0.5,
            "steps ({steps_rect:?}) must not overlap pads ({pads_rect:?})"
        );
        assert!(
            steps_rect[3] >= 60.0,
            "steps must stay visible: {steps_rect:?}"
        );
    }
}
