//! Step Sequencer: header (step size, readout, pad-order toggle, Active-only filter, loop /
//! gesture hint, Clear), row labels, the step grid drawn as one shape (beat shading,
//! selected-row tint, cells with velocity as alpha, bar lines), the playhead (a live offset:
//! playback never re-runs the view), keyboard focus ring, pointer gestures (paint / erase,
//! Alt-drag velocity), wheel velocity nudge, and keyboard navigation.

use mdaw_model::beat_helpers::{
    LoopMismatchInput, STEP_GRIDS, StepCell, StepGrid, StepRegion, adjust_velocity,
    build_step_matrix, describe_loop_mismatch, describe_step, needs_toggle, nudge_velocity,
    pad_color, pad_label, pad_name, paint_mode_for, step_beats_for, step_count, steps_per_beat,
};
use mdaw_model::types::{LoopMarkers, PAD_COUNT};
use rune::{Color, Cx, El, Key, KeyEvent, Phase, Shape, Tx, canvas, col, el, row, spacer, text};

use crate::app::{App, StepDrag};
use crate::icons;
use crate::theme::{R_SM, css_color, mono, t, ui};
use crate::ui::widgets::{Button, Segmented, Size, Variant};

pub const LABEL_W: f32 = 132.0;
pub const MIN_CELL_W: f32 = 18.0;
pub const MIN_ROW_H: f32 = 14.0;
pub const TOUCH_MIN_CELL_W: f32 = 28.0;
pub const TOUCH_MIN_ROW_H: f32 = 26.0;
pub const MAX_ROW_H: f32 = 32.0;

/// The grid geometry for a viewport `[w, h]` showing `rows` pad rows with explicit minimums.
pub fn geometry_for_rows_min(
    box_size: [f32; 2],
    steps: usize,
    rows: usize,
    min_cell_w: f32,
    min_row_h: f32,
) -> (f32, f32) {
    let rows = rows.max(1) as f32;
    let row_h = if box_size[1] > 0.0 {
        (box_size[1] / rows).floor().clamp(min_row_h, MAX_ROW_H)
    } else {
        min_row_h
    };
    let cell_w = if box_size[0] > 0.0 {
        min_cell_w.max((box_size[0] / steps as f32).floor())
    } else {
        min_cell_w
    };
    (cell_w, row_h)
}

/// The grid geometry for a viewport `[w, h]` showing `rows` pad rows.
pub fn geometry_for_rows(box_size: [f32; 2], steps: usize, rows: usize) -> (f32, f32) {
    geometry_for_rows_min(box_size, steps, rows, MIN_CELL_W, MIN_ROW_H)
}

/// The grid geometry for a viewport `[w, h]` showing all `PAD_COUNT` pads.
pub fn geometry(box_size: [f32; 2], steps: usize) -> (f32, f32) {
    geometry_for_rows(box_size, steps, PAD_COUNT)
}

/// The step matrix of the active pattern (`buildStepMatrix`).
pub fn matrix(s: &App) -> (Vec<f32>, usize, f64) {
    let doc = s.svc.engine.doc();
    let sb = step_beats_for(s.beat.grid);
    let bars = doc.get_loop_settings().bars as f64;
    let steps = step_count(bars, sb);
    let start = s.pattern_start();
    let region = s
        .active_track()
        .and_then(|id| doc.get_pattern_region(&id).cloned());
    let m = build_step_matrix(region.as_ref().map(StepRegion::from), start, sb, steps);
    (m, steps, sb)
}

/// Pads displayed in the step grid, in top-to-bottom visual row order.
pub fn visible_pads(s: &App, m: &[f32], steps: usize) -> Vec<usize> {
    let selected = s.selected_pad();
    let order: Vec<usize> = if s.beat.steps_a1_first {
        (0..PAD_COUNT).collect()
    } else {
        (0..PAD_COUNT).rev().collect()
    };
    if !s.beat.steps_active_only {
        return order;
    }
    order
        .into_iter()
        .filter(|&pad| {
            pad == selected
                || (0..steps).any(|st| m.get(pad * steps + st).copied().unwrap_or(0.0) > 0.0)
        })
        .collect()
}

