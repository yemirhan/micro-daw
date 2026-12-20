//! Phase 10's dialogs: the unsaved-changes prompt (`project:show-unsaved-dialog`), the load
//! report (a failed open, or the warnings of a migrated / coerced one; Electron only logs them),
//! a failed save, and the one-time Electron import note.
//!
//! The prompt mirrors the native alert Electron shows (`dialog.showMessageBox` as a sheet:
//! macOS's compact alert with the app icon, the bold message, the detail line and the three
//! buttons stacked, Save the default): Rune has no message boxes, so the app draws it.

use mdaw_model::types::UpdateStatus;
use rune::{El, Tx, col, el, icon, row, text};

use crate::app::{App, AppMode};
use crate::icons;
use crate::theme::{R_LG, mono, t, ui};
use crate::ui::p9::kit::{dialog_layer, dialog_panel};
use crate::ui::start::mark_glyph;
use crate::ui::widgets::{Button, Size, Variant};
use crate::updater::DownloadStage;

fn alert_icon() -> El {
    let th = t();
    // The app icon (the top bar's mark, large) with the caution badge NSAlert adds to warnings.
    el().size(64.0, 64.0)
        .child(
            row()
                .size(56.0, 56.0)
                .absolute(4.0, 4.0)
                .center()
                .radius(13.0)
                .fill(th.primary)
                .child(mark_glyph(44.0, 12.0, th.primary_fg)),
        )
        .child(
            row()
                .size(28.0, 28.0)
                .absolute(38.0, 38.0)
                .center()
                .radius(14.0)
                .fill(th.surface1)
                .child(icon(&icons::TRIANGLE_ALERT, 22.0).color(th.warn)),
        )
}

fn stacked(b: El) -> El {
    b.w_full()
}

/// `"<name>" has unsaved changes.` / `Do you want to save before continuing?` with Save /
/// Don't Save / Cancel.
pub fn unsaved(s: &App) -> El {
    let th = t();
    let name = s.project_name();
    let panel = dialog_panel(260.0, 16.0)
        .items_center()
        .gap(0.0)
        .child(alert_icon().mt(4.0))
        .child(
            text(format!("\u{201c}{name}\u{201d} has unsaved changes."))
                .key("unsaved-message")
                .font(ui(13.0, 700.0))
                .color(th.fg)
                .wrap()
                .align(rune::Align::Center)
                .mt(12.0),
        )
        .child(
            text("Do you want to save before continuing?")
                .font(ui(11.0, 400.0))
                .color(th.fg.alpha(0.85))
                .wrap()
                .align(rune::Align::Center)
                .mt(6.0),
        )
        .child(
            col()
                .w_full()
                .gap(8.0)
                .mt(16.0)
                .child(stacked(
                    Button::new(Variant::Primary, Size::Md)
                        .label("Save")
                        .key("unsaved-save")
                        .build(|s: &mut App, tx: &mut Tx| s.answer_unsaved(Some(true), tx)),
                ))
                .child(stacked(
                    Button::new(Variant::Secondary, Size::Md)
                        .label("Don\u{2019}t Save")
                        .key("unsaved-dont-save")
                        .build(|s: &mut App, tx: &mut Tx| s.answer_unsaved(Some(false), tx)),
                ))
                .child(stacked(
                    Button::new(Variant::Secondary, Size::Md)
                        .label("Cancel")
                        .key("unsaved-cancel")
                        .build(|s: &mut App, tx: &mut Tx| s.answer_unsaved(None, tx)),
                )),
        );
    dialog_layer("unsaved", "Unsaved Changes", panel, None, |s: &mut App| {
        // A click outside is Cancel (the sheet has no outside; Escape is Cancel too).
        s.project.force_close = false;
        s.project.unsaved = None;
    })
}

