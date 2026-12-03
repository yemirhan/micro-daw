//! `TrackEffectsPanel.tsx`: the 336-point drawer — header (Track FX, track name, close), then
//! one section per effect (switch, expand chevron, knobs; off sections at 45 %).
//!
//! Rust-only: the compressor section has a second line under its knobs, "Sidechain": a select
//! of the track that keys it (None, or any other non-return track by name: a return's signal
//! is its send sum, which the key would not see, so returns are not offered) and the key filter
//! switch (Full / Low: the key low-passed at ~150 Hz so the kick of a drum track drives the
//! ducking).
//!
//! Rust-only: under the chain, a non-return track's **Sends** (`doc/sends.rs`): one row per
//! return track — its colour and name, then either the send's level knob (dB, −40..0, the
//! volume's range; double-click: −12) and a remove button, or "Send" to add one at −12 dB.
//! Without a return the section offers "Add return track". A return track's drawer shows what
//! feeds it at the chain's input instead.

use mdaw_model::doc::{ChainItem, EffectName};
use mdaw_model::{FilterType, LfoWaveform, Track};
use rune::{Align, Color, El, col, el, icon, row, spacer, text};
use serde_json::{Map, Value};

use crate::app::{App, Menu};
use crate::icons;
use crate::song::{FX_PARAMS, FxSection, SongMenu, fx_value};
use crate::theme::{R_LG, R_MD, daw_label, mono, t, ui};
use crate::ui::knob::{KnobId, KnobSpec, knob_keyed};
use crate::ui::song::track_color;
use crate::ui::widgets::{
    Button, Segmented, Size, Variant, popover_frame, select_option, select_popup,
};

pub const FILTER_TYPES: [(FilterType, &str, &str); 5] = [
    (FilterType::Lowpass, "lowpass", "LP"),
    (FilterType::Highpass, "highpass", "HP"),
    (FilterType::Bandpass, "bandpass", "BP"),
    (FilterType::Notch, "notch", "Notch"),
    (FilterType::Allpass, "allpass", "AP"),
];

pub const LFO_WAVES: [(LfoWaveform, &str, &str); 4] = [
    (LfoWaveform::Sine, "sine", "Sin"),
    (LfoWaveform::Triangle, "triangle", "Tri"),
    (LfoWaveform::Square, "square", "Sqr"),
    (LfoWaveform::Sawtooth, "sawtooth", "Saw"),
];

/// The first `KnobId::Song` of the drawer's send knobs (the send to return `n − SEND_KNOBS`).
pub const SEND_KNOBS: u16 = 500;
/// The send level knob's range (dB): the volume fader's.
pub const SEND_MIN_DB: f64 = crate::song::MIN_VOLUME;
pub const SEND_MAX_DB: f64 = crate::song::MAX_VOLUME;

/// The Song knobs' values (`KnobId::Song(n)`): FX parameter `n` of the open drawer, the open
/// drawer's send to return `n − 500`, or the mixer pan of track `n − 1000`.
pub fn knob_value(s: &App, n: u16) -> f64 {
    if n == crate::ui::song::mixer::CEILING_KNOB {
        return s.svc.engine.doc().get_master().ceiling_db;
    }
    if n >= 1000 {
        return s.tracks().get((n - 1000) as usize).map_or(0.0, |t| t.pan);
    }
    let Some(t) = s.song.fx_track.as_ref().and_then(|id| s.find_track(id)) else {
        return 0.0;
    };
    if n >= SEND_KNOBS {
        let doc = s.svc.engine.doc();
        let ret = doc.return_tracks();
        return ret
            .get((n - SEND_KNOBS) as usize)
            .and_then(|r| t.sends.iter().find(|x| x.target == r.id))
            .map_or(mdaw_model::doc::DEFAULT_SEND_DB, |x| x.level);
    }
    FX_PARAMS.get(n as usize).map_or(0.0, |p| fx_value(t, p))
}

