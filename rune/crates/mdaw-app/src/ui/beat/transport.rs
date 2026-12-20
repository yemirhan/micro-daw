//! Pattern & Loop Recording strip for the Drum Rack: Bars, Quantize, Swing, Note Repeat,
//! and a compact Rec options popover (Count-in + Overdub / Replace). Global playback,
//! recording, position, BPM, metronome, and export live in the fixed TopBar transport.

use mdaw_model::beat_helpers::swing_grid_label;
use mdaw_model::doc::LoopSettingsPatch;
use mdaw_model::types::{NoteRepeatRate, QuantizeGrid, SwingGrid};
use rune::{Align, Cx, El, col, el, icon, row, text};

use crate::app::{App, Menu};
use crate::icons;
use crate::theme::{R_MD, R_SM, daw_label, mono, t, ui};
use crate::ui::knob::{KnobId, KnobSpec, knob};
use crate::ui::widgets::{Segmented, popover, popover_frame, select_option, select_popup};

pub const MIN_BPM: f64 = 40.0;
pub const MAX_BPM: f64 = 240.0;

/// `clamp` of the BPM field: rounded into 40..240.
pub fn clamp_bpm(v: f64) -> f64 {
    v.clamp(MIN_BPM, MAX_BPM).round()
}

/// Summary badge for the Rec options trigger pill (e.g. `"Overdub · 1b"` or `"Replace · Off"`).
pub fn rec_summary_label(overdub: bool, count_in_bars: u32) -> String {
    let mode = if overdub { "Overdub" } else { "Replace" };
    if count_in_bars == 0 {
        format!("{mode} · Off")
    } else {
        format!("{mode} · {count_in_bars}b")
    }
}

fn group_label(label: &str) -> El {
    text(label.to_owned())
        .font(ui(11.0, 500.0))
        .color(t().muted_fg)
}

fn section_rule() -> El {
    el().w(1.0).h(20.0).fill(t().fg.alpha(0.15))
}

/// A select trigger (`SelectTrigger size="sm"`) showing `value`.
fn select_trigger(
    key: &str,
    label: &str,
    title: Option<&str>,
    value: &str,
    w: f32,
    bare: bool,
    open: bool,
) -> El {
    let th = t();
    let mut tr = row()
        .key(key.to_owned())
        .role("combobox")
        .label(label.to_owned())
        .a11y_value(value.to_owned())
        .focusable(true)
        .w(w)
        .h(if bare { 24.0 } else { 28.0 })
        .items_center()
        .justify_between()
        .gap(2.0)
        .px(if bare { 4.0 } else { 6.0 })
        .radius(if bare { R_SM } else { R_MD })
        .child(text(value.to_owned()).font(mono(11.0, 400.0)).color(th.fg))
        .child(icon(&icons::CHEVRON_DOWN, 12.0).color(th.muted_fg.alpha(0.6)));
    if !bare {
        tr = tr
            .fill(th.surface0)
            .border(1.0, if open { th.input } else { th.border })
            .hover(th.surface3);
    }
    if let Some(t) = title {
        tr = tr.help(t.to_owned());
    }
    tr
}

/// The open select list (`SelectContent`), checked item in primary with a check mark; a
/// keyboard listbox ([`select_popup`]).
fn select_list<T: Copy + PartialEq + 'static>(
    anchor: &str,
    items: Vec<(T, String)>,
    current: T,
    on: fn(&mut App, T),
) -> El {
    let th = t();
    let mut list = popover_frame(None, 4.0).min_w(128.0);
    for (i, (v, label)) in items.into_iter().enumerate() {
        let sel = v == current;
        list = list.child(
            select_option(
                format!("{anchor}-opt-{i}"),
                row()
                    .label(label.clone())
                    .child(text(label).font(mono(11.0, 400.0)).color(if sel {
                        th.primary
                    } else {
                        th.fg
                    }))
                    .child(rune::spacer())
                    .child(if sel {
                        icon(&icons::CHECK, 14.0).color(th.primary)
                    } else {
                        el().size(14.0, 14.0)
                    }),
                sel,
            )
            .on_press(move |s: &mut App| {
                on(s, v);
                s.menu = None;
            }),
        );
    }
    select_popup(anchor, Align::Center, list)
}