/// The load report / save error.
pub fn report(s: &App) -> Option<El> {
    let th = t();
    let (title, path, error, warnings) = match (&s.project.report, &s.project.write_error) {
        (Some(r), _) => (
            if r.error.is_some() {
                "Couldn\u{2019}t open project"
            } else {
                "Project opened with changes"
            },
            r.path.clone(),
            r.error.clone(),
            r.warnings.clone(),
        ),
        (None, Some(e)) => (
            "Couldn\u{2019}t save project",
            String::new(),
            Some(e.clone()),
            vec![],
        ),
        (None, None) => return None,
    };
    let mut panel = dialog_panel(480.0, 20.0).child(
        row()
            .items_center()
            .gap(8.0)
            .child(
                icon(
                    if error.is_some() {
                        &crate::icons_views::CIRCLE_ALERT
                    } else {
                        &icons::TRIANGLE_ALERT
                    },
                    16.0,
                )
                .color(if error.is_some() { th.rec } else { th.warn }),
            )
            .child(
                text(title)
                    .font(ui(15.0, 600.0).tracking(-0.4))
                    .color(th.fg),
            ),
    );
    if !path.is_empty() {
        panel = panel.child(
            text(path)
                .font(mono(11.0, 400.0))
                .color(th.muted_fg)
                .truncate()
                .mt(4.0),
        );
    }
    if let Some(e) = error {
        panel = panel.child(
            text(e)
                .key("report-error")
                .role("alert")
                .font(ui(12.0, 400.0))
                .color(th.rec)
                .wrap()
                .mt(12.0)
                .px(10.0)
                .py(6.0)
                .radius(R_LG)
                .border(1.0, th.rec.alpha(0.4))
                .fill(th.rec.alpha(0.1)),
        );
    }
    if !warnings.is_empty() {
        panel = panel.child(
            text(format!(
                "The project was updated while opening ({} change{}). Save it to keep them.",
                warnings.len(),
                if warnings.len() == 1 { "" } else { "s" }
            ))
            .font(ui(12.0, 400.0))
            .color(th.muted_fg)
            .wrap()
            .mt(8.0),
        );
        let mut list = col().key("report-warnings").w_full().gap(4.0);
        for w in warnings.iter().take(200) {
            list = list.child(
                text(w.clone())
                    .font(mono(11.0, 400.0))
                    .color(th.fg.alpha(0.85))
                    .wrap(),
            );
        }
        panel = panel.child(
            col()
                .w_full()
                .max_h(240.0)
                .mt(10.0)
                .padding(10.0)
                .radius(R_LG)
                .fill(th.surface2)
                .border(1.0, th.border)
                .child(list)
                .scroll(rune::ScrollSpec {
                    stick_bottom: false,
                }),
        );
    }
    panel = panel.child(
        row().w_full().justify_end().mt(16.0).child(
            Button::new(Variant::Primary, Size::Sm)
                .label("OK")
                .key("report-ok")
                .build(|s: &mut App, _| {
                    s.project.report = None;
                    s.project.write_error = None;
                }),
        ),
    );
    Some(dialog_layer("report", title, panel, None, |s: &mut App| {
        s.project.report = None;
        s.project.write_error = None;
    }))
}

/// Every phase-10 layer in stacking order: the notes, the load report, the unsaved prompt
/// (topmost). Drawn over the DAW and over the start screen.
pub fn layers(s: &App) -> Vec<El> {
    let mut out = Vec::new();
    out.extend(notes(s));
    out.extend(report(s));
    if s.project.unsaved.is_some() {
        out.push(unsaved(s));
    }
    out
}

/// A note card's look (bottom right, stacked).
fn note_card(key: &str, label: String, error: bool, title: &str, body: String) -> El {
    let th = t();
    row()
        .key(key)
        .role(if error { "alert" } else { "status" })
        .label(label)
        .w(380.0)
        .items_start()
        .gap(10.0)
        .padding(12.0)
        .radius(R_LG)
        .border(1.0, th.border)
        .fill(th.popover)
        .child(
            icon(&crate::icons_views::INFO, 16.0)
                .color(if error { th.rec } else { th.primary })
                .mt(1.0),
        )
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .child(text(title.to_owned()).font(ui(13.0, 600.0)).color(th.fg))
                .child(
                    text(body)
                        .font(ui(12.0, 400.0))
                        .color(th.muted_fg)
                        .wrap()
                        .mt(2.0),
                ),
        )
}