fn fx_knob(s: &App, track: &Track, i: usize) -> El {
    let p = FX_PARAMS[i];
    let v = fx_value(track, &p);
    let spec = KnobSpec {
        id: KnobId::Song(i as u16),
        label: p.label,
        min: p.min,
        max: p.max,
        step: p.step,
        default: p.default,
        small: true,
        hide_text: false,
    };
    knob_keyed(
        spec,
        format!("fx-knob-{}-{}", p.section.key(), p.key),
        v,
        (p.fmt)(v),
        &track.color,
        move |s: &mut App, v| s.set_fx_param(&FX_PARAMS[i], v),
        Some(App::end_fx_knob),
        s,
    )
}

fn select_trigger(key: &str, label: &str, value: &str, w: f32, m: SongMenu, open: bool) -> El {
    let th = t();
    row()
        .key(key.to_owned())
        .role("combobox")
        .focusable(true)
        .label(label.to_owned())
        .w(w)
        .h(24.0)
        .items_center()
        .justify_between()
        .gap(8.0)
        .px(6.0)
        .radius(R_MD)
        // `SelectTrigger`: `bg-surface-2 border-border`, `hover:bg-surface-3`, open
        // `border-input`; the chevron `size-3.5 opacity-60`.
        .fill(th.surface2)
        .border(1.0, if open { th.input } else { th.border })
        .hover(th.surface3)
        .child(text(value.to_owned()).font(ui(11.0, 600.0)).color(th.fg))
        .child(icon(&icons::CHEVRON_DOWN, 14.0).color(th.muted_fg.alpha(0.6)))
        .on_press(move |s: &mut App| s.toggle_menu(Menu::Song(m.clone())))
}

fn section(s: &App, track: &Track, sec: FxSection, body: Vec<El>, grip: El, dragged: bool) -> El {
    let th = t();
    let fx = track.effects.clone().unwrap_or_default();
    let enabled = sec.enabled(&fx);
    let expanded = s.song.fx_expanded.contains(&sec);
    // A chain slot's power button: off takes the effect out of the chain (its settings are
    // kept for when it is added again).
    let sw = row()
        .key(format!("fx-switch-{}", sec.key()))
        .role("button")
        .label(format!("Remove {} from the chain", sec.label()))
        .help(format!("Remove {} from the chain", sec.label()))
        .size(22.0, 22.0)
        .center()
        .radius(R_MD)
        .hover(th.surface3)
        .child(icon(&crate::icons_io::POWER, 13.0).color(if enabled {
            th.primary
        } else {
            th.muted_fg
        }))
        .on_press(move |s: &mut App| s.toggle_fx_enabled(sec));
    let header = row()
        .h(32.0)
        .w_full()
        .items_center()
        .gap(8.0)
        .pr(4.0)
        .pl(4.0)
        .child(grip)
        .child(sw)
        .child(
            row()
                .key(format!("fx-expand-{}", sec.key()))
                .role("button")
                .label(sec.label())
                .expanded(expanded)
                .h(28.0)
                .grow(1.0)
                .items_center()
                .justify_between()
                .px(6.0)
                .radius(R_MD)
                .child(
                    text(sec.label())
                        .font(daw_label(11.0))
                        .text_case(rune::TextCase::Uppercase)
                        .color(if enabled { th.fg } else { th.muted_fg }),
                )
                .child(
                    icon(&icons::CHEVRON_DOWN, 14.0)
                        .color(th.muted_fg)
                        .icon_rotation(if expanded {
                            0.0
                        } else {
                            -std::f32::consts::FRAC_PI_2
                        }),
                )
                .on_press(move |s: &mut App| s.toggle_fx_section(sec)),
        );
    let mut box_ = col()
        .key(format!("fx-section-{}", sec.key()))
        .w_full()
        .radius(R_LG)
        .padding(1.0)
        .fill(th.surface2)
        .border(
            1.0,
            if dragged {
                th.primary
            } else if enabled {
                th.input
            } else {
                th.border
            },
        )
        .child(header);
    if expanded {
        let mut content = row()
            .key(format!("fx-body-{}", sec.key()))
            .w_full()
            .flex_wrap()
            .items_center()
            .gaps(12.0, 8.0)
            .px(12.0)
            .py(10.0)
            .border_sides([1.0, 0.0, 0.0, 0.0], th.hairline)
            .opacity(if enabled { 1.0 } else { 0.45 });
        for b in body {
            content = content.child(b);
        }
        box_ = box_.child(content);
    }
    box_
}

