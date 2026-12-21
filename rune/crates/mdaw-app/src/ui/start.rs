//! Welcome Hub launch screen: brand lockup, primary "New Session" action, quick actions
//! ("From Template…", "Open Project…"), and recent projects card. Clicking the background or
//! pressing any plain key (except Tab, Escape and modifiers) also starts a new session.

use rune::{El, Icon, LineCap, Path, Shape, Tx, canvas, col, el, icon, row, spacer, text};

use crate::app::{App, StartPhase};
use crate::icons;
use crate::icons_views;
use crate::project::ProjectOp;
use crate::theme::{R_LG, R_MD, R_SM, daw_label, display, mono, t, ui};
use crate::views::Dialog;

/// The app mark's glyph (half sine, half square) in a 48-point box.
pub fn mark_glyph(size: f32, width: f32, color: rune::Color) -> El {
    let path = Path::new()
        .move_to([10.0, 25.0])
        .cubic_to([13.0, 12.0], [20.0, 12.0], [24.0, 25.0])
        .line_to([24.0, 33.0])
        .line_to([37.0, 33.0])
        .line_to([37.0, 25.0]);
    let scale = size / 48.0;
    canvas(
        Shape::new()
            .stroke_path(&path, width * scale, LineCap::Round, color)
            .view_box(48.0, 48.0),
    )
    .size(size, size)
}

fn quick_action(
    key: &'static str,
    ic: &'static Icon,
    label: &'static str,
    busy: bool,
    on: fn(&mut App, &mut Tx),
) -> El {
    let th = t();
    let b = row()
        .key(key)
        .role("button")
        .label(label)
        .grow(1.0)
        .min_w(0.0)
        .h(40.0)
        .px(14.0)
        .items_center()
        .justify_center()
        .gap(8.0)
        .radius(R_MD)
        .border(1.0, th.border)
        .fill(th.surface1)
        .child(icon(ic, 15.0).color(if busy {
            th.muted_fg.alpha(0.5)
        } else {
            th.muted_fg
        }))
        .child(
            text(label)
                .font(ui(13.0, 500.0))
                .color(if busy { th.muted_fg } else { th.fg }),
        );
    if busy {
        b.opacity(0.6)
    } else {
        b.hover(th.surface2).on_press(on)
    }
}

fn recent_projects(s: &App, busy: bool) -> El {
    let th = t();
    let mut list = col()
        .w_full()
        .radius(R_LG)
        .border(1.0, th.border)
        .fill(th.surface1)
        .clip_rounded(R_LG);
    for (i, p) in s.project.recent.iter().take(5).enumerate() {
        if i > 0 {
            list = list.child(el().h(1.0).w_full().fill(th.border));
        }
        let path = p.file_path.clone();
        let mut r = row()
            .key(format!("start-recent-{i}"))
            .role("button")
            .label(p.name.clone())
            .help(p.file_path.clone())
            .w_full()
            .h(46.0)
            .px(14.0)
            .items_center()
            .gap(12.0)
            .child(
                row()
                    .size(28.0, 28.0)
                    .center()
                    .radius(R_SM)
                    .fill(th.surface2)
                    .child(icon(&icons::MUSIC, 14.0).color(th.primary)),
            )
            .child(
                col()
                    .grow(1.0)
                    .min_w(0.0)
                    .gap(1.0)
                    .child(
                        text(p.name.clone())
                            .font(ui(13.0, 500.0))
                            .color(th.fg)
                            .truncate(),
                    )
                    .child(
                        text(p.file_path.clone())
                            .font(mono(10.5, 400.0))
                            .color(th.muted_fg)
                            .truncate(),
                    ),
            )
            .child(icon(&icons::CHEVRON_RIGHT, 14.0).color(th.muted_fg.alpha(0.6)));
        if !busy {
            r = r
                .hover(th.surface2)
                .on_press(move |s: &mut App, tx: &mut Tx| {
                    s.start_session();
                    s.request_project_op(ProjectOp::OpenPath(path.clone()), tx);
                });
        }
        list = list.child(r);
    }
    col()
        .key("start-recent")
        .w(440.0)
        .mt(24.0)
        .gap(8.0)
        .child(
            row()
                .px(4.0)
                .items_center()
                .gap(6.0)
                .child(icon(&icons_views::CLOCK, 12.0).color(th.muted_fg))
                .child(
                    text("Recent Projects")
                        .font(daw_label(10.0).tracking(1.0))
                        .text_case(rune::TextCase::Uppercase)
                        .color(th.muted_fg),
                ),
        )
        .child(list)
}