/// Map a canvas point `(x, y)` to a `StepCell` using the current visual `pads` order.
fn cell_at_visible(
    x: f64,
    y: f64,
    cell_w: f64,
    row_h: f64,
    steps: usize,
    pads: &[usize],
) -> Option<StepCell> {
    if x < 0.0
        || y < 0.0
        || cell_w <= 0.0
        || row_h <= 0.0
        || x.is_nan()
        || y.is_nan()
        || cell_w.is_nan()
        || row_h.is_nan()
    {
        return None;
    }
    let step = (x / cell_w).floor() as usize;
    let row = (y / row_h).floor() as usize;
    if step >= steps {
        return None;
    }
    let &pad = pads.get(row)?;
    Some(StepCell { pad, step })
}

fn rounded_rect(x: f32, y: f32, w: f32, h: f32, r: f32) -> Vec<[f32; 2]> {
    let r = r.min(w / 2.0).min(h / 2.0).max(0.0);
    if r < 0.5 {
        return vec![[x, y], [x + w, y], [x + w, y + h], [x, y + h]];
    }
    let mut pts = Vec::with_capacity(16);
    let corners = [
        (x + w - r, y + r, -90.0f32),
        (x + w - r, y + h - r, 0.0),
        (x + r, y + h - r, 90.0),
        (x + r, y + r, 180.0),
    ];
    for (cx, cy, a0) in corners {
        for i in 0..=3 {
            let a = (a0 + 30.0 * i as f32).to_radians();
            pts.push([cx + r * a.cos(), cy + r * a.sin()]);
        }
    }
    pts
}

fn grid_shape(
    s: &App,
    m: &[f32],
    pads: &[usize],
    steps: usize,
    sb: f64,
    cell_w: f32,
    row_h: f32,
) -> Shape {
    let th = t();
    let kit = s.kit();
    let per_beat = steps_per_beat(sb);
    let per_bar = per_beat * 4;
    let grid_w = cell_w * steps as f32;
    let grid_h = row_h * pads.len() as f32;
    let rect =
        |x: f32, y: f32, w: f32, h: f32| vec![[x, y], [x + w, y], [x + w, y + h], [x, y + h]];
    let mut shape = Shape::new();
    let mut st = 0;
    while st < steps {
        let c = if (st / per_beat).is_multiple_of(2) {
            th.surface0
        } else {
            th.surface1
        };
        shape = shape.fill(
            rect(st as f32 * cell_w, 0.0, per_beat as f32 * cell_w, grid_h),
            c,
        );
        st += per_beat;
    }
    if let Some(sel_row) = pads.iter().position(|&p| p == s.selected_pad()) {
        shape = shape.fill(
            rect(0.0, sel_row as f32 * row_h, grid_w, row_h),
            th.white.alpha(0.045),
        );
    }
    let inset = if cell_w >= 24.0 { 2.0 } else { 1.5 };
    let radius = (cell_w / 6.0).min(3.0);
    for (row_idx, &pad) in pads.iter().enumerate() {
        let y = row_idx as f32 * row_h;
        let color = css_color(&pad_color(kit.pads.get(pad), pad), th.primary);
        for step in 0..steps {
            let v = m[pad * steps + step];
            let x = step as f32 * cell_w;
            let fill: Color = if v > 0.0 {
                color.alpha(0.3 + 0.7 * v)
            } else if step % per_beat == 0 {
                th.surface3
            } else {
                th.surface2
            };
            shape = shape.fill(
                rounded_rect(
                    x + inset,
                    y + inset,
                    cell_w - inset * 2.0,
                    row_h - inset * 2.0,
                    radius,
                ),
                fill,
            );
        }
    }
    let mut b = per_bar;
    while b < steps {
        shape = shape.fill(
            rect(b as f32 * cell_w - 0.5, 0.0, 1.0, grid_h),
            th.white.alpha(0.16),
        );
        b += per_bar;
    }
    shape
}