/// A slot's handle: drag it to move the slot along the chain (the order shows as it goes, the
/// project takes it on release); focused, the up / down arrows move it one place.
fn grip(item: &ChainItem, name: &str) -> El {
    let th = t();
    let key = match item {
        ChainItem::Effect(e) => e.key().to_owned(),
        ChainItem::Plugin(id) => format!("plugin-{id}"),
    };
    let dot = || el().size(2.5, 2.5).radius(1.25).fill(th.muted_fg);
    let dots = col()
        .gap(2.5)
        .child(row().gap(2.5).child(dot()).child(dot()))
        .child(row().gap(2.5).child(dot()).child(dot()))
        .child(row().gap(2.5).child(dot()).child(dot()));
    let (i1, i2) = (item.clone(), item.clone());
    row()
        .key(format!("fx-grip-{key}"))
        .role("button")
        .label(format!("Reorder {name}"))
        .help("Drag to reorder (or focus it and use the arrow keys)")
        .size(16.0, 24.0)
        .center()
        .radius(4.0)
        .cursor(rune::Cursor::ResizeRow)
        .hover(th.surface3)
        .focusable(true)
        .child(dots)
        .on_drag(
            move |s: &mut App, d: &mut rune::Drag, _tx: &mut rune::Tx| match d.phase {
                rune::Phase::Down => s.fx_drag_start(&i1),
                rune::Phase::Move => s.fx_drag_move(d.dy),
                rune::Phase::Up => s.fx_drag_end(d.cancelled()),
            },
        )
        .on_key(
            move |s: &mut App, ev: &rune::KeyEvent, _tx: &mut rune::Tx| {
                let delta = match ev.key {
                    rune::Key::Up => -1,
                    rune::Key::Down => 1,
                    _ => return false,
                };
                s.move_fx(&i2, delta);
                true
            },
        )
}

/// The connector between two slots of the chain.
fn link() -> El {
    el().w(1.0).h(8.0).fill(t().input)
}

/// The chain's ends: what feeds it and where it goes.
fn endpoint(key: &str, tag: &str, what: &str) -> El {
    let th = t();
    row()
        .key(key.to_owned())
        .h(22.0)
        .items_center()
        .gap(6.0)
        .px(8.0)
        .radius(11.0)
        .fill(th.surface2)
        .child(
            text(tag.to_owned())
                .font(daw_label(10.0))
                .text_case(rune::TextCase::Uppercase)
                .color(th.muted_fg),
        )
        .child(text(what.to_owned()).font(ui(11.0, 400.0)).color(th.fg))
}

/// What feeds the track's chain.
fn chain_source(s: &App, track: &Track) -> String {
    match track.instrument.kind {
        mdaw_model::InstrumentType::Audio => "Audio input and clips".into(),
        mdaw_model::InstrumentType::Drums => "Drum kit".into(),
        mdaw_model::InstrumentType::Return => {
            match s.svc.engine.doc().send_sources(&track.id).len() {
                0 => "Sends (none yet)".into(),
                1 => "Sends from 1 track".into(),
                n => format!("Sends from {n} tracks"),
            }
        }
        mdaw_model::InstrumentType::Synth => "Instrument".into(),
    }
}