/// The quantize list (open).
pub fn quantize_menu(s: &App) -> El {
    let cur = s.svc.engine.doc().get_loop_settings().quantize;
    select_list(
        "quantize",
        QuantizeGrid::ALL
            .iter()
            .map(|q| {
                (
                    *q,
                    if *q == QuantizeGrid::Off {
                        "Off".to_owned()
                    } else {
                        q.label().to_owned()
                    },
                )
            })
            .collect(),
        cur,
        |s, q| {
            s.set_loop_settings(LoopSettingsPatch {
                quantize: Some(q),
                ..Default::default()
            })
        },
    )
}

/// The note-repeat rate list (open).
pub fn rate_menu(s: &App) -> El {
    select_list(
        "repeat-rate",
        NoteRepeatRate::ALL
            .iter()
            .map(|r| (*r, r.label().to_owned()))
            .collect(),
        s.repeat.rate,
        |s, r| s.set_repeat_rate(r),
    )
}

/// Loop recording options popover: Count-in bars (Off / 1 / 2) and Record mode (Overdub / Replace).
pub fn rec_options_menu(s: &App) -> El {
    let th = t();
    let loop_s = s.svc.engine.doc().get_loop_settings();
    let count_in = Segmented::new(
        "Count-in bars",
        loop_s.count_in_bars,
        vec![(0u32, "Off".into()), (1, "1".into()), (2, "2".into())],
    )
    .weight(400.0, 600.0)
    .min_item_w(26.0)
    .key("count-in-bars")
    .build(|s: &mut App, v| {
        s.set_loop_settings(LoopSettingsPatch {
            count_in_bars: Some(v),
            ..Default::default()
        })
    });
    let mode = Segmented::new(
        "Record mode",
        loop_s.overdub,
        vec![(true, "Overdub".into()), (false, "Replace".into())],
    )
    .sans()
    .weight(400.0, 600.0)
    .item_px(8.0)
    .key("record-mode")
    .build(|s: &mut App, v| {
        s.set_loop_settings(LoopSettingsPatch {
            overdub: Some(v),
            ..Default::default()
        })
    });
    let hint = if loop_s.overdub {
        "Overdub adds new hits onto the existing pattern."
    } else {
        "Replace clears the pattern when recording a new take."
    };
    let panel = popover_frame(Some(252.0), 12.0)
        .key("rec-options-menu")
        .gap(10.0)
        .focus_return("rec-options")
        .child(
            text("Loop recording")
                .font(daw_label(10.5))
                .text_case(rune::TextCase::Uppercase)
                .color(th.muted_fg),
        )
        .child(
            row()
                .w_full()
                .items_center()
                .justify_between()
                .gap(8.0)
                .child(text("Count-in").font(ui(12.0, 500.0)).color(th.fg))
                .child(count_in),
        )
        .child(
            row()
                .w_full()
                .items_center()
                .justify_between()
                .gap(8.0)
                .child(text("Mode").font(ui(12.0, 500.0)).color(th.fg))
                .child(mode),
        )
        .child(
            text(hint)
                .font(ui(11.0, 400.0).lh(15.0))
                .color(th.muted_fg)
                .wrap(),
        );
    popover("rec-options", Align::Start, panel)
}