fn row_label(s: &App, pad: usize, h: f32) -> El {
    let th = t();
    let kit = s.kit();
    let settings = kit.pads.get(pad);
    let color = css_color(&pad_color(settings, pad), th.primary);
    let name = pad_name(settings);
    let selected = pad == s.selected_pad();
    let has_sample = settings.is_some_and(|x| x.sample.is_some());
    let r = row()
        .key(format!("row-label-{pad}"))
        .role("button")
        .label(format!("Select pad {}", pad_label(pad)))
        .checked(selected)
        .h(h)
        .w_full()
        .items_center()
        .gap(6.0)
        .px(8.0)
        .child(
            el().w(3.0)
                .h((h * 0.6).min(12.0))
                .radius(1.5)
                .fill(color.alpha(if has_sample { 1.0 } else { 0.35 })),
        )
        .child(
            text(pad_label(pad))
                .font(mono(11.0, 400.0))
                .color(th.muted_fg)
                .w(18.0),
        )
        .child(
            text(if name.is_empty() {
                "—".to_owned()
            } else {
                name.clone()
            })
            .font(ui(11.0, if selected { 600.0 } else { 400.0 }).lh(11.0))
            .color(if selected {
                th.fg
            } else if name.is_empty() {
                th.muted_fg
            } else {
                th.fg.alpha(0.8)
            })
            .truncate()
            .min_w(0.0),
        )
        .on_press(move |s: &mut App| s.select_pad(pad));
    if selected {
        r.fill(th.surface3)
    } else {
        r.hover(th.surface2)
    }
}