/// The "Sends" card of a non-return track (module docs).
fn sends_section(s: &App, track: &Track) -> El {
    let th = t();
    let doc = s.svc.engine.doc();
    let returns = doc.return_tracks();
    let card = col()
        .key("fx-sends")
        .w_full()
        .radius(R_LG)
        .padding(1.0)
        .fill(th.surface2)
        .border(1.0, th.border)
        .child(
            row()
                .h(32.0)
                .w_full()
                .items_center()
                .gap(8.0)
                .px(10.0)
                .child(
                    text("Sends")
                        .font(daw_label(11.0))
                        .text_case(rune::TextCase::Uppercase)
                        .color(th.fg),
                )
                .child(spacer())
                .child(text("post-fader").font(ui(10.5, 400.0)).color(th.muted_fg)),
        );
    let mut body = col()
        .w_full()
        .gap(4.0)
        .px(10.0)
        .py(8.0)
        .border_sides([1.0, 0.0, 0.0, 0.0], th.hairline);
    if returns.is_empty() {
        body = body
            .child(
                text("Add a return track to share one reverb or delay between tracks.")
                    .key("fx-sends-empty")
                    .font(ui(11.0, 400.0).lh(16.0))
                    .color(th.muted_fg)
                    .wrap(),
            )
            .child(
                row().pt(2.0).child(
                    Button::new(Variant::Outline, Size::Sm)
                        .icon(&icons::PLUS)
                        .label("Add return track")
                        .key("fx-sends-add-return")
                        .build(|s: &mut App, _| {
                            s.add_return_track();
                        }),
                ),
            );
        return card.child(body);
    }
    let full = track.sends.len() >= mdaw_model::MAX_SENDS;
    for (i, r) in returns.iter().enumerate() {
        let send = track.sends.iter().find(|x| x.target == r.id);
        let mut line = row()
            .key(format!("fx-send-{}", r.id))
            .w_full()
            .min_h(30.0)
            .items_center()
            .gap(8.0)
            .child(el().size(8.0, 8.0).radius(2.0).fill(track_color(&r.color)))
            .child(
                text(clip(&r.name, 18))
                    .font(ui(12.0, 600.0))
                    .color(if send.is_some() { th.fg } else { th.muted_fg })
                    .grow(1.0)
                    .min_w(0.0)
                    .truncate()
                    .help(r.name.clone()),
            );
        match send {
            Some(x) => {
                let (tid, rid) = (track.id.clone(), r.id.clone());
                let spec = KnobSpec {
                    id: KnobId::Song(SEND_KNOBS + i as u16),
                    label: "Send",
                    min: SEND_MIN_DB,
                    max: SEND_MAX_DB,
                    step: 0.5,
                    default: mdaw_model::doc::DEFAULT_SEND_DB,
                    small: true,
                    hide_text: false,
                };
                let level = x.level.clamp(SEND_MIN_DB, SEND_MAX_DB);
                let knob = knob_keyed(
                    spec,
                    format!("fx-send-level-{}", r.id),
                    level,
                    format!("{} dB", crate::song::js_num(x.level)),
                    &r.color,
                    move |s: &mut App, v| s.set_track_send_level(&tid, &rid, v),
                    None,
                    s,
                );
                let (tid, rid) = (track.id.clone(), r.id.clone());
                line = line.child(knob).child(
                    Button::new(Variant::Ghost, Size::IconXs)
                        .icon(&icons::X)
                        .icon_size(12.0)
                        .a11y(format!("Remove the send to {}", r.name))
                        .tip("Remove send", None)
                        .key(format!("fx-send-remove-{}", r.id))
                        .build(move |s: &mut App, _| s.remove_track_send(&tid, &rid))
                        .size(20.0, 20.0),
                );
            }
            None => {
                let (tid, rid) = (track.id.clone(), r.id.clone());
                let mut b = Button::new(Variant::Outline, Size::Xs)
                    .icon(&icons::PLUS)
                    .icon_size(12.0)
                    .label("Send")
                    .font_size(11.0)
                    .key(format!("fx-send-add-{}", r.id))
                    .tip(
                        if full {
                            "A track has at most 8 sends"
                        } else {
                            "Send this track to the return (post-fader)"
                        },
                        None,
                    );
                if full {
                    b = b.disabled(true);
                }
                line = line.child(b.build(move |s: &mut App, _| s.add_track_send(&tid, &rid)));
            }
        }
        body = body.child(line);
    }
    card.child(body)
}

