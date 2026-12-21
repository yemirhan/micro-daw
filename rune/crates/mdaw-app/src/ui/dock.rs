//! The unified contextual Bottom Drawer for the single DAW workspace (`Drums`, `Piano Roll`,
//! `Mixer`, `Play`) plus the shared compact on-screen piano keyboard (`keyboard`) and MIDI
//! routing popover (`routing_menu`).

use mdaw_midi::RoutingMode;
use mdaw_model::notes::midi_to_note_name;
use rune::{Align, Color, Cx, El, Phase, Tx, col, el, icon, row, spacer, text};

use crate::app::{App, DrawerTab, Menu};
use crate::icons;
use crate::theme::{R_LG, R_MD, R_SM, mono, t, ui};
use crate::ui::widgets::{Button, Size, Variant, lcd, popover_frame, select_option, vrule};

pub const PIANO_START: i64 = 36;
pub const PIANO_END: i64 = 84;
/// `POINTER_VELOCITY` of the on-screen keyboard.
pub const POINTER_VELOCITY: f64 = 0.7;

/// Height of the bottom drawer's header strip.
pub const DRAWER_HEADER_H: f32 = 36.0;

fn is_black(n: i64) -> bool {
    matches!(n.rem_euclid(12), 1 | 3 | 6 | 8 | 10)
}

/// `PianoRoll compact` + `PianoKey compact`: white keys 32 × 100 with a 1-point gap, black keys
/// 24 × 60 centred on the gap (`whiteIndex × step − 12`).
const WW: f32 = 32.0;
const WH: f32 = 100.0;
const BW: f32 = 24.0;
const BH: f32 = 60.0;
const STEP: f32 = 33.0;

/// Every key's rectangle `[x, y, w, h]` in the keys row's points, white keys first (the
/// drawing order: black keys on top).
pub fn key_rects() -> Vec<(i64, [f32; 4])> {
    let mut whites = Vec::new();
    let mut blacks = Vec::new();
    let mut wi = 0;
    for n in PIANO_START..=PIANO_END {
        if is_black(n) {
            blacks.push((n, [wi as f32 * STEP - 12.0, 0.0, BW, BH]));
        } else {
            whites.push((n, [wi as f32 * STEP, 0.0, WW, WH]));
            wi += 1;
        }
    }
    whites.extend(blacks);
    whites
}

/// The key under a keyboard point (black keys first; the 1-point gap after a white key belongs
/// to it), None off the keyboard.
pub fn key_at(x: f32, y: f32) -> Option<i64> {
    let rects = key_rects();
    let black = rects.iter().rev().find(|(n, r)| {
        is_black(*n) && x >= r[0] && x < r[0] + r[2] && y >= r[1] && y < r[1] + r[3]
    });
    black
        .or_else(|| {
            rects.iter().find(|(n, r)| {
                !is_black(*n) && x >= r[0] && x < r[0] + STEP && y >= r[1] && y < r[1] + r[3]
            })
        })
        .map(|(n, _)| *n)
}

fn inset(y: f32, color: rune::Color) -> rune::Shadow {
    rune::Shadow {
        x: 0.0,
        y,
        blur: 0.0,
        spread: 0.0,
        color,
        inset: true,
    }
}