pub fn view(s: &App, cx: &mut Cx<App>) -> El {
    let th = t();
    let touch = crate::ui::is_touch();
    let doc = s.svc.engine.doc();
    let bars = doc.get_loop_settings().bars;
    let (m, steps, sb) = matrix(s);
    let pads = visible_pads(s, &m, steps);
    let body_h = cx
        .layout_size("steps-body")
        .map_or(0.0, |sz| (sz[1] - 1.0).max(0.0));
    let box_w = cx.layout_size("steps-box").map_or(0.0, |sz| sz[0]);
    let (min_cw, min_rh) = if touch {
        (TOUCH_MIN_CELL_W, TOUCH_MIN_ROW_H)
    } else {
        (MIN_CELL_W, MIN_ROW_H)
    };
    let (cell_w, row_h) = geometry_for_rows_min([box_w, body_h], steps, pads.len(), min_cw, min_rh);
    s.steps_geometry.set((cell_w, row_h));
    let grid_w = cell_w * steps as f32;
    let grid_h = row_h * pads.len() as f32;
    let content_h = grid_h.max(body_h);
    let width = cx.layout_size("step-sequencer").map_or(1400.0, |w| w[0]);

    // Header
    let grid_sel = Segmented::new(
        "Step size",
        s.beat.grid,
        STEP_GRIDS
            .iter()
            .map(|g| (*g, g.label().to_owned()))
            .collect(),
    )
    .height(24.0)
    .key("step-size")
    .build(|s: &mut App, g: StepGrid| s.set_grid(g));

    let a1_first = s.beat.steps_a1_first;
    let order_btn = row()
        .key("steps-order")
        .role("button")
        .label(if a1_first {
            "Pad order: A1 at top"
        } else {
            "Pad order: B8 at top"
        })
        .help(if a1_first {
            "A1 at top (click for B8 at top)"
        } else {
            "B8 at top (click for A1 at top)"
        })
        .h(24.0)
        .px(7.0)
        .center()
        .radius(R_SM)
        .fill(th.surface0)
        .border(1.0, th.border)
        .hover(th.surface3)
        .child(
            text(if a1_first { "A1↑" } else { "B8↑" })
                .font(mono(11.0, 600.0))
                .color(th.fg),
        )
        .on_press(|s: &mut App| {
            s.beat.steps_a1_first = !s.beat.steps_a1_first;
        });

    let active_only = s.beat.steps_active_only;
    let active_btn = row()
        .key("steps-active-only")
        .role("button")
        .label("Active only")
        .checked(active_only)
        .help(if active_only {
            "Showing only pads with steps (plus selected pad)"
        } else {
            "Filter to pads with steps (plus selected pad)"
        })
        .h(24.0)
        .px(8.0)
        .center()
        .radius(R_SM)
        .fill(if active_only {
            th.primary.alpha(0.18)
        } else {
            th.surface0
        })
        .border(
            1.0,
            if active_only {
                th.primary.alpha(0.5)
            } else {
                th.border
            },
        )
        .hover(if active_only {
            th.primary.alpha(0.24)
        } else {
            th.surface3
        })
        .child(
            text("Active only")
                .font(ui(11.0, 600.0))
                .color(if active_only { th.primary } else { th.muted_fg }),
        )
        .on_press(|s: &mut App| {
            s.beat.steps_active_only = !s.beat.steps_active_only;
        });

    let playing = s.playing();
    let active_loop: Option<LoopMarkers> =
        if doc.is_loop_recording() || s.svc.engine.is_pattern_playback() {
            s.svc.engine.get_active_loop_range()
        } else {
            doc.get_loop_markers()
        };
    let loop_enabled = if doc.is_loop_recording() || s.svc.engine.is_pattern_playback() {
        active_loop.is_some()
    } else {
        doc.is_loop_enabled()
    };
    let hint = describe_loop_mismatch(&LoopMismatchInput {
        r#loop: active_loop,
        loop_enabled,
        playing,
        pattern_start_beat: s.pattern_start(),
        bars: bars as f64,
    });
    let has_notes = m.iter().any(|v| *v > 0.0)
        || s.active_track()
            .and_then(|id| doc.get_pattern_region(&id).map(|r| !r.notes.is_empty()))
            .unwrap_or(false);
    let readout = if active_only {
        format!(
            "{steps} steps · {bars} bar{} · {}/{PAD_COUNT} pads",
            if bars == 1 { "" } else { "s" },
            pads.len()
        )
    } else {
        format!(
            "{steps} steps · {bars} bar{}",
            if bars == 1 { "" } else { "s" }
        )
    };
    let vel_mode = s.beat.vel_mode;
    let vel_btn = row()
        .key("steps-vel-mode")
        .role("button")
        .label("Velocity drag mode")
        .checked(vel_mode)
        .help(if vel_mode {
            "Velocity mode on: drag vertically on active steps to adjust velocity"
        } else {
            "Toggle velocity drag mode (drag vertically on active steps without Alt)"
        })
        .h(if touch { 28.0 } else { 24.0 })
        .px(8.0)
        .center()
        .radius(R_SM)
        .fill(if vel_mode {
            th.primary.alpha(0.18)
        } else {
            th.surface0
        })
        .border(
            1.0,
            if vel_mode {
                th.primary.alpha(0.5)
            } else {
                th.border
            },
        )
        .hover(if vel_mode {
            th.primary.alpha(0.24)
        } else {
            th.surface3
        })
        .child(text("Vel").font(ui(11.0, 600.0)).color(if vel_mode {
            th.primary
        } else {
            th.muted_fg
        }))
        .on_press(|s: &mut App| {
            s.beat.vel_mode = !s.beat.vel_mode;
        });

    let mut header = row()
        .key("steps-header")
        .h(if touch { 36.0 } else { 32.0 })
        .w_full()
        .items_center()
        .gap(if touch { 6.0 } else { 10.0 })
        .px(12.0)
        .child(text("Steps").font(ui(12.0, 600.0)).color(th.fg))
        .child(grid_sel)
        .child(order_btn)
        .child(active_btn)
        .child(vel_btn)
        .child(text(readout).font(mono(11.0, 400.0)).color(th.muted_fg))
        .child(spacer());
    if let Some(h) = hint {
        header = header.child(
            row()
                .key("loop-hint")
                .min_w(0.0)
                .items_center()
                .gap(6.0)
                .child(
                    text(h)
                        .font(ui(11.0, 400.0))
                        .color(th.warn)
                        .truncate()
                        .min_w(0.0)
                        .help("The transport loops a different range than this grid shows"),
                )
                .child(
                    Button::new(Variant::Outline, Size::Xs)
                        .icon(&icons::REPEAT)
                        .label("Loop pattern")
                        .tip("Loop exactly this pattern", None)
                        .key("loop-pattern")
                        .build(|s: &mut App, _| s.loop_pattern()),
                ),
        );
    } else if width >= 960.0 && !touch {
        let alt = if cfg!(target_os = "macos") {
            "Option"
        } else {
            "Alt"
        };
        header = header.child(
            text(format!(
                "Click to toggle, drag to paint, {alt}-drag or scroll for velocity"
            ))
            .key("steps-hint")
            .font(ui(11.0, 400.0))
            .color(th.muted_fg)
            .truncate()
            .min_w(0.0),
        );
    }
    header = header.child(
        Button::new(Variant::Ghost, Size::Xs)
            .icon(&icons::TRASH_2)
            .label("Clear")
            .tip("Clear the whole pattern", Some("⇧⌫"))
            .disabled(!has_notes)
            .key("clear-pattern")
            .build(|s: &mut App, _| s.clear_pattern()),
    );

    // Labels
    let mut labels = col()
        .w(LABEL_W)
        .h(content_h)
        .fill(th.surface1)
        .border_sides([0.0, 1.0, 0.0, 0.0], th.border);
    for &pad in &pads {
        labels = labels.child(row_label(s, pad, row_h));
    }

    // Grid
    let focus = StepCell {
        pad: s.beat.step_focus.pad,
        step: s.beat.step_focus.step.min(steps.saturating_sub(1)),
    };
    let focus_row = pads.iter().position(|&p| p == focus.pad);
    let ring = el()
        .key("step-focus")
        .absolute(
            focus.step as f32 * cell_w,
            focus_row.unwrap_or(0) as f32 * row_h,
        )
        .size(cell_w, row_h)
        .radius(4.0)
        .border(2.0, th.primary)
        .opacity(if s.beat.step_kb_focus && focus_row.is_some() {
            1.0
        } else {
            0.0
        });
    let playhead = el()
        .key("playhead")
        .absolute(0.0, 0.0)
        .size(cell_w, grid_h)
        .live_offset(&s.live.playhead_px)
        .live_opacity(&s.live.playhead_on)
        .fill(th.fg.alpha(0.07))
        .child(el().absolute(0.0, 0.0).size(2.0, grid_h).fill(th.play));
    let canvas_el = canvas(grid_shape(s, &m, &pads, steps, sb, cell_w, row_h))
        .key("step-grid")
        .role("grid")
        .label(format!(
            "Pattern grid, {} pads by {steps} steps. Arrow keys move, Space toggles, plus and minus set velocity.",
            pads.len()
        ))
        .absolute(0.0, 0.0)
        .size(grid_w, grid_h)
        .focusable(true)
        .no_focus_ring()
        .cursor(rune::Cursor::Pointer)
        .touch_drags_at_once()
        .on_drag(|s: &mut App, d: &mut rune::Drag, tx: &mut Tx| s.step_drag(d, tx))
        .on_wheel(|s: &mut App, e: rune::WheelEvent, _tx: &mut Tx| s.step_wheel(e))
        .on_key(|s: &mut App, ev: &KeyEvent, tx: &mut Tx| s.step_key(ev, tx));
    let grid = el()
        .size(grid_w, grid_h)
        .child(canvas_el)
        .child(ring)
        .child(playhead);
    let viewport = el()
        .key("steps-box")
        .grow(1.0)
        .min_w(0.0)
        .h(content_h)
        .scroll_x()
        .child(grid);
    // CSS border-t takes a pixel of layout (border-box), Rune's borders don't.
    let body = col()
        .key("steps-body")
        .grow(1.0)
        .min_h(0.0)
        .w_full()
        .pt(1.0)
        .border_sides([1.0, 0.0, 0.0, 0.0], th.border)
        .child(row().w_full().h(content_h).child(labels).child(viewport))
        .scroll(rune::ScrollSpec {
            stick_bottom: false,
        });
    let announce = el()
        .key("step-announce")
        .role("status")
        .label(s.beat.step_announce.clone())
        .live_region(rune::LiveRegion::Polite)
        .size(0.0, 0.0);
    let mut sec = col()
        .key("step-sequencer")
        .role("region")
        .label("Step sequencer")
        .grow(1.0)
        .min_h(0.0)
        .min_w(0.0)
        .child(header)
        .child(body)
        .child(announce);
    if s.loop_recording() && s.count_in() == 0 {
        sec = sec.box_shadow(rune::Shadow {
            x: 0.0,
            y: 2.0,
            blur: 0.0,
            spread: 0.0,
            color: th.rec,
            inset: true,
        });
    }
    sec
}