/// The "Add effect" menu: the built-in effects not in the chain yet. A pick goes to the end of
/// the chain.
pub fn add_effect_menu(s: &App) -> El {
    let th = t();
    let fx = s
        .song
        .fx_track
        .as_ref()
        .and_then(|id| s.find_track(id))
        .and_then(|t| t.effects.clone())
        .unwrap_or_default();
    let mut list = popover_frame(Some(300.0), 4.0).key("fx-add-menu");
    for sec in FxSection::SIGNAL_ORDER {
        if sec.enabled(&fx) {
            continue;
        }
        list = list.child(
            select_option(
                format!("fx-add-{}", sec.key()),
                row()
                    .child(text(sec.label()).font(ui(12.0, 600.0)).color(th.fg).w(88.0))
                    .child(text(sec.about()).font(ui(11.0, 400.0)).color(th.muted_fg)),
                false,
            )
            .on_press(move |s: &mut App| {
                s.menu = None;
                s.add_fx(sec);
            }),
        );
    }
    select_popup("fx-add", Align::Start, list)
}

/// `name`, cut to `max` characters with an ellipsis.
fn clip(name: &str, max: usize) -> String {
    if name.chars().count() <= max {
        return name.to_owned();
    }
    let mut out: String = name.chars().take(max - 1).collect();
    out.push('…');
    out
}

/// The compressor's knobs, then the sidechain line: source select and key filter.
fn compressor_body(s: &App, track: &Track) -> Vec<El> {
    let th = t();
    let comp = track.effects.clone().unwrap_or_default().compressor;
    let source = comp
        .sidechain
        .as_deref()
        .and_then(|id| s.find_track(id))
        .map(|t| clip(&t.name, 13));
    let mut ks = row().items_center().gap(12.0);
    for k in knobs(s, track, FxSection::Compressor) {
        ks = ks.child(k);
    }
    let keyed = source.is_some();
    let filter = Segmented::new(
        "Sidechain key filter",
        comp.sidechain_low_pass,
        vec![(false, "Full".into()), (true, "Low".into())],
    )
    .sans()
    .height(24.0)
    .size(11.0)
    .weight(600.0, 600.0)
    .item_px(8.0)
    .key("fx-sidechain-key")
    .build(|s: &mut App, low: bool| {
        if let Some(tid) = s.song.fx_track.clone() {
            let mut m = Map::new();
            m.insert("sidechainLowPass".into(), Value::Bool(low));
            s.set_track_effect(&tid, EffectName::Compressor, m);
        }
    });
    let line = row()
        .key("fx-sidechain")
        .items_center()
        .gap(8.0)
        .child(
            text("Sidechain")
                .font(daw_label(10.0))
                .text_case(rune::TextCase::Uppercase)
                .color(th.muted_fg),
        )
        .child(select_trigger(
            "fx-sidechain-source",
            "Sidechain source",
            source.as_deref().unwrap_or("None"),
            124.0,
            SongMenu::Sidechain,
            s.menu == Some(Menu::Song(SongMenu::Sidechain)),
        ))
        .child(
            row()
                .help("Key: the full signal, or only its lows (~150 Hz: mostly the kick)")
                .opacity(if keyed { 1.0 } else { 0.45 })
                .child(filter),
        );
    vec![col().gap(12.0).child(ks).child(line)]
}

