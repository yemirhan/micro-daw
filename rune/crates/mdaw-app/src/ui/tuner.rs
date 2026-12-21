//! The Tuner page: a studio-instrument chromatic tuner with a curved cent arc gauge,
//! centered note readout, directional tuning indicators, guitar string reference strip, and
//! segmented input level meter. The header picks the input channel and A4 reference pitch.
//! State: `crate::tuner`.

use mdaw_dsp::pitch::{note_hz, note_name};
use rune::{Align, Color, El, LineCap, Path, Shadow, Shape, Tx, canvas, col, el, oklch, row, text};

use crate::app::App;
use crate::icons;
use crate::services::Driver;
use crate::theme::{R_LG, R_MD, R_SM, daw_label, mono, t, ui};
use crate::tuner::{A4_DEFAULT, A4_MAX, A4_MIN, IN_TUNE_CENTS, Reading};
use crate::ui::p9::kit::view_header;
use crate::ui::widgets::{Button, Segmented, Size, Variant};

/// Standard guitar tuning, low to high (MIDI notes).
const GUITAR: [i32; 6] = [40, 45, 50, 55, 59, 64];
/// Visual string gauge thicknesses (px), low E down to high E.
const STRING_GAUGE: [f32; 6] = [2.6, 2.2, 1.8, 1.5, 1.2, 1.0];
/// Most input channels offered in the header.
const MAX_CHANNELS: usize = 8;

/// Arc gauge canvas geometry (view-box points).
const ARC_W: f32 = 580.0;
const ARC_H: f32 = 252.0;
const ARC_CX: f32 = ARC_W * 0.5;
const ARC_CY: f32 = 308.0;
const ARC_R: f32 = 250.0;
/// Half-sweep of the −50 … +50 cent arc in degrees from 12 o'clock.
const ARC_HALF_DEG: f32 = 52.0;

/// How far off a reading is: green in tune, amber close, coral-red far.
fn tune_color(cents: f64) -> Color {
    let th = t();
    let c = cents.abs();
    if c <= IN_TUNE_CENTS {
        th.play
    } else if c <= 15.0 {
        th.warn
    } else {
        th.rec
    }
}

/// Point on the gauge circle at `deg` clockwise from 12 o'clock.
fn polar(cx: f32, cy: f32, r: f32, deg: f32) -> [f32; 2] {
    let rad = (deg - 90.0).to_radians();
    [cx + r * rad.cos(), cy + r * rad.sin()]
}

/// Sampled polyline along a circular arc from `from` to `to` degrees.
fn arc_points(cx: f32, cy: f32, r: f32, from: f32, to: f32) -> Vec<[f32; 2]> {
    let (a, b) = if from <= to { (from, to) } else { (to, from) };
    let n = ((b - a) / 2.0).ceil().max(2.0) as usize;
    (0..=n)
        .map(|i| polar(cx, cy, r, a + (b - a) * i as f32 / n as f32))
        .collect()
}

/// Map cents (−50 ..= +50) to gauge angle in degrees.
fn cents_to_deg(cents: f64) -> f32 {
    (cents.clamp(-50.0, 50.0) / 50.0) as f32 * ARC_HALF_DEG
}

/// Channels the header offers: the open input's, else the configured device's.
fn channel_count(s: &App) -> usize {
    let n = match &s.svc.audio_io.info {
        Some(i) => i.channels as usize,
        None if s.p9.audio_devices.loaded => {
            s.p9.audio_devices.input_channels(&s.p9.settings.audio)
        }
        None => 2,
    };
    n.clamp(1, MAX_CHANNELS).max(s.tuner.channel + 1)
}

fn channel_picker(s: &App) -> El {
    let options = (0..channel_count(s))
        .map(|c| (c, format!("In {}", c + 1)))
        .collect();
    Segmented::new("Input channel", s.tuner.channel, options)
        .key("tuner-channel")
        .item_px(10.0)
        .build(|s: &mut App, c| s.tuner_set_channel(c))
}