impl App {
    /// The grid's pointer gesture (`onPointerDown` / `onPointerMove` / `endDrag`).
    pub fn step_drag(&mut self, d: &rune::Drag, tx: &mut Tx) {
        let (m, steps, sb) = matrix(self);
        let pads = visible_pads(self, &m, steps);
        let (cell_w, row_h) = self.steps_geometry.get();
        let cell = cell_at_visible(
            d.x as f64,
            d.y as f64,
            cell_w as f64,
            row_h as f64,
            steps,
            &pads,
        );
        match d.phase {
            Phase::Down => {
                let Some(cell) = cell else { return };
                self.end_step_drag();
                self.beat.step_kb_focus = false;
                self.beat.step_focus = cell;
                let v = m[cell.pad * steps + cell.step] as f64;
                if cell.pad != self.selected_pad() {
                    self.select_pad(cell.pad);
                }
                if tx.mods().alt || self.beat.vel_mode {
                    if v > 0.0 {
                        self.beat.step_drag = Some(StepDrag::Velocity {
                            pad: cell.pad,
                            step: cell.step,
                            start_y: d.y,
                            start_vel: v,
                            last: v,
                            grouped: false,
                        });
                    }
                    return;
                }
                self.beat.step_drag = Some(StepDrag::Paint {
                    mode: paint_mode_for(v),
                    visited: Vec::new(),
                    grouped: false,
                });
                self.paint_cell(cell.pad, cell.step, &m, steps, sb);
            }
            Phase::Move => match self.beat.step_drag.clone() {
                Some(StepDrag::Velocity {
                    pad,
                    step,
                    start_y,
                    start_vel,
                    last,
                    grouped,
                }) => {
                    let next = adjust_velocity(start_vel, (start_y - d.y) as f64, 120.0);
                    if next != last {
                        if !grouped {
                            self.begin_step_gesture("Step velocity");
                        }
                        self.beat.step_drag = Some(StepDrag::Velocity {
                            pad,
                            step,
                            start_y,
                            start_vel,
                            last: next,
                            grouped: true,
                        });
                        self.set_step_velocity(pad, step, sb, next);
                    }
                }
                Some(StepDrag::Paint { .. }) => {
                    if let Some(c) = cell {
                        self.paint_cell(c.pad, c.step, &m, steps, sb);
                    }
                }
                None => {}
            },
            Phase::Up => self.end_step_drag(),
        }
    }