fn knobs(s: &App, track: &Track, sec: FxSection) -> Vec<El> {
    FX_PARAMS
        .iter()
        .enumerate()
        .filter(|(_, p)| p.section == sec)
        .map(|(i, _)| fx_knob(s, track, i))
        .collect()
}

pub fn view(s: &App, track: &Track, cx: &rune::Cx<App>) -> El {
    let th = t();
    let fx = track.effects.clone().unwrap_or_default();
    let ft = FILTER_TYPES
        .iter()
        .find(|f| f.0 == fx.filter.kind)
        .map_or("LP", |f| f.2);
    let lw = LFO_WAVES
        .iter()
        .find(|w| w.0 == fx.filter.lfo_wave)
        .map_or("Sin", |w| w.2);
    let ks = knobs(s, track, FxSection::Filter);
    // The TS wraps [select, cutoff, reso] / `basis-full` / [rate, depth, wave] in one flex-wrap
    // box; Chromium puts the zero-height break on its own line between two row gaps. Two
    // explicit rows 16 points apart draw the same (a zero-height wrapped item cost Rune one
    // more gap: the second row sat ~8 points low).
    let mut it = ks.into_iter();
    let line = |a: El, b: El, c: El| row().items_center().gap(12.0).child(a).child(b).child(c);
    let first = line(
        select_trigger(
            "fx-filter-type",
            "Filter type",
            ft,
            64.0,
            SongMenu::FilterType,
            s.menu == Some(Menu::Song(SongMenu::FilterType)),
        ),
        it.next().unwrap_or_else(el),
        it.next().unwrap_or_else(el),
    );
    let (rate, depth) = (it.next().unwrap_or_else(el), it.next().unwrap_or_else(el));
    let second = line(
        rate,
        depth,
        select_trigger(
            "fx-lfo-wave",
            "LFO waveform",
            lw,
            60.0,
            SongMenu::LfoWave,
            s.menu == Some(Menu::Song(SongMenu::LfoWave)),
        ),
    );
    let filter_body = vec![col().gap(16.0).child(first).child(second)];
    // The chain, top to bottom in the order the signal runs: what feeds it, then the track's
    // plugins and the built-in effects that are on, in the track's own order (a slot's handle
    // moves it), the two "Add" buttons, and where it goes next.
    let chain = s.shown_chain(track);
    let dragging = s.song.fx_drag.as_ref().map(|d| &d.item);
    let active = chain
        .iter()
        .filter(|c| matches!(c, ChainItem::Effect(_)))
        .count();
    let mut list = col()
        .key("fx-sections")
        .w_full()
        .items_center()
        .gap(2.0)
        .padding(8.0)
        .child(endpoint("fx-chain-in", "In", &chain_source(s, track)));
    let mut filter_body = Some(filter_body);
    let mut heights = Vec::with_capacity(chain.len());
    for item in &chain {
        let dragged = dragging == Some(item);
        let (key, slot) = match item {
            ChainItem::Effect(e) => {
                let sec = FxSection::of(*e);
                let body = if sec == FxSection::Filter {
                    filter_body.take().unwrap_or_default()
                } else if sec == FxSection::Compressor {
                    compressor_body(s, track)
                } else {
                    knobs(s, track, sec)
                };
                (
                    format!("fx-section-{}", sec.key()),
                    section(s, track, sec, body, grip(item, sec.label()), dragged),
                )
            }
            ChainItem::Plugin(id) => match track.plugins.iter().find(|p| &p.id == id) {
                Some(p) => (
                    format!("fx-plugin-{}", p.id),
                    crate::ui::song::io::plugin_slot(s, track, p, grip(item, &p.name), dragged),
                ),
                None => continue,
            },
        };
        // What a drag needs to know: how tall each slot was drawn.
        heights.push(cx.layout_size(&key).map_or(34.0, |s| s[1]));
        list = list.child(link()).child(slot);
    }
    *s.song.fx_slot_h.borrow_mut() = heights;
    let all_on = active == FxSection::SIGNAL_ORDER.len();
    let add_open = s.menu == Some(Menu::Song(SongMenu::AddEffect));
    let mut add = row()
        .key("fx-add")
        .role("button")
        .label("Add effect")
        .help(if all_on {
            "Every built-in effect is in the chain"
        } else {
            "Add a built-in effect to the end of the chain"
        })
        .grow(1.0)
        .h(32.0)
        .center()
        .gap(6.0)
        .radius(R_LG)
        .border(1.0, if add_open { th.input } else { th.border })
        .child(icon(&icons::PLUS, 14.0).color(th.primary))
        .child(text("Add effect").font(ui(12.0, 600.0)).color(th.fg));
    add = if all_on {
        add.opacity(0.45).disabled(true)
    } else {
        add.focusable(true)
            .hover(th.surface3)
            .on_press(|s: &mut App| s.toggle_menu(Menu::Song(SongMenu::AddEffect)))
    };
    list = list.child(link()).child(
        row()
            .w_full()
            .gap(6.0)
            .child(add)
            .child(crate::ui::song::io::add_plugin_button(s, track)),
    );
    if let Some(hint) = crate::ui::song::io::plugins_hint(track) {
        list = list.child(hint);
    }
    list = list
        .child(link())
        .child(endpoint("fx-chain-out", "Out", "Pan, volume, mixer"));
    if !track.is_return() {
        list = list.child(el().h(10.0)).child(sends_section(s, track));
    }
    col()
        .key("track-fx")
        .w(336.0)
        .h_full()
        .fill(th.surface1)
        .border_sides([0.0, 0.0, 0.0, 1.0], th.border)
        .box_shadow(rune::Shadow {
            x: -12.0,
            y: 0.0,
            blur: 32.0,
            spread: -12.0,
            color: Color::BLACK.alpha(0.5),
            inset: false,
        })
        .child(
            row()
                .h(40.0)
                .w_full()
                .items_center()
                .gap(8.0)
                .px(12.0)
                .border_sides([0.0, 0.0, 1.0, 0.0], th.border)
                .child(
                    el().w(4.0)
                        .h(16.0)
                        .radius(2.0)
                        .fill(track_color(&track.color)),
                )
                .child(
                    col()
                        .min_w(0.0)
                        .child(
                            // `daw-label leading-none`, the name `leading-tight`.
                            text("Track FX")
                                .font(daw_label(11.0).lh(11.0))
                                .text_case(rune::TextCase::Uppercase)
                                .color(th.muted_fg),
                        )
                        .child(
                            text(track.name.clone())
                                .key("fx-track-name")
                                .font(ui(13.0, 600.0).lh(16.25))
                                .color(th.fg)
                                .truncate(),
                        ),
                )
                .child(spacer())
                .child(
                    Button::new(Variant::Ghost, Size::IconSm)
                        .icon(&icons::X)
                        .a11y("Close track effects")
                        .key("fx-close")
                        .build(|s: &mut App, _| s.song.fx_track = None),
                ),
        )
        .child(
            col()
                .grow(1.0)
                .min_h(0.0)
                .w_full()
                .child(list)
                .scroll(rune::ScrollSpec {
                    stick_bottom: false,
                }),
        )
}