/// Unified recessed A4 reference pitch stepper (`− | A4 440 Hz | +`).
fn reference_stepper(s: &App) -> El {
    let th = t();
    let a4 = s.tuner.a4;
    let custom = (a4 - A4_DEFAULT).abs() > 0.01;
    row()
        .key("tuner-a4")
        .h(28.0)
        .items_center()
        .radius(R_MD)
        .border(1.0, th.border)
        .fill(th.surface0)
        .child(
            Button::new(Variant::Ghost, Size::Sm)
                .label("\u{2212}")
                .key("tuner-a4-down")
                .a11y("Lower the reference pitch")
                .disabled(a4 <= A4_MIN)
                .build(|s: &mut App, _: &mut Tx| s.tuner_nudge_a4(-1.0)),
        )
        .child(el().w(1.0).h(14.0).fill(th.border))
        .child(
            row()
                .h_full()
                .px(10.0)
                .items_center()
                .gap(6.0)
                .help("Reference pitch (double-click: 440 Hz)")
                .role("status")
                .label(format!("A4 = {a4:.0} Hz"))
                .cursor(rune::Cursor::Pointer)
                .child(text("A4").font(daw_label(10.0)).color(th.muted_fg))
                .child(
                    text(format!("{a4:.0} Hz"))
                        .font(mono(12.0, 500.0))
                        .color(if custom { th.warn } else { th.fg }),
                )
                .on_double_press(|s: &mut App| s.tuner_set_a4(A4_DEFAULT)),
        )
        .child(el().w(1.0).h(14.0).fill(th.border))
        .child(
            Button::new(Variant::Ghost, Size::Sm)
                .label("+")
                .key("tuner-a4-up")
                .a11y("Raise the reference pitch")
                .disabled(a4 >= A4_MAX)
                .build(|s: &mut App, _: &mut Tx| s.tuner_nudge_a4(1.0)),
        )
}

/// Crisp vector directional chevron pointing right (`dir > 0`) or left (`dir < 0`).
fn chevron(right: bool, color: Color) -> El {
    let mut p = Path::new();
    if right {
        p = p
            .move_to([2.0, 2.0])
            .line_to([10.5, 8.0])
            .line_to([2.0, 14.0])
            .close();
    } else {
        p = p
            .move_to([10.5, 2.0])
            .line_to([2.0, 8.0])
            .line_to([10.5, 14.0])
            .close();
    }
    let shape = Shape::new().fill_path(&p, color).view_box(12.5, 16.0);
    canvas(shape).size(12.5, 16.0)
}

/// The big note display nestled inside the arc gauge, flanked by directional tuning chevrons.
fn note_display(r: Option<&Reading>) -> El {
    let th = t();
    let in_tune = r.is_some_and(|r| r.live && r.cents.abs() <= IN_TUNE_CENTS);
    let flat = r.is_some_and(|r| r.live && r.cents < -IN_TUNE_CENTS);
    let sharp = r.is_some_and(|r| r.live && r.cents > IN_TUNE_CENTS);

    let dim_arrow = th.fg.alpha(0.10);
    let left_arrow = if in_tune {
        th.play
    } else if flat {
        tune_color(r.unwrap().cents)
    } else {
        dim_arrow
    };
    let right_arrow = if in_tune {
        th.play
    } else if sharp {
        tune_color(r.unwrap().cents)
    } else {
        dim_arrow
    };

    let center = match r {
        None => row().key("tuner-note").h(98.0).w(180.0).center().child(
            el().w(30.0)
                .h(3.0)
                .radius(1.5)
                .fill(th.muted_fg.alpha(0.26)),
        ),
        Some(r) => {
            let (name, octave) = note_name(r.note);
            let color = if r.live {
                tune_color(r.cents)
            } else {
                th.fg.alpha(0.38)
            };
            let mut letters = name.chars();
            let letter = letters.next().map(String::from).unwrap_or_default();
            let accidental: String = letters.collect();
            let has_acc = !accidental.is_empty();

            let mut suffix = col().h(72.0).justify_between().ml(4.0);
            if has_acc {
                suffix = suffix.child(
                    text(accidental)
                        .font(ui(34.0, 600.0).lh(34.0))
                        .color(color.alpha(if r.live { 0.92 } else { 0.35 })),
                );
            } else {
                suffix = suffix.child(el().h(34.0));
            }
            suffix = suffix.child(
                text(octave.to_string())
                    .font(mono(22.0, 500.0).lh(22.0))
                    .color(color.alpha(if r.live { 0.65 } else { 0.30 })),
            );

            // Slight left balance spacer so the main letter sits visually centered under 0¢.
            let balance = if has_acc { 18.0 } else { 12.0 };
            row()
                .key("tuner-note")
                .role("status")
                .label(format!("{name}{octave}"))
                .h(98.0)
                .w(180.0)
                .center()
                .child(el().w(balance))
                .child(
                    text(letter)
                        .font(ui(88.0, 700.0).lh(88.0).tracking(-3.0))
                        .color(color),
                )
                .child(suffix)
        }
    };

    row()
        .items_center()
        .gap(22.0)
        .child(chevron(true, left_arrow).mb(2.0))
        .child(center)
        .child(chevron(false, right_arrow).mb(2.0))
}