    /// `endDrag`: closes the gesture's undo step if one was opened.
    pub fn end_step_drag(&mut self) {
        let grouped = match self.beat.step_drag.take() {
            Some(StepDrag::Paint { grouped, .. }) | Some(StepDrag::Velocity { grouped, .. }) => {
                grouped
            }
            None => false,
        };
        if grouped {
            self.end_step_gesture();
        }
    }

    /// `paint`: each cell once per drag, toggled only when it needs it; the undo step opens on
    /// the first toggle.
    fn paint_cell(&mut self, pad: usize, step: usize, m: &[f32], steps: usize, sb: f64) {
        let key = pad * steps + step;
        let Some(StepDrag::Paint {
            mode,
            visited,
            grouped,
        }) = &mut self.beat.step_drag
        else {
            return;
        };
        if visited.contains(&key) {
            return;
        }
        visited.push(key);
        if !needs_toggle(*mode, m.get(key).copied().unwrap_or(0.0) as f64) {
            return;
        }
        let label = if *mode == mdaw_model::beat_helpers::PaintMode::Draw {
            "Paint steps"
        } else {
            "Erase steps"
        };
        let first = !*grouped;
        *grouped = true;
        if first {
            // begin_step_gesture ends any previous gesture: keep this drag's state.
            let drag = self.beat.step_drag.take();
            self.begin_step_gesture(label);
            self.beat.step_drag = drag;
        }
        self.toggle_step(pad, step, sb);
    }