pub fn view(s: &App, _cx: &mut Cx<App>) -> El {
    let th = t();
    let doc = s.svc.engine.doc();
    let loop_s = doc.get_loop_settings();
    let armed = s.loop_recording() || s.count_in() > 0;

    // Pattern / Loop: Bars, Quantize, Swing (all labels always visible)
    let bars = Segmented::new(
        "Loop length in bars",
        loop_s.bars,
        [1u32, 2, 4, 8]
            .iter()
            .map(|b| (*b, b.to_string()))
            .collect(),
    )
    .weight(400.0, 600.0)
    .min_item_w(22.0)
    .key("bars")
    .build(|s: &mut App, b| {
        s.set_loop_settings(LoopSettingsPatch {
            bars: Some(b),
            ..Default::default()
        })
    })
    .help("Loop length in bars");
    let bars_group = row()
        .items_center()
        .gap(6.0)
        .child(group_label("Bars"))
        .child(bars);

    let q = loop_s.quantize;
    let qlabel = if q == QuantizeGrid::Off {
        "Off".to_owned()
    } else {
        q.label().to_owned()
    };
    let quant = select_trigger(
        "quantize",
        "Quantize",
        Some("Quantize recorded hits"),
        &qlabel,
        64.0,
        false,
        s.menu == Some(Menu::Quantize),
    )
    .on_press(|s: &mut App| s.toggle_menu(Menu::Quantize));
    let quant_group = row()
        .items_center()
        .gap(6.0)
        .child(group_label("Quant"))
        .child(quant);

    let pct = format!("{}%", (50.0 + loop_s.swing * 50.0).round() as i64);
    let swing_knob = knob(
        KnobSpec {
            id: KnobId::Swing,
            label: "Swing",
            min: 0.0,
            max: 0.75,
            step: 0.01,
            default: 0.0,
            small: true,
            hide_text: true,
        },
        loop_s.swing,
        pct.clone(),
        "",
        |s, v| {
            s.set_loop_settings(LoopSettingsPatch {
                swing: Some(v),
                ..Default::default()
            })
        },
        None,
        s,
    );
    let next = if loop_s.swing_grid == SwingGrid::S8 {
        SwingGrid::S16
    } else {
        SwingGrid::S8
    };
    let grid_btn = row()
        .key("swing-grid")
        .role("button")
        .label(format!(
            "Swing grid: {}",
            swing_grid_label(loop_s.swing_grid)
        ))
        .help(format!(
            "Swing grid: {} swing. Click for {}. Independent of quantize.",
            if loop_s.swing_grid == SwingGrid::S8 {
                "off-beat 8th notes"
            } else {
                "every other 16th note"
            },
            swing_grid_label(next)
        ))
        .h(24.0)
        .px(6.0)
        .items_center()
        .radius(R_SM)
        .hover(th.surface3)
        .child(
            text(swing_grid_label(loop_s.swing_grid))
                .font(mono(11.0, 400.0))
                .color(th.fg),
        )
        .on_press(move |s: &mut App| {
            s.set_loop_settings(LoopSettingsPatch {
                swing_grid: Some(next),
                ..Default::default()
            })
        });
    let swing = row()
        .key("swing")
        .role("group")
        .label("Swing")
        .h(32.0)
        .items_center()
        .gap(4.0)
        .pl(6.0)
        .pr(2.0)
        .radius(R_MD)
        .border(1.0, th.border)
        .fill(th.surface0)
        .child(
            row()
                .items_center()
                .gap(4.0)
                .help("Swing: delays every other grid step (50% = straight). Double-click resets.")
                .child(group_label("Swing"))
                .child(swing_knob)
                .child(
                    text(pct)
                        .key("swing-pct")
                        .font(mono(11.0, 400.0))
                        .color(th.fg)
                        .w(28.0),
                ),
        )
        .child(grid_btn);

    let lp = row()
        .key("section-loop")
        .role("group")
        .label("Pattern loop")
        .items_center()
        .gap(10.0)
        .child(bars_group)
        .child(quant_group)
        .child(swing);

    // Note repeat
    let rp = s.repeat;
    let repeat_btn = row()
        .key("note-repeat")
        .role("button")
        .label("Note repeat")
        .checked(rp.enabled)
        .help(if rp.enabled {
            format!(
                "Note repeat on: held pads retrigger every {} while playing",
                rp.rate.label()
            )
        } else {
            "Note repeat: hold a pad to retrigger it on the grid while playing".into()
        })
        .help_keys(["N"])
        .h_full()
        .px(6.0)
        .items_center()
        .radius(R_SM)
        .child(text("Repeat").font(ui(11.0, 600.0)).color(if rp.enabled {
            th.primary
        } else {
            th.muted_fg
        }))
        .on_press(|s: &mut App| s.toggle_note_repeat());
    let repeat_btn = if rp.enabled {
        repeat_btn.fill(th.primary.alpha(0.2))
    } else {
        repeat_btn
    };
    let rate = select_trigger(
        "repeat-rate",
        "Note repeat rate",
        None,
        rp.rate.label(),
        54.0,
        true,
        s.menu == Some(Menu::RepeatRate),
    )
    .on_press(|s: &mut App| s.toggle_menu(Menu::RepeatRate));
    let repeat = row()
        .key("section-repeat")
        .role("group")
        .label("Note repeat")
        .h(28.0)
        .items_stretch()
        .padding(2.0)
        .radius(R_MD)
        .border(
            1.0,
            if rp.enabled {
                th.primary.alpha(0.5)
            } else {
                th.border
            },
        )
        .fill(th.surface0)
        .child(repeat_btn)
        .child(rate);

    // Rec options pill (opens Menu::RecOptions popover for Count-in & Overdub/Replace)
    let rec_open = s.menu == Some(Menu::RecOptions);
    let rec_summary = rec_summary_label(loop_s.overdub, loop_s.count_in_bars);
    let rec_pill = row()
        .key("rec-options")
        .role("button")
        .label(format!("Rec options: {rec_summary}"))
        .help("Loop recording options: count-in bars and overdub / replace")
        .expanded(rec_open)
        .focusable(true)
        .h(28.0)
        .items_center()
        .gap(6.0)
        .px(8.0)
        .radius(R_MD)
        .fill(if rec_open { th.surface3 } else { th.surface0 })
        .border(
            1.0,
            if armed {
                th.rec.alpha(0.6)
            } else if rec_open {
                th.input
            } else {
                th.border
            },
        )
        .hover(th.surface3)
        .child(
            el().size(6.0, 6.0)
                .radius(3.0)
                .fill(th.rec.alpha(if armed { 1.0 } else { 0.85 })),
        )
        .child(
            text(format!("Rec · {rec_summary}"))
                .font(mono(11.0, 500.0))
                .color(th.fg),
        )
        .child(icon(&icons::CHEVRON_DOWN, 12.0).color(th.muted_fg.alpha(0.7)))
        .on_press(|s: &mut App| s.toggle_menu(Menu::RecOptions));

    row()
        .key("beat-transport")
        .w_full()
        .min_w(0.0)
        .items_center()
        .flex_wrap()
        .gaps(8.0, 10.0)
        .child(lp)
        .child(section_rule())
        .child(repeat)
        .child(section_rule())
        .child(rec_pill)
        .child(col().w(0.0))
}