pub fn keyboard(s: &App) -> El {
    let th = t();
    let touch = crate::ui::is_touch();
    let held = s.active_notes();
    let rects = key_rects();
    let whites = rects.iter().filter(|(n, _)| !is_black(*n)).count();
    let width = whites as f32 * STEP - 1.0;
    // The octave labels' strip (`h-4 mb-1`, taller on touch to serve as an octave scroll rail).
    let label_h = if touch { 24.0 } else { 16.0 };
    let mut labels = el().h(label_h).w(width).mb(4.0);
    for (n, r) in &rects {
        if *n % 12 == 0 {
            labels = labels.child(
                row()
                    .absolute(r[0], label_h - 10.0)
                    .h(10.0)
                    .items_end()
                    .gap(4.0)
                    .child(el().w(1.0).h(10.0).fill(th.border))
                    .child(
                        text(midi_to_note_name(*n as f64))
                            .font(mono(10.0, 500.0).lh(10.0))
                            .color(th.muted_fg),
                    ),
            );
        }
    }
    let mut kb = el().key("dock-keys").h(WH).w(width);
    for (n, r) in rects {
        let on = held.contains(&n);
        let key = el()
            .key(format!("key-{n}"))
            .role("button")
            .label(midi_to_note_name(n as f64))
            .checked(on)
            .absolute(r[0], r[1])
            .size(r[2], r[3]);
        kb = kb.child(if is_black(n) {
            let k = key
                .corners([0.0, 0.0, 4.0, 4.0])
                .border(1.0, th.black.alpha(0.7))
                .fill(if on {
                    th.primary
                } else {
                    rune::oklch(0.24, 0.005, 65.0)
                });
            if on {
                k.box_shadow(inset(-2.0, th.black.alpha(0.35)))
            } else {
                k.box_shadow(inset(-5.0, th.black.alpha(0.45)))
                    .box_shadow(inset(1.0, th.white.alpha(0.10)))
                    .shadow(2.0, 3.0, th.black.alpha(0.4))
            }
        } else {
            let k = key
                .corners([0.0, 0.0, 6.0, 6.0])
                .border(1.0, th.black.alpha(0.4))
                .fill(if on {
                    rune::oklch(0.80, 0.13, 58.0)
                } else {
                    rune::oklch(0.93, 0.006, 80.0)
                });
            if on {
                k.box_shadow(inset(-2.0, th.black.alpha(0.18)))
            } else {
                k.box_shadow(inset(-5.0, th.black.alpha(0.14)))
                    .box_shadow(inset(1.0, th.white.alpha(0.6)))
            }
        });
    }
    // One gesture for the whole keyboard (`PianoRoll`'s pointer map): the note under the
    // captured pointer plays; sliding to another key releases the old note and presses the new
    // one (glissando); leaving the keys or releasing ends it.
    // Multi-touch fingers play polyphonically via `on_touch` with per-finger glissando.
    let kb = kb
        .on_drag(|s: &mut App, d: &mut rune::Drag, _tx: &mut Tx| key_drag(s, d))
        .on_touch(
            |s: &mut App, ev: rune::TouchEvent, _tx: &mut Tx| match ev.phase {
                rune::TouchPhase::Started => {
                    let Some(n) = key_at(ev.x, ev.y) else {
                        return false;
                    };
                    s.touch_notes.insert(ev.id, n);
                    s.svc
                        .with_router(|r, out| r.note_on(n, POINTER_VELOCITY, out));
                    true
                }
                rune::TouchPhase::Moved => {
                    let next = key_at(ev.x, ev.y);
                    let prev = s.touch_notes.get(&ev.id).copied();
                    if next != prev {
                        if let Some(old) = s.touch_notes.remove(&ev.id)
                            && !s.touch_notes.values().any(|&other| other == old)
                        {
                            s.svc.with_router(|r, out| r.note_off(old, out));
                        }
                        if let Some(n) = next {
                            s.touch_notes.insert(ev.id, n);
                            s.svc
                                .with_router(|r, out| r.note_on(n, POINTER_VELOCITY, out));
                        }
                    }
                    true
                }
                rune::TouchPhase::Ended | rune::TouchPhase::Cancelled => {
                    if let Some(old) = s.touch_notes.remove(&ev.id)
                        && !s.touch_notes.values().any(|&other| other == old)
                    {
                        s.svc.with_router(|r, out| r.note_off(old, out));
                    }
                    true
                }
            },
        );
    // The compact card: `rounded-lg border bg-surface-0 px-2 pt-1 pb-2` + inset shadow.
    col()
        .role("group")
        .label("Playable piano keyboard")
        .radius(R_LG)
        .clip_rounded(R_LG)
        .border(1.0, th.border)
        .fill(th.surface0)
        .px(8.0)
        .pt(4.0)
        .pb(8.0)
        .box_shadow(rune::Shadow {
            x: 0.0,
            y: 1.0,
            blur: 3.0,
            spread: 0.0,
            color: th.black.alpha(0.35),
            inset: true,
        })
        .child(labels)
        .child(kb)
}

/// `d.data` = 1 once the pointer left the keys: the gesture is over until the next press
/// (`handleKeyboardLeave` deletes the pointer, `handleKeyEnter` ignores unknown pointers).
fn key_drag(s: &mut App, d: &mut rune::Drag) {
    match d.phase {
        Phase::Down | Phase::Move => {
            if d.phase == Phase::Down {
                d.data = 0.0;
            } else if d.data > 0.0 {
                return;
            }
            let n = key_at(d.x, d.y);
            if n.is_none() && d.phase == Phase::Move {
                d.data = 1.0;
            }
            if n == s.dock_note {
                return;
            }
            s.release_dock_note();
            if let Some(n) = n {
                s.dock_note = Some(n);
                s.svc
                    .with_router(|r, out| r.note_on(n, POINTER_VELOCITY, out));
            }
        }
        Phase::Up => s.release_dock_note(),
    }
}