/// Curved −50 … +50 cent precision dial with ticks, active deviation ribbon, and tapered needle.
fn arc_meter(r: Option<&Reading>) -> El {
    let th = t();
    let in_tune = r.is_some_and(|r| r.live && r.cents.abs() <= IN_TUNE_CENTS);
    let in_tune_deg = cents_to_deg(IN_TUNE_CENTS);

    // 1. Base track, subtle inner guide, in-tune zone arc, center target chevron, graduated ticks.
    let mut dial = Shape::new()
        // Outer subtle groove
        .stroke_with(
            arc_points(ARC_CX, ARC_CY, ARC_R, -ARC_HALF_DEG, ARC_HALF_DEG),
            false,
            7.0,
            LineCap::Round,
            th.surface3.alpha(0.55),
        )
        // Delicate inner scale rail
        .stroke_with(
            arc_points(ARC_CX, ARC_CY, ARC_R - 20.0, -ARC_HALF_DEG, ARC_HALF_DEG),
            false,
            1.0,
            LineCap::Butt,
            th.fg.alpha(0.07),
        )
        // In-tune ±3¢ sweet-spot arc highlight
        .stroke_with(
            arc_points(ARC_CX, ARC_CY, ARC_R, -in_tune_deg, in_tune_deg),
            false,
            7.0,
            LineCap::Butt,
            th.play.alpha(if in_tune { 0.55 } else { 0.28 }),
        );

    // 21 radial ticks: every 5 cents from −50 to +50.
    for step in -10_i32..=10 {
        let cents = (step * 5) as f64;
        let deg = cents_to_deg(cents);
        let (len, width, color) = match step.abs() {
            0 => (
                17.0,
                2.2,
                if in_tune {
                    th.play
                } else {
                    th.play.alpha(0.75)
                },
            ),
            5 | 10 => (13.0, 1.6, th.fg.alpha(0.42)),
            2 | 4 | 6 | 8 => (8.5, 1.2, th.fg.alpha(0.22)),
            _ => (5.0, 1.0, th.fg.alpha(0.13)),
        };
        let outer = ARC_R - 8.0;
        let inner = outer - len;
        dial = dial.line(
            polar(ARC_CX, ARC_CY, outer, deg),
            polar(ARC_CX, ARC_CY, inner, deg),
            width,
            LineCap::Round,
            color,
        );
    }

    // Center 12-o'clock target triangle above the arc (clear of the needle tip).
    let tip = polar(ARC_CX, ARC_CY, ARC_R + 9.5, 0.0);
    let base_l = [tip[0] - 4.8, tip[1] - 7.0];
    let base_r = [tip[0] + 4.8, tip[1] - 7.0];
    let marker = Path::new()
        .move_to(tip)
        .line_to(base_l)
        .line_to(base_r)
        .close();
    dial = dial.fill_path(
        &marker,
        if in_tune {
            th.play
        } else {
            th.muted_fg.alpha(0.45)
        },
    );

    // Illuminated active deviation arc from 0¢ out to the current reading (Butt caps so it
    // starts flush at 0¢ and never bleeds onto the opposite side).
    if let Some(r) = r {
        let deg = cents_to_deg(r.cents);
        let color = if r.live {
            tune_color(r.cents)
        } else {
            th.fg.alpha(0.28)
        };
        if deg.abs() > 0.3 {
            if r.live {
                dial = dial.stroke_with(
                    arc_points(ARC_CX, ARC_CY, ARC_R, 0.0, deg),
                    false,
                    13.0,
                    LineCap::Butt,
                    color.alpha(0.16),
                );
            }
            dial = dial.stroke_with(
                arc_points(ARC_CX, ARC_CY, ARC_R, 0.0, deg),
                false,
                7.0,
                LineCap::Butt,
                color.alpha(if r.live { 0.88 } else { 0.32 }),
            );
        }
    }

    // 2. Positioned scale labels (−50, −25, +25, +50, ♭, ♯).
    let label_at = |txt: &str, deg: f32, r_offset: f32, style: rune::tok::TextStyle, c: Color| {
        let [x, y] = polar(ARC_CX, ARC_CY, ARC_R + r_offset, deg);
        row()
            .absolute(x - 20.0, y - 9.0)
            .size(40.0, 18.0)
            .center()
            .child(text(txt.to_owned()).font(style).color(c))
    };

    let flat_active = r.is_some_and(|r| r.live && r.cents < -IN_TUNE_CENTS);
    let sharp_active = r.is_some_and(|r| r.live && r.cents > IN_TUNE_CENTS);
    let flat_color = if flat_active {
        tune_color(r.unwrap().cents)
    } else {
        th.muted_fg.alpha(0.6)
    };
    let sharp_color = if sharp_active {
        tune_color(r.unwrap().cents)
    } else {
        th.muted_fg.alpha(0.6)
    };

    let mut stage = el()
        .key("tuner-meter")
        .size(ARC_W, ARC_H)
        .child(
            canvas(dial.view_box(ARC_W, ARC_H))
                .absolute(0.0, 0.0)
                .size(ARC_W, ARC_H),
        )
        .child(label_at(
            "\u{2212}50",
            -ARC_HALF_DEG,
            24.0,
            mono(10.0, 500.0).lh(12.0),
            th.muted_fg.alpha(0.65),
        ))
        .child(label_at(
            "\u{2212}25",
            -ARC_HALF_DEG * 0.5,
            22.0,
            mono(10.0, 400.0).lh(12.0),
            th.muted_fg.alpha(0.45),
        ))
        .child(label_at(
            "+25",
            ARC_HALF_DEG * 0.5,
            22.0,
            mono(10.0, 400.0).lh(12.0),
            th.muted_fg.alpha(0.45),
        ))
        .child(label_at(
            "+50",
            ARC_HALF_DEG,
            24.0,
            mono(10.0, 500.0).lh(12.0),
            th.muted_fg.alpha(0.65),
        ))
        .child(label_at(
            "\u{266d}",
            -ARC_HALF_DEG - 6.0,
            -8.0,
            ui(17.0, 500.0).lh(17.0),
            flat_color,
        ))
        .child(label_at(
            "\u{266f}",
            ARC_HALF_DEG + 6.0,
            -8.0,
            ui(17.0, 500.0).lh(17.0),
            sharp_color,
        ));

    // 3. Radial precision needle (only present when there is a reading).
    if let Some(r) = r {
        let deg = cents_to_deg(r.cents);
        let color = if r.live {
            tune_color(r.cents)
        } else {
            th.fg.alpha(0.35)
        };
        let p_in = polar(ARC_CX, ARC_CY, ARC_R - 23.0, deg);
        let p_out = polar(ARC_CX, ARC_CY, ARC_R + 5.5, deg);
        let mut needle = Shape::new();
        if r.live {
            needle = needle.line(p_in, p_out, 7.5, LineCap::Round, color.alpha(0.22));
        }
        needle = needle.line(p_in, p_out, 2.8, LineCap::Round, color);
        stage = stage.child(
            canvas(needle.view_box(ARC_W, ARC_H))
                .key("tuner-needle")
                .absolute(0.0, 0.0)
                .size(ARC_W, ARC_H),
        );
    }

    // 4. Note display nestled cleanly inside the arc dome.
    stage = stage.child(
        row()
            .absolute(0.0, 128.0)
            .w(ARC_W)
            .justify_center()
            .child(note_display(r)),
    );

    stage
}