    /// The wheel over a filled cell, vertical only: ±0.05 as one burst-grouped undo step.
    pub fn step_wheel(&mut self, e: rune::WheelEvent) -> bool {
        let (m, steps, sb) = matrix(self);
        let pads = visible_pads(self, &m, steps);
        let (cell_w, row_h) = self.steps_geometry.get();
        let Some(cell) = cell_at_visible(
            e.x as f64,
            e.y as f64,
            cell_w as f64,
            row_h as f64,
            steps,
            &pads,
        ) else {
            return false;
        };
        let v = m[cell.pad * steps + cell.step] as f64;
        if v <= 0.0 || e.dy.abs() < e.dx.abs() {
            return false;
        }
        let next = adjust_velocity(v, if e.dy > 0.0 { 6.0 } else { -6.0 }, 120.0);
        if next != v {
            self.nudge_step_velocity(cell.pad, cell.step, sb, next);
        }
        true
    }

    /// The grid's keys, walking the visible rows in screen order.
    pub fn step_key(&mut self, ev: &KeyEvent, tx: &mut Tx) -> bool {
        // A grid the pointer clicked leaves Space to the transport (`keys::pointer_focus_key`);
        // once the keyboard moves in it (its ring shows), Space toggles the focused step.
        if matches!(&ev.key, Key::Text(t) if t == " ")
            && !self.beat.step_kb_focus
            && !tx.focus_visible()
        {
            return false;
        }
        let (m, steps, sb) = matrix(self);
        let pads = visible_pads(self, &m, steps);
        if pads.is_empty() || steps == 0 {
            return false;
        }
        let last_step = steps - 1;
        let per_beat = steps_per_beat(sb).max(1) as i64;
        let cur_step = self.beat.step_focus.step.min(last_step);
        let cur_row = pads
            .iter()
            .position(|&p| p == self.beat.step_focus.pad)
            .unwrap_or(0);
        let cur_pad = pads[cur_row];
        let m_mod = ev.mods.logo || ev.mods.ctrl || ev.mods.cmd;
        let alt = ev.mods.alt;
        let shift = ev.mods.shift;

        enum Action {
            Move(StepCell),
            Toggle,
            Velocity(f64),
        }

        let action = match &ev.key {
            Key::Right if !alt && !m_mod => {
                let s = cur_step as i64;
                let next = if shift {
                    (s.div_euclid(per_beat) + 1) * per_beat
                } else {
                    s + 1
                };
                Some(Action::Move(StepCell {
                    pad: cur_pad,
                    step: next.clamp(0, last_step as i64) as usize,
                }))
            }
            Key::Left if !alt && !m_mod => {
                let s = cur_step as i64;
                let ceil = (s + per_beat - 1).div_euclid(per_beat);
                let next = if shift { (ceil - 1) * per_beat } else { s - 1 };
                Some(Action::Move(StepCell {
                    pad: cur_pad,
                    step: next.clamp(0, last_step as i64) as usize,
                }))
            }
            Key::Up if !alt && !m_mod => {
                let delta = if shift { 4 } else { 1 };
                let next_row = cur_row.saturating_sub(delta);
                Some(Action::Move(StepCell {
                    pad: pads[next_row],
                    step: cur_step,
                }))
            }
            Key::Down if !alt && !m_mod => {
                let delta = if shift { 4 } else { 1 };
                let next_row = (cur_row + delta).min(pads.len() - 1);
                Some(Action::Move(StepCell {
                    pad: pads[next_row],
                    step: cur_step,
                }))
            }
            Key::Home => Some(Action::Move(StepCell {
                pad: if m_mod { pads[0] } else { cur_pad },
                step: 0,
            })),
            Key::End => Some(Action::Move(StepCell {
                pad: if m_mod {
                    *pads.last().unwrap_or(&cur_pad)
                } else {
                    cur_pad
                },
                step: last_step,
            })),
            Key::Enter if !alt && !m_mod && !shift => Some(Action::Toggle),
            Key::Text(t) if t == " " && !alt && !m_mod && !shift => Some(Action::Toggle),
            Key::Text(t) if matches!(t.as_str(), "+" | "=" | "]") && !alt && !m_mod => Some(
                Action::Velocity(mdaw_model::beat_helpers::VELOCITY_KEY_STEP),
            ),
            Key::Text(t) if matches!(t.as_str(), "-" | "_" | "[") && !alt && !m_mod => Some(
                Action::Velocity(-mdaw_model::beat_helpers::VELOCITY_KEY_STEP),
            ),
            _ => None,
        };
        let Some(action) = action else {
            return false;
        };
        self.beat.step_kb_focus = true;
        match action {
            Action::Move(c) => {
                self.beat.step_focus = c;
                if c.pad != self.selected_pad() {
                    self.select_pad(c.pad);
                }
            }
            Action::Toggle => {
                if !tx.key_repeat() {
                    self.toggle_step(cur_pad, cur_step, sb);
                }
            }
            Action::Velocity(delta) => {
                let v = m[cur_pad * steps + cur_step] as f64;
                if v > 0.0 {
                    let next = nudge_velocity(v, delta);
                    if next != v {
                        self.nudge_step_velocity(cur_pad, cur_step, sb, next);
                    }
                }
            }
        }
        // Announce the focused cell with its result.
        let (m2, steps2, _) = matrix(self);
        let c = StepCell {
            pad: self.beat.step_focus.pad,
            step: self.beat.step_focus.step.min(steps2.saturating_sub(1)),
        };
        let kit = self.kit();
        let name = match pad_name(kit.pads.get(c.pad)) {
            n if n.is_empty() => format!("Pad {}", pad_label(c.pad)),
            n => n,
        };
        self.beat.step_announce = describe_step(&name, c.step, m2[c.pad * steps2 + c.step] as f64);
        tx.scroll_into_view("step-focus");
        true
    }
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
    fn visible_pads_defaults_a1_first_and_filters_active_plus_selected() {
        let mut app = App::headless();
        app.start_session();
        let (mut m, steps, _) = matrix(&app);
        assert!(app.beat.steps_a1_first);
        assert!(!app.beat.steps_active_only);
        let all_a1 = visible_pads(&app, &m, steps);
        assert_eq!(all_a1.first(), Some(&0));
        assert_eq!(all_a1.last(), Some(&15));

        app.beat.steps_a1_first = false;
        let all_b8 = visible_pads(&app, &m, steps);
        assert_eq!(all_b8.first(), Some(&15));
        assert_eq!(all_b8.last(), Some(&0));

        // Active only keeps pads with steps + currently selected pad.
        app.beat.steps_a1_first = true;
        app.beat.steps_active_only = true;
        app.select_pad(5);
        m[0] = 0.8;
        m[2 * steps + 4] = 0.7;
        assert_eq!(visible_pads(&app, &m, steps), vec![0, 2, 5]);
    }