/// The notes column at the bottom right: a failing autosave, a recovery that couldn't keep the
/// file, the Electron import note (with "Retry import" after a failure).
pub fn notes(s: &App) -> Option<El> {
    let mut cards: Vec<El> = Vec::new();
    if let Some(e) = &s.svc.autosave_error {
        let body = format!(
            "Your work couldn\u{2019}t be saved for recovery ({e}). Retrying every {} s; save \
             the project to keep it.",
            crate::recovery::AUTOSAVE_RETRY
        );
        cards.push(note_card(
            "autosave-error",
            body.clone(),
            true,
            "Autosave failed",
            body,
        ));
    }
    if let Some(m) = &s.shell.recovery_note {
        cards.push(
            note_card(
                "recovery-note",
                m.clone(),
                false,
                "Recovered work",
                m.clone(),
            )
            .child(
                Button::new(Variant::Ghost, Size::IconXs)
                    .icon(&icons::X)
                    .a11y("Dismiss")
                    .key("recovery-note-dismiss")
                    .build(|s: &mut App, _| s.shell.recovery_note = None),
            ),
        );
    }
    if !s.p9.designer.missing.is_empty() {
        let body = format!(
            "Pads play {} but neither this project nor your sound library has {}. {} silent \
             until you design {} again or pick another sound.",
            s.p9.designer
                .missing
                .iter()
                .map(|n| format!("\u{201c}{n}\u{201d}"))
                .collect::<Vec<_>>()
                .join(", "),
            if s.p9.designer.missing.len() == 1 {
                "it"
            } else {
                "them"
            },
            if s.p9.designer.missing.len() == 1 {
                "It stays"
            } else {
                "They stay"
            },
            if s.p9.designer.missing.len() == 1 {
                "it"
            } else {
                "them"
            },
        );
        cards.push(
            note_card(
                "missing-sounds",
                body.clone(),
                true,
                "Sounds not found",
                body,
            )
            .child(
                Button::new(Variant::Ghost, Size::IconXs)
                    .icon(&icons::X)
                    .a11y("Dismiss")
                    .key("missing-sounds-dismiss")
                    .build(|s: &mut App, _| s.p9.designer.missing.clear()),
            ),
        );
    }
    if let Some(note) = &s.shell.import_note {
        let mut card = note_card(
            "import-note",
            note.message(),
            note.error.is_some(),
            "Settings from Micro DAW",
            note.message(),
        );
        if note.error.is_some() {
            card = card.child(
                Button::new(Variant::Outline, Size::Sm)
                    .label("Retry import")
                    .key("import-retry")
                    .build(|s: &mut App, _| s.retry_electron_import()),
            );
        }
        cards.push(
            card.child(
                Button::new(Variant::Ghost, Size::IconXs)
                    .icon(&icons::X)
                    .a11y("Dismiss")
                    .key("import-note-dismiss")
                    .build(|s: &mut App, _| s.shell.import_note = None),
            ),
        );
    }
    if s.mode != AppMode::Settings && !s.shell.updater.dismissed_note {
        let th = t();
        match &s.shell.updater.status {
            UpdateStatus::Available { version } => {
                let body = format!("Micro DAW {version} is available.");
                let mut card =
                    note_card("update-note", body.clone(), false, "Update available", body);
                if s.shell.updater.can_self_update() {
                    card = card.child(
                        Button::new(Variant::Primary, Size::Sm)
                            .label("Update")
                            .key("update-note-download")
                            .build(|s: &mut App, _| s.download_update()),
                    );
                } else {
                    card = card.child(
                        Button::new(Variant::Primary, Size::Sm)
                            .label("Release page")
                            .key("update-note-open")
                            .build(|s: &mut App, tx: &mut Tx| s.open_release_page(tx)),
                    );
                }
                cards.push(
                    card.child(
                        Button::new(Variant::Ghost, Size::IconXs)
                            .icon(&icons::X)
                            .a11y("Dismiss")
                            .key("update-note-dismiss")
                            .build(|s: &mut App, _| s.shell.updater.dismissed_note = true),
                    ),
                );
            }
            UpdateStatus::Downloading { percent } => {
                let verifying = s.shell.updater.stage == Some(DownloadStage::Verifying);
                let title = if verifying {
                    "Verifying update"
                } else {
                    "Downloading update"
                };
                let status_text = if verifying {
                    "Checking package integrity…".to_owned()
                } else {
                    format!("Downloading {}%", percent.round())
                };
                let bar = row()
                    .mt(6.0)
                    .h(4.0)
                    .w_full()
                    .radius(2.0)
                    .fill(th.surface3)
                    .child(
                        el().h(4.0)
                            .w_frac((*percent as f32 / 100.0).clamp(0.0, 1.0))
                            .radius(2.0)
                            .fill(th.primary),
                    );
                let card = row()
                    .key("update-note")
                    .role("status")
                    .label(status_text.clone())
                    .w(380.0)
                    .items_start()
                    .gap(10.0)
                    .padding(12.0)
                    .radius(R_LG)
                    .border(1.0, th.border)
                    .fill(th.popover)
                    .child(icon(&icons::DOWNLOAD, 16.0).color(th.primary).mt(1.0))
                    .child(
                        col()
                            .grow(1.0)
                            .min_w(0.0)
                            .child(text(title).font(ui(13.0, 600.0)).color(th.fg))
                            .child(
                                text(status_text)
                                    .font(ui(12.0, 400.0))
                                    .color(th.muted_fg)
                                    .mt(2.0),
                            )
                            .child(bar),
                    )
                    .child(
                        Button::new(Variant::Outline, Size::Sm)
                            .label("Cancel")
                            .key("update-note-cancel")
                            .build(|s: &mut App, _| s.cancel_update()),
                    );
                cards.push(card);
            }
            UpdateStatus::Downloaded { version } => {
                let body = format!("Micro DAW {version} is ready to install.");
                let card = note_card("update-note", body.clone(), false, "Update ready", body)
                    .child(
                        Button::new(Variant::Primary, Size::Sm)
                            .label("Restart")
                            .key("update-note-install")
                            .build(|s: &mut App, tx: &mut Tx| s.request_install_update(tx)),
                    )
                    .child(
                        Button::new(Variant::Ghost, Size::IconXs)
                            .icon(&icons::X)
                            .a11y("Dismiss")
                            .key("update-note-dismiss")
                            .build(|s: &mut App, _| s.shell.updater.dismissed_note = true),
                    );
                cards.push(card);
            }
            UpdateStatus::Idle
            | UpdateStatus::Checking
            | UpdateStatus::NotAvailable
            | UpdateStatus::Error { .. } => {}
        }
    }
    if cards.is_empty() {
        return None;
    }
    let mut stack = col()
        .key("shell-notes")
        .pin(None, None, Some(16.0), Some(16.0))
        .gap(8.0)
        .items_end();
    for c in cards {
        stack = stack.child(c);
    }
    Some(stack)
}

/// The app icon for the bundle (`app-icon` scene): the top bar's mark on Apple's icon grid
/// (an 824 / 1024 rounded tile, 185.4 corner radius, a soft drop shadow).
pub fn app_icon(win: [f32; 2]) -> El {
    let th = t();
    let side = win[0].min(win[1]);
    let tile = side * 824.0 / 1024.0;
    el().w_full().h_full().center().child(
        row()
            .size(tile, tile)
            .center()
            .radius(tile * 0.225)
            .fill(th.primary)
            .box_shadow(rune::Shadow {
                x: 0.0,
                y: side * 0.01,
                blur: side * 0.03,
                spread: 0.0,
                color: rune::Color::BLACK.alpha(0.35),
                inset: false,
            })
            .child(mark_glyph(tile * 0.78, 4.5, th.primary_fg)),
    )
}