/// Telemetry strip at the base of the display: cents, verdict, and frequency.
fn readout(r: Option<&Reading>) -> El {
    let th = t();
    let Some(r) = r else {
        return row()
            .key("tuner-readout")
            .h(34.0)
            .px(18.0)
            .items_center()
            .child(
                text("Play a single note")
                    .font(ui(13.0, 400.0))
                    .color(th.muted_fg.alpha(0.65)),
            );
    };
    let cents = if r.cents.abs() < 0.05 {
        "0.0 \u{00a2}".to_owned()
    } else {
        format!("{:+.1} \u{00a2}", r.cents)
    };
    let in_tune = r.cents.abs() <= IN_TUNE_CENTS;
    let verdict = if in_tune {
        "In tune"
    } else if r.cents < 0.0 {
        "Flat \u{2014} tune up"
    } else {
        "Sharp \u{2014} tune down"
    };
    let ink = if r.live { 1.0 } else { 0.45 };
    let accent = tune_color(r.cents);

    row()
        .key("tuner-readout")
        .h(34.0)
        .px(18.0)
        .items_center()
        .gap(16.0)
        .radius(R_MD)
        .fill(if in_tune && r.live {
            th.play.alpha(0.08)
        } else {
            th.surface1.alpha(0.55)
        })
        .border(
            1.0,
            if in_tune && r.live {
                th.play.alpha(0.28)
            } else {
                th.white.alpha(0.06)
            },
        )
        .child(
            text(cents)
                .font(mono(15.0, 600.0))
                .color(accent.alpha(ink))
                .w(84.0)
                .align(Align::End),
        )
        .child(el().w(1.0).h(14.0).fill(th.white.alpha(0.10)))
        .child(
            text(verdict)
                .font(ui(13.0, 500.0))
                .color(if in_tune && r.live {
                    th.play
                } else {
                    th.fg.alpha(0.88 * ink)
                })
                .w(152.0)
                .align(Align::Center),
        )
        .child(el().w(1.0).h(14.0).fill(th.white.alpha(0.10)))
        .child(
            text(format!("{:.2} Hz", r.hz))
                .font(mono(13.0, 400.0))
                .color(th.muted_fg.alpha(ink))
                .w(84.0),
        )
}