#[cfg(test)]
mod tests {
    use rune::{Env, Runtime};

    use super::*;

    fn beat_rt() -> Runtime<App> {
        let mut app = App::headless();
        crate::scenes::started(&mut app);
        let mut rt = Runtime::with_text(
            app,
            crate::ui::view,
            (1440.0, 900.0),
            Env::new(true, 1.0),
            rune::text::TextSystem::new(crate::theme::FONTS, crate::theme::FAMILIES),
        );
        rt.frame(0.0);
        for _ in 0..3 {
            rt.frame(1.0 / 60.0);
        }
        rt
    }

    fn click_key(rt: &mut Runtime<App>, key: &str) {
        let (x, y) = rt.find(key).unwrap_or_else(|| panic!("no element {key}"));
        rt.pointer_move(x, y);
        rt.pointer_down(x, y);
        rt.frame(1.0 / 60.0);
        rt.pointer_up(x, y);
        for _ in 0..2 {
            rt.frame(1.0 / 60.0);
        }
    }

    #[test]
    fn rec_summary_formats_mode_and_count_in() {
        assert_eq!(rec_summary_label(true, 1), "Overdub · 1b");
        assert_eq!(rec_summary_label(true, 0), "Overdub · Off");
        assert_eq!(rec_summary_label(false, 2), "Replace · 2b");
    }

    #[test]
    fn strip_keeps_labels_with_browser_and_sidebar_open_and_opens_rec_popover() {
        let mut rt = beat_rt();
        rt.state.browser_open = true;
        rt.state.sidebar_open = true;
        rt.invalidate();
        for _ in 0..3 {
            rt.frame(1.0 / 60.0);
        }
        let all_texts: Vec<String> = rt.elements().into_iter().filter_map(|e| e.text).collect();
        for expected in ["Bars", "Quant", "Swing", "Repeat", "Rec · Overdub · 1b"] {
            assert!(
                all_texts.iter().any(|t| t == expected),
                "missing label {expected} in {all_texts:?}"
            );
        }

        click_key(&mut rt, "rec-options");
        assert_eq!(rt.state.menu, Some(Menu::RecOptions));
        click_key(&mut rt, "count-in-bars-0");
        click_key(&mut rt, "record-mode-1");
        let ls = rt.state.svc.engine.doc().get_loop_settings();
        assert_eq!(ls.count_in_bars, 0);
        assert!(!ls.overdub);
        let updated_texts: Vec<String> = rt.elements().into_iter().filter_map(|e| e.text).collect();
        assert!(updated_texts.iter().any(|t| t == "Rec · Replace · Off"));
    }
}