fn routing_label(mode: RoutingMode) -> &'static str {
    match mode {
        RoutingMode::Auto => "Auto",
        RoutingMode::Keys => "Keys",
        RoutingMode::Split => "Split",
    }
}

/// Compact MIDI routing popover anchored to `"midi-route-trigger"`.
pub fn routing_menu(s: &App) -> El {
    let th = t();
    let current = s.svc.midi.host.shared().lock().router.routing_mode();
    let opts = [
        (
            RoutingMode::Auto,
            "Auto",
            "Route pads to drums, keys to synth",
        ),
        (RoutingMode::Keys, "Keys", "Route all MIDI notes to synth"),
        (
            RoutingMode::Split,
            "Split",
            "Lower range pads, upper range synth",
        ),
    ];
    let mut list = popover_frame(Some(244.0), 4.0)
        .key("midi-route-menu")
        .role("listbox")
        .focus_group()
        .focus_return("midi-route-trigger".to_owned());
    for (i, (mode, label, desc)) in opts.into_iter().enumerate() {
        let sel = mode == current;
        list = list.child(
            select_option(
                format!("routing-{i}"),
                row()
                    .w_full()
                    .items_center()
                    .gap(8.0)
                    .child(
                        col()
                            .grow(1.0)
                            .min_w(0.0)
                            .gap(1.0)
                            .child(text(label).font(ui(12.0, 600.0)).color(if sel {
                                th.primary
                            } else {
                                th.fg
                            }))
                            .child(text(desc).font(ui(10.5, 400.0)).color(th.muted_fg)),
                    )
                    .child(if sel {
                        icon(&icons::CHECK, 14.0).color(th.primary)
                    } else {
                        el().size(14.0, 14.0)
                    }),
                sel,
            )
            .on_press(move |s: &mut App| {
                s.svc.with_router(|r, _| r.set_routing_mode(mode));
                s.close_menu();
            }),
        );
    }
    let side = if s.drawer_maximized {
        rune::Side::Bottom
    } else {
        rune::Side::Top
    };
    list.anchored("midi-route-trigger".to_owned(), side, Align::End, 4.0)
        .modal(true, |s: &mut App| s.close_menu())
}

fn drawer_tab_btn(
    key: &str,
    tab: DrawerTab,
    active: bool,
    ic: &'static rune::Icon,
    label: &str,
    tip: &str,
    shortcut: Option<&str>,
) -> El {
    let th = t();
    let mut b = row()
        .key(key.to_owned())
        .role("button")
        .focusable(true)
        .label(label.to_owned())
        .checked(active)
        .help(tip.to_owned())
        .h(26.0)
        .items_center()
        .gap(6.0)
        .px(10.0)
        .radius(R_SM)
        .child(icon(ic, 14.0).color(if active { th.primary } else { th.muted_fg }))
        .child(
            text(label.to_owned())
                .font(ui(12.0, 600.0))
                .color(if active { th.fg } else { th.muted_fg }),
        )
        .on_press(move |s: &mut App| s.toggle_drawer(tab));
    if let Some(sc) = shortcut {
        b = b.help_keys([sc.to_owned()]);
    }
    if active {
        b.fill(th.primary.alpha(0.14))
            .border(1.0, th.primary.alpha(0.35))
    } else {
        b.fill(Color::TRANSPARENT).hover(th.surface3)
    }
}

fn play_sub_toggle(key: &str, on: bool, ic: &'static rune::Icon, label: &str) -> El {
    let th = t();
    row()
        .key(key.to_owned())
        .role("button")
        .label(label.to_owned())
        .checked(on)
        .h(22.0)
        .items_center()
        .gap(5.0)
        .px(7.0)
        .radius(4.0)
        .fill(if on { th.surface3 } else { Color::TRANSPARENT })
        .hover(th.surface3)
        .child(icon(ic, 12.0).color(if on { th.fg } else { th.muted_fg }))
        .child(text(label.to_owned()).font(ui(11.0, 500.0)).color(if on {
            th.fg
        } else {
            th.muted_fg
        }))
}