/// The recessed OLED-like instrument display housing the arc gauge, note lockup, and telemetry.
fn display_bezel(r: Option<&Reading>) -> El {
    let th = t();
    let screen_bg = oklch(0.142, 0.005, 65.0);
    let glow_color = match r {
        Some(r) if r.live => tune_color(r.cents).alpha(if r.cents.abs() <= IN_TUNE_CENTS {
            0.14
        } else {
            0.09
        }),
        Some(_) => th.fg.alpha(0.03),
        None => th.surface3.alpha(0.14),
    };

    col()
        .w_full()
        .pt(14.0)
        .pb(22.0)
        .px(20.0)
        .items_center()
        .gap(10.0)
        .radius(12.0)
        .continuous_corners()
        .fill(screen_bg)
        .radial_gradient(
            [0.5, 0.44],
            [290.0, 175.0],
            [(0.0, glow_color), (1.0, glow_color.alpha(0.0))],
        )
        .border(1.0, th.black.alpha(0.65))
        .box_shadow(Shadow {
            x: 0.0,
            y: 2.0,
            blur: 10.0,
            spread: 0.0,
            color: th.black.alpha(0.55),
            inset: true,
        })
        .box_shadow(Shadow {
            x: 0.0,
            y: 1.0,
            blur: 0.0,
            spread: 0.0,
            color: th.white.alpha(0.04),
            inset: false,
        })
        .child(arc_meter(r))
        .child(readout(r))
}