pub fn view(s: &App) -> El {
    let th = t();
    let touch = crate::ui::is_touch();
    let [sa_t, sa_r, _, sa_l] = crate::ui::safe_area();
    let bottom_pad = crate::ui::bottom_inset();
    let busy = s.start != StartPhase::Idle;
    let status = if !busy {
        if s.start_error.is_some() {
            "Error"
        } else {
            "Standby"
        }
    } else {
        "Starting"
    };
    let mark = row()
        .size(48.0, 48.0)
        .center()
        .radius(12.0)
        .fill(th.primary)
        .child(mark_glyph(48.0, 3.25, th.primary_fg));
    let word = row()
        .items_end()
        .gap(12.0)
        .child(
            text("micro")
                .font(display(40.0, 800.0).tracking(-1.2).lh(40.0))
                .color(th.fg),
        )
        .child(
            text("daw")
                .font(display(40.0, 700.0).tracking(-1.2).lh(40.0))
                .color(th.muted_fg),
        );
    let lockup = row()
        .key("start-lockup")
        .h(48.0)
        .items_center()
        .gap(16.0)
        .child(mark)
        .child(word);
    let tagline = text("Sample\u{a0}\u{a0}·\u{a0}\u{a0}Play\u{a0}\u{a0}·\u{a0}\u{a0}Record")
        .font(daw_label(10.5).tracking(10.5 * 0.28))
        .text_case(rune::TextCase::Uppercase)
        .color(th.muted_fg);
    let brand = col().items_center().gap(16.0).child(lockup).child(tagline);
    let kbd = row()
        .h(24.0)
        .min_w(24.0)
        .px(6.0)
        .center()
        .radius(R_SM)
        .border(
            1.0,
            if busy {
                th.border
            } else {
                th.primary.alpha(0.5)
            },
        )
        .fill(if busy {
            rune::Color::TRANSPARENT
        } else {
            th.primary
        })
        .child(text("↵").font(mono(11.0, 500.0)).color(if busy {
            th.muted_fg
        } else {
            th.primary_fg
        }));
    let button = row()
        .key("start-button")
        .role("button")
        .label("New Session")
        .w_full()
        .h(44.0)
        .items_center()
        .gap(10.0)
        .pl(16.0)
        .pr(10.0)
        .radius(R_LG)
        .border(
            1.0,
            if busy {
                th.border
            } else {
                th.primary.alpha(0.6)
            },
        )
        .fill(if busy {
            th.surface2
        } else {
            th.primary.alpha(0.14)
        })
        .child(icon(&icons_views::FILE_PLUS, 16.0).color(if busy {
            th.muted_fg
        } else {
            th.primary
        }))
        .child(
            text(if busy {
                "Starting audio engine…"
            } else {
                "New Session"
            })
            .font(ui(14.0, 600.0))
            .color(if busy { th.muted_fg } else { th.fg }),
        )
        .child(spacer());
    let button = if touch { button } else { button.child(kbd) };
    let button = if busy {
        button
    } else {
        button
            .hover(th.primary.alpha(0.22))
            .on_press(|s: &mut App| s.start_session())
    };
    let quick = row()
        .w_full()
        .gap(10.0)
        .child(quick_action(
            "start-templates",
            &icons_views::LAYOUT_TEMPLATE,
            "From Template…",
            busy,
            |s, _| {
                s.start_session();
                s.open_dialog(Dialog::Templates);
            },
        ))
        .child(quick_action(
            "start-open",
            &icons::FOLDER_OPEN,
            "Open Project…",
            busy,
            |s, tx| {
                s.start_session();
                s.request_project_op(ProjectOp::Open, tx);
            },
        ));
    let mut actions = col()
        .w(440.0)
        .mt(36.0)
        .items_center()
        .gap(10.0)
        .child(button)
        .child(quick);
    if let Some(err) = &s.start_error {
        actions = actions.child(
            text(err.clone())
                .font(ui(12.0, 400.0))
                .color(th.rec)
                .mt(4.0),
        );
    } else if !touch {
        actions = actions.child(
            text("Press Return or any key to jump straight into a new session.")
                .font(ui(11.5, 400.0))
                .color(th.muted_fg.alpha(0.75))
                .mt(4.0),
        );
    }
    let mut content = col()
        .grow(1.0)
        .w_full()
        .center()
        .pb(36.0)
        .child(brand)
        .child(actions);
    if !s.project.recent.is_empty() {
        content = content.child(recent_projects(s, busy));
    }
    let footer_text = |s: &str| {
        text(s.to_owned())
            .font(mono(10.5, 400.0).tracking(10.5 * 0.14))
            .text_case(rune::TextCase::Uppercase)
            .color(th.muted_fg)
    };
    let led = el()
        .size(6.0, 6.0)
        .radius(3.0)
        .fill(if s.start_error.is_some() {
            th.rec
        } else if busy {
            th.primary
        } else {
            th.play
        });
    let footer = row()
        .h(36.0)
        .w_full()
        .items_center()
        .px(20.0)
        .child(footer_text(&format!("v{}", env!("CARGO_PKG_VERSION"))))
        .child(spacer())
        .child(
            row()
                .items_center()
                .gap(8.0)
                .child(led)
                .child(footer_text(&format!("Audio engine · {status}"))),
        );
    let root = col()
        .key("start-screen")
        .w_full()
        .h_full()
        .pt(sa_t)
        .pb(bottom_pad)
        .pl(sa_l)
        .pr(sa_r)
        .fill(th.intro_bg)
        .radial_gradient(
            [0.5, 0.34],
            [420.0, 280.0],
            [(0.0, th.primary.alpha(0.06)), (1.0, th.primary.alpha(0.0))],
        )
        .child(el().h(40.0).w_full().window_drag())
        .child(content)
        .child(footer);
    let root = if let StartPhase::Exiting { .. } = s.start {
        root.opacity(0.0)
    } else {
        root
    };
    if busy {
        root
    } else {
        root.on_background_press(|s: &mut App| s.start_session())
    }
}