    #[test]
    fn header_order_and_active_only_pills_update_grid() {
        let mut rt = beat_rt();
        rt.state.toggle_step(0, 0, 0.25);
        rt.state.toggle_step(2, 4, 0.25);
        rt.state.select_pad(1);
        rt.invalidate();
        for _ in 0..3 {
            rt.frame(1.0 / 60.0);
        }
        // Default A1-first: row-label-0 is above row-label-15.
        let r0 = rt.presented("row-label-0").unwrap().0;
        let r15 = rt.presented("row-label-15").unwrap().0;
        assert!(r0[1] < r15[1], "A1 should be above B8 by default");

        // Toggle order to B8-first and settle layout spring animation.
        click_key(&mut rt, "steps-order");
        for _ in 0..35 {
            rt.frame(1.0 / 60.0);
        }
        assert!(!rt.state.beat.steps_a1_first);
        let r0 = rt.presented("row-label-0").unwrap().0;
        let r15 = rt.presented("row-label-15").unwrap().0;
        assert!(r15[1] < r0[1], "B8 ({r15:?}) should move above A1 ({r0:?})");

        // Toggle back to A1-first and enable Active only.
        click_key(&mut rt, "steps-order");
        click_key(&mut rt, "steps-active-only");
        for _ in 0..35 {
            rt.frame(1.0 / 60.0);
        }
        assert!(rt.state.beat.steps_active_only);
        assert!(rt.presented("row-label-0").is_some());
        assert!(rt.presented("row-label-1").is_some()); // selected pad
        assert!(rt.presented("row-label-2").is_some());
        assert!(rt.presented("row-label-15").is_none());
    }
}