fn choice_menu<T: Copy + PartialEq + 'static>(
    anchor: &str,
    key: &str,
    items: &[(T, &'static str, &'static str)],
    current: T,
    effect: EffectName,
    field: &'static str,
) -> El {
    let th = t();
    let mut list = popover_frame(None, 4.0).key(key.to_owned()).min_w(96.0);
    for (v, id, label) in items {
        let sel = *v == current;
        let id = *id;
        list = list.child(
            select_option(
                format!("{key}-{id}"),
                row()
                    .child(text(*label).font(ui(12.0, 400.0)).color(if sel {
                        th.primary
                    } else {
                        th.fg
                    }))
                    .child(spacer())
                    .child(if sel {
                        icon(&icons::CHECK, 14.0).color(th.primary)
                    } else {
                        el().size(14.0, 14.0)
                    }),
                sel,
            )
            .on_press(move |s: &mut App| {
                if let Some(tid) = s.song.fx_track.clone() {
                    let mut m = Map::new();
                    m.insert(field.into(), Value::String(id.into()));
                    s.set_track_effect(&tid, effect, m);
                }
                s.menu = None;
            }),
        );
    }
    select_popup(anchor, Align::Start, list)
}

pub fn filter_type_menu(s: &App) -> El {
    let cur = s
        .song
        .fx_track
        .as_ref()
        .and_then(|id| s.find_track(id))
        .and_then(|t| t.effects.clone())
        .unwrap_or_default()
        .filter
        .kind;
    choice_menu(
        "fx-filter-type",
        "filter-type-menu",
        &FILTER_TYPES,
        cur,
        EffectName::Filter,
        "type",
    )
}