/// The single live chord & held-notes readout (lives in the bottom drawer header; no duplicate
/// in the TopBar).
fn live_readout(s: &App) -> El {
    let th = t();
    let notes = s.active_notes();
    let chord =
        mdaw_model::chords::detect_chord(&notes.iter().map(|n| *n as i32).collect::<Vec<_>>());
    let mut chord_el = row()
        .min_w(44.0)
        .px(6.0)
        .py(1.0)
        .radius(3.0)
        .justify_center()
        .help("Detected chord")
        .child(
            text(chord.as_ref().map_or("—".to_owned(), |c| c.display.clone()))
                .font(mono(11.0, 600.0))
                .color(if chord.is_some() {
                    th.primary
                } else {
                    th.muted_fg
                }),
        );
    if chord.is_some() {
        chord_el = chord_el.fill(th.primary.alpha(0.15));
    }
    let mut held = row().min_w(116.0).items_center().gap(5.0);
    if notes.is_empty() {
        held = held.child(
            text("no notes held")
                .font(mono(10.5, 400.0))
                .color(th.muted_fg),
        );
    } else {
        for n in notes.iter().take(6) {
            held = held.child(
                text(midi_to_note_name(*n as f64))
                    .font(mono(11.0, 500.0))
                    .color(th.fg),
            );
        }
    }
    lcd()
        .key("live-readout")
        .h(24.0)
        .items_center()
        .gap(8.0)
        .px(8.0)
        .child(chord_el)
        .child(el().w(1.0).h(12.0).fill(th.border))
        .child(held)
}