/// The six strings of a guitar in standard tuning; the string being played lights up in its
/// tuning color with a gauge-scaled wire indicator.
fn strings(s: &App) -> El {
    let th = t();
    let live = s.tuner.reading.filter(|r| r.live);
    let mut strip = row().key("tuner-strings").w_full().gap(8.0).items_center();

    for (i, n) in GUITAR.iter().enumerate() {
        let (name, octave) = note_name(*n);
        let hz = note_hz(*n, s.tuner.a4);
        let on = live.is_some_and(|r| r.note == *n);
        let accent = live
            .filter(|r| r.note == *n)
            .map_or(th.play, |r| tune_color(r.cents));

        let mut tile = col()
            .key(format!("tuner-string-{}", 6 - i))
            .grow(1.0)
            .min_w(0.0)
            .pt(9.0)
            .pb(0.0)
            .px(10.0)
            .gap(4.0)
            .radius(R_LG)
            .continuous_corners()
            .fill(if on {
                accent.alpha(0.11)
            } else {
                th.surface0.alpha(0.75)
            })
            .border(1.0, if on { accent.alpha(0.55) } else { th.border })
            .help(format!("String {} \u{00b7} {hz:.2} Hz", 6 - i))
            .child(
                row()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .child(
                        text(format!("{}", 6 - i))
                            .font(mono(10.0, 500.0).lh(12.0))
                            .color(if on { accent } else { th.muted_fg.alpha(0.7) }),
                    )
                    .child(el().size(5.0, 5.0).radius(2.5).fill(if on {
                        accent
                    } else {
                        th.surface3
                    })),
            )
            .child(
                col()
                    .w_full()
                    .items_center()
                    .gap(1.0)
                    .pb(7.0)
                    .child(
                        text(format!("{name}{octave}"))
                            .font(mono(15.0, 600.0).lh(18.0))
                            .color(if on { accent } else { th.fg }),
                    )
                    .child(
                        text(format!("{hz:.1}"))
                            .font(mono(10.0, 400.0).lh(12.0))
                            .color(if on {
                                accent.alpha(0.75)
                            } else {
                                th.muted_fg.alpha(0.65)
                            }),
                    ),
            )
            .child(
                // Tactile string-wire accent bar (thicker for low strings, finer for high).
                row().w_full().pb(5.0).items_center().child(
                    el().w_full()
                        .h(STRING_GAUGE[i])
                        .radius(STRING_GAUGE[i] * 0.5)
                        .fill(if on {
                            accent.alpha(0.85)
                        } else {
                            th.surface3.alpha(0.85)
                        }),
                ),
            );

        if on {
            tile = tile.box_shadow(Shadow {
                x: 0.0,
                y: 0.0,
                blur: 14.0,
                spread: 0.0,
                color: accent.alpha(0.18),
                inset: false,
            });
        } else {
            tile = tile.box_shadow(Shadow {
                x: 0.0,
                y: 1.0,
                blur: 0.0,
                spread: 0.0,
                color: th.white.alpha(0.03),
                inset: true,
            });
        }
        strip = strip.child(tile);
    }

    col()
        .w_full()
        .gap(10.0)
        .child(
            row()
                .w_full()
                .items_center()
                .justify_between()
                .child(
                    text("Guitar \u{00b7} standard tuning")
                        .font(daw_label(10.0))
                        .text_case(rune::TextCase::Uppercase)
                        .color(th.muted_fg),
                )
                .child(
                    text("Hz")
                        .font(mono(10.0, 400.0))
                        .color(th.muted_fg.alpha(0.55)),
                ),
        )
        .child(strip)
}