pub fn lfo_wave_menu(s: &App) -> El {
    let cur = s
        .song
        .fx_track
        .as_ref()
        .and_then(|id| s.find_track(id))
        .and_then(|t| t.effects.clone())
        .unwrap_or_default()
        .filter
        .lfo_wave;
    choice_menu(
        "fx-lfo-wave",
        "lfo-wave-menu",
        &LFO_WAVES,
        cur,
        EffectName::Filter,
        "lfoWave",
    )
}

/// The compressor's sidechain source: None, then every other track by name (not the return
/// tracks: module docs).
pub fn sidechain_menu(s: &App) -> El {
    let th = t();
    let Some(track) = s.song.fx_track.as_ref().and_then(|id| s.find_track(id)) else {
        return el();
    };
    let current = track
        .effects
        .as_ref()
        .and_then(|e| e.compressor.sidechain.clone());
    let mut list = popover_frame(None, 4.0).min_w(160.0);
    let option = |key: String, name: String, color: Option<String>, sel: bool| {
        let swatch = match color {
            Some(c) => el().size(8.0, 8.0).radius(2.0).fill(track_color(&c)),
            None => el().size(8.0, 8.0),
        };
        select_option(
            key,
            row()
                .child(swatch)
                .child(
                    text(name)
                        .font(ui(12.0, 400.0))
                        .color(if sel { th.primary } else { th.fg }),
                )
                .child(spacer())
                .child(if sel {
                    icon(&icons::CHECK, 14.0).color(th.primary)
                } else {
                    el().size(14.0, 14.0)
                }),
            sel,
        )
    };
    list = list.child(
        option(
            "sidechain-menu-none".into(),
            "None".into(),
            None,
            current.is_none(),
        )
        .on_press(|s: &mut App| {
            if let Some(tid) = s.song.fx_track.clone() {
                s.set_track_sidechain(&tid, None);
            }
            s.menu = None;
        }),
    );
    for t in s
        .tracks()
        .iter()
        .filter(|t| t.id != track.id && !t.is_return())
    {
        let id = t.id.clone();
        let sel = current.as_deref() == Some(id.as_str());
        list = list.child(
            option(
                format!("sidechain-menu-{id}"),
                clip(&t.name, 24),
                Some(t.color.clone()),
                sel,
            )
            .on_press(move |s: &mut App| {
                if let Some(tid) = s.song.fx_track.clone() {
                    s.set_track_sidechain(&tid, Some(&id));
                }
                s.menu = None;
            }),
        );
    }
    select_popup("fx-sidechain-source", Align::Start, list)
}

/// Mono helper re-export for the mixer.
pub fn mono_text(s: String, size: f32) -> El {
    text(s).font(mono(size, 400.0))
}