/// The unified contextual Bottom Drawer (`Drums`, `Piano Roll`, `Mixer`, `Play`).
pub fn drawer(s: &App, cx: &mut Cx<App>, win_h: f32) -> El {
    let th = t();
    let win_w = crate::ui::win_size()[0];
    let active = s.drawer;
    let collapsed = active.is_none();
    let maximized = s.drawer_maximized && active.is_some();
    let mode = s.svc.midi.host.shared().lock().router.routing_mode();
    let route_open = s.menu == Some(Menu::Routing);

    let mut tabs = row().items_center().gap(4.0).child(drawer_tab_btn(
        "drawer-tab-drums",
        DrawerTab::Drums,
        active == Some(DrawerTab::Drums),
        &icons::DRUM,
        "Drums",
        "Toggle Drum Rack (pads & step sequencer)",
        Some("Tab"),
    ));
    if active == Some(DrawerTab::PianoRoll) || s.can_open_piano_drawer() {
        tabs = tabs.child(drawer_tab_btn(
            "drawer-tab-piano",
            DrawerTab::PianoRoll,
            active == Some(DrawerTab::PianoRoll),
            &icons::MUSIC,
            "Piano Roll",
            "Edit MIDI notes for the selected region",
            None,
        ));
    }
    tabs = tabs
        .child(drawer_tab_btn(
            "drawer-tab-mixer",
            DrawerTab::Mixer,
            active == Some(DrawerTab::Mixer),
            &icons::SLIDERS_HORIZONTAL,
            "Mixer",
            "Toggle channel strip mixer",
            Some("X"),
        ))
        .child(drawer_tab_btn(
            "drawer-tab-play",
            DrawerTab::Play,
            active == Some(DrawerTab::Play),
            &icons::PIANO,
            "Play",
            "Compact on-screen pads and piano keyboard",
            None,
        ));

    if active == Some(DrawerTab::Play) {
        let d = &s.song.dock;
        tabs = tabs
            .child(vrule(16.0, th.border).mx(4.0))
            .child(
                play_sub_toggle("song-dock-pads", d.show_pads, &icons::DRUM, "Pads").on_press(
                    |s: &mut App| {
                        s.song.dock.show_pads = !s.song.dock.show_pads;
                        if !s.song.dock.show_pads && !s.song.dock.show_keys {
                            s.set_drawer(None);
                        }
                    },
                ),
            )
            .child(
                play_sub_toggle("song-dock-keys", d.show_keys, &icons::PIANO, "Keys").on_press(
                    |s: &mut App| {
                        s.song.dock.show_keys = !s.song.dock.show_keys;
                        if !s.song.dock.show_pads && !s.song.dock.show_keys {
                            s.set_drawer(None);
                        }
                    },
                ),
            );
    }

    let midi_route = row()
        .key("midi-route-trigger")
        .role("combobox")
        .focusable(true)
        .label("MIDI note routing")
        .help("MIDI note routing mode")
        .h(24.0)
        .items_center()
        .gap(5.0)
        .px(8.0)
        .radius(R_MD)
        .fill(th.surface0)
        .border(1.0, if route_open { th.input } else { th.border })
        .hover(th.surface3)
        .child(text("MIDI:").font(ui(11.0, 500.0)).color(th.muted_fg))
        .child(text(routing_label(mode)).font(ui(11.0, 600.0)).color(th.fg))
        .child(icon(&icons::CHEVRON_DOWN, 12.0).color(th.muted_fg.alpha(0.7)))
        .on_press(|s: &mut App| s.toggle_menu(Menu::Routing));

    let max_btn: El = if maximized {
        Button::new(Variant::Ghost, Size::Xs)
            .icon(&icons::MINIMIZE_2)
            .icon_size(12.0)
            .label("Restore split")
            .font_size(11.0)
            .fill(th.primary.alpha(0.15))
            .ink(th.primary)
            .icon_ink(th.primary)
            .border(th.primary.alpha(0.35))
            .key("drawer-maximize")
            .tip("Restore timeline split view", Some("Esc"))
            .build(|s: &mut App, _| s.toggle_drawer_maximized())
    } else {
        Button::new(Variant::Ghost, Size::IconXs)
            .icon(&icons::MAXIMIZE_2)
            .a11y("Maximize bottom panel")
            .tip("Maximize bottom panel", Some("⇧Tab"))
            .key("drawer-maximize")
            .build(|s: &mut App, _| s.toggle_drawer_maximized())
    };

    let collapse_btn = Button::new(Variant::Ghost, Size::IconXs)
        .icon(if collapsed {
            &icons::CHEVRON_UP
        } else {
            &icons::CHEVRON_DOWN
        })
        .a11y(if collapsed {
            "Expand bottom drawer"
        } else {
            "Collapse bottom drawer"
        })
        .tip(
            if collapsed {
                "Expand bottom panel"
            } else {
                "Collapse bottom panel"
            },
            None,
        )
        .key("dock-collapse")
        .build(|s: &mut App, _| s.toggle_drawer_collapse());

    let mut header = row()
        .key("drawer-header")
        .h(DRAWER_HEADER_H)
        .w_full()
        .items_center()
        .gap(8.0)
        .px(10.0)
        .fill(th.surface1)
        .child(tabs)
        .child(spacer());
    if win_w >= 900.0 {
        header = header.child(live_readout(s));
    }
    let header = header
        .child(midi_route)
        .child(vrule(16.0, th.border).mx(2.0))
        .child(max_btn)
        .child(collapse_btn);

    let mut container = col()
        .key("dock")
        .w_full()
        .fill(th.surface1)
        .border_sides([1.0, 0.0, 0.0, 0.0], th.border)
        .child(header);

    if maximized {
        container = container.grow(1.0).min_h(0.0);
    }

    let avail_main_h = (win_h - crate::ui::topbar::HEIGHT).max(280.0);
    let split_floor = if avail_main_h < 680.0 { 300.0 } else { 360.0 };

    if let Some(tab) = active {
        let body: El = match tab {
            DrawerTab::Drums => {
                let body_h = if maximized {
                    (avail_main_h - DRAWER_HEADER_H).max(300.0)
                } else if win_w < 820.0 {
                    (avail_main_h * 0.50).clamp(split_floor, 520.0)
                } else {
                    (avail_main_h * 0.48).clamp(split_floor, 420.0)
                };
                let inner = crate::ui::beat::view(s, cx, body_h);
                let wrap = col()
                    .w_full()
                    .min_h(0.0)
                    .border_sides([1.0, 0.0, 0.0, 0.0], th.border)
                    .clip_rounded(0.0)
                    .child(inner);
                if maximized {
                    wrap.grow(1.0)
                } else {
                    wrap.h(body_h)
                }
            }
            DrawerTab::PianoRoll => {
                let body_h = if maximized {
                    (avail_main_h - DRAWER_HEADER_H).max(300.0)
                } else {
                    (avail_main_h * 0.58).clamp(split_floor, 500.0)
                };
                let inner = crate::ui::piano::view(s, cx);
                let wrap = col()
                    .w_full()
                    .min_h(0.0)
                    .border_sides([1.0, 0.0, 0.0, 0.0], th.border)
                    .clip_rounded(0.0)
                    .child(inner);
                if maximized {
                    wrap.grow(1.0)
                } else {
                    wrap.h(body_h)
                }
            }
            DrawerTab::Mixer => {
                let wrap = col()
                    .w_full()
                    .min_h(0.0)
                    .fill(th.surface0)
                    .child(crate::ui::song::mixer::view(s));
                if maximized { wrap.grow(1.0) } else { wrap }
            }
            DrawerTab::Play => {
                let wrap = crate::ui::song::dock::play_body(s, Some(cx));
                if maximized {
                    col()
                        .w_full()
                        .grow(1.0)
                        .min_h(0.0)
                        .fill(th.surface1)
                        .child(wrap)
                } else {
                    wrap
                }
            }
        };
        container = container.child(body);
    }

    container
}