/// Integrated footer strip: segmented LED input level meter on the left, device status on the right.
fn status_bar(s: &App) -> El {
    let th = t();
    let io = &s.svc.audio_io;
    let channel = format!("In {}", s.tuner.channel + 1);
    let (dot_color, line) = match (&s.svc.driver, &io.info, &io.error) {
        (Driver::Offline { .. }, _, _) => (
            th.muted_fg.alpha(0.45),
            "Audio is off in this run.".to_owned(),
        ),
        (_, Some(i), _) if s.tuner.channel >= i.channels as usize => {
            (th.warn, format!("{} has no {channel}.", i.device_name))
        }
        (_, Some(i), _) => (th.play, format!("{} \u{00b7} {channel}", i.device_name)),
        (_, None, Some(e)) => (th.rec, format!("Could not open the input: {e}")),
        (_, None, None) => (th.warn, "Opening the input\u{2026}".to_owned()),
    };

    let db = 20.0 * s.tuner.rms.max(1e-6).log10();
    let frac = ((db + 60.0) / 60.0).clamp(0.0, 1.0);
    let segments: usize = 20;
    let lit = (frac * segments as f32).round() as usize;

    let mut meter = row()
        .key("tuner-level")
        .role("meter")
        .label(format!("Input level {db:.0} dBFS"))
        .items_center()
        .gap(2.5)
        .px(6.0)
        .py(4.0)
        .radius(R_SM)
        .fill(th.surface0)
        .border(1.0, th.black.alpha(0.45));

    for i in 0..segments {
        let on = i < lit;
        let seg_color = if i >= segments - 2 {
            th.rec
        } else if i >= segments - 6 {
            th.warn
        } else {
            th.play
        };
        meter = meter.child(el().w(4.5).h(10.0).radius(1.5).fill(if on {
            seg_color
        } else {
            th.surface3.alpha(0.45)
        }));
    }

    row()
        .key("tuner-status")
        .w_full()
        .pt(14.0)
        .border_sides([1.0, 0.0, 0.0, 0.0], th.hairline_strong)
        .items_center()
        .justify_between()
        .gap(16.0)
        .child(
            row()
                .items_center()
                .gap(10.0)
                .child(
                    text("Input")
                        .font(daw_label(9.5))
                        .text_case(rune::TextCase::Uppercase)
                        .color(th.muted_fg),
                )
                .child(meter),
        )
        .child(
            row()
                .items_center()
                .gap(8.0)
                .child(el().size(6.0, 6.0).radius(3.0).fill(dot_color))
                .child(text(line).font(ui(12.0, 400.0)).color(th.muted_fg)),
        )
}

/// `TunerView`.
pub fn view(s: &App, avail_h: f32) -> El {
    let th = t();
    let compact_h = avail_h < 680.0;
    let r = s.tuner.reading;
    let actions = row()
        .items_center()
        .gap(12.0)
        .child(channel_picker(s))
        .child(el().w(1.0).h(18.0).fill(th.border))
        .child(reference_stepper(s));

    let chassis = col()
        .key("tuner-card")
        .w_full()
        .max_w(660.0)
        .gap(if compact_h { 12.0 } else { 20.0 })
        .padding(if compact_h { 16.0 } else { 22.0 })
        .radius(16.0)
        .continuous_corners()
        .fill(th.surface1)
        .gradient(th.surface2.alpha(0.35), th.surface1)
        .border(1.0, th.border)
        .box_shadow(Shadow {
            x: 0.0,
            y: 12.0,
            blur: 32.0,
            spread: 0.0,
            color: th.black.alpha(0.42),
            inset: false,
        })
        .box_shadow(Shadow {
            x: 0.0,
            y: 1.0,
            blur: 0.0,
            spread: 0.0,
            color: th.white.alpha(0.05),
            inset: true,
        })
        .child(display_bezel(r.as_ref()))
        .child(strings(s))
        .child(status_bar(s));

    col()
        .key("tuner-view")
        .w_full()
        .h_full()
        .fill(th.surface0)
        .child(view_header(
            &icons::TUNING_FORK,
            "Tuner",
            "Play one string at a time on the input your instrument is plugged into.",
            Some(actions),
            None,
            if compact_h {
                [24.0, 12.0, 10.0]
            } else {
                [32.0, 20.0, 16.0]
            },
        ))
        .child(
            col()
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .child(
                    col()
                        .w_full()
                        .min_h(0.0)
                        .grow(1.0)
                        .px(if compact_h { 20.0 } else { 32.0 })
                        .py(if compact_h { 12.0 } else { 28.0 })
                        .center()
                        .child(chassis),
                )
                .scroll(rune::ScrollSpec {
                    stick_bottom: false,
                }),
        )
}
