//! TopBar: sidebar trigger, project menu (Save / Save As / New / Template / Open / Export),
//! undo / redo, sample browser toggle, fixed global Transport (centre in DAW mode), controller
//! setup, musical typing, output volume.

use rune::{Align, El, Phase, Tx, el, icon, row, spacer, text};

use crate::app::{App, AppMode, Menu};
use crate::icons;
use crate::icons_views;
use crate::project::ProjectOp;
use crate::theme::{R_MD, mono, t, ui};
use crate::ui::start::mark_glyph;
use crate::ui::widgets::{
    Button, Size, Variant, hrule, mod_key, popover_frame, select_option, select_popup, vrule,
};
use crate::views::Dialog;

/// The small app mark (`AppMark`).
pub fn app_mark() -> El {
    let th = t();
    row()
        .size(20.0, 20.0)
        .center()
        .radius(5.0)
        .fill(th.primary)
        .child(mark_glyph(16.0, 4.5, th.primary_fg))
}

fn divider() -> El {
    vrule(16.0, t().border).mx(4.0)
}

/// `VolumeControl`: mute + an 80-point slider (−40..0 dB, step 1) + dB readout (≥1500 px).
fn volume(s: &App, win_w: f32) -> El {
    let th = t();
    let db = s.svc.engine.get_master_volume_db();
    let muted = s.svc.midi.host.shared().lock().router.muted();
    let silent = muted || db <= mdaw_model::settings::MIN_VOLUME;
    let mute = Button::new(Variant::Ghost, Size::IconSm)
        .icon(if silent {
            &icons::VOLUME_X
        } else {
            &icons::VOLUME_2
        })
        .a11y(if muted { "Unmute" } else { "Mute" })
        .tip(
            if muted {
                "Unmute output"
            } else {
                "Mute output"
            },
            None,
        )
        .pressed(muted)
        .key("mute");
    let mute = if muted {
        mute.ink(th.rec).icon_ink(th.rec)
    } else {
        mute
    };
    let mute = mute.build(|s: &mut App, _| s.toggle_mute());
    let t01 = ((db - mdaw_model::settings::MIN_VOLUME)
        / (mdaw_model::settings::MAX_VOLUME - mdaw_model::settings::MIN_VOLUME))
        .clamp(0.0, 1.0) as f32;
    let touch = crate::ui::is_touch();
    let slider_h = if touch { 36.0 } else { 16.0 };
    let track_y = (slider_h - 4.0) / 2.0;
    let thumb_y = (slider_h - 16.0) / 2.0;
    let w = 80.0;
    let track = el()
        .absolute(0.0, track_y)
        .size(w, 4.0)
        .radius(2.0)
        .fill(th.surface4)
        .child(
            el().absolute(0.0, 0.0)
                .size(w * t01, 4.0)
                .radius(2.0)
                .fill(th.primary),
        );
    let thumb = el()
        .absolute((w * t01 - 8.0).max(0.0).min(w - 16.0), thumb_y)
        .size(16.0, 16.0)
        .radius(8.0)
        .fill(th.fg)
        .border(1.0, th.primary);
    let slider = el()
        .key("volume")
        .role("slider")
        .label("Output volume")
        .range_value(
            db.round(),
            mdaw_model::settings::MIN_VOLUME,
            mdaw_model::settings::MAX_VOLUME,
        )
        .range_step(1.0)
        .a11y_value(format!("{} dB", fmt_db_int(db)))
        .help(format!("Output {} dB", fmt_db_int(db)))
        .size(w, slider_h)
        .opacity(if muted { 0.5 } else { 1.0 })
        .child(track)
        .child(thumb)
        .touch_drags_at_once()
        .on_drag(move |s: &mut App, d: &mut rune::Drag, _tx: &mut Tx| {
            if d.phase == Phase::Up {
                let db = s.svc.engine.get_master_volume_db();
                s.with_settings_mut(|st| {
                    let _ = mdaw_model::settings::write_master_volume(st, db);
                });
                return;
            }
            let f = (d.x / d.w.max(1.0)).clamp(0.0, 1.0) as f64;
            let db = (mdaw_model::settings::MIN_VOLUME
                + f * (mdaw_model::settings::MAX_VOLUME - mdaw_model::settings::MIN_VOLUME))
                .round();
            s.svc.engine.set_master_volume_db(db);
        })
        // Radix Slider keys: arrows ±1 dB, Page Up / Down ±10, Home / End.
        .on_step(|s: &mut App, delta: i32, _tx: &mut Tx| {
            let db = s.svc.engine.get_master_volume_db();
            s.set_output_volume(db.round() + delta as f64);
        })
        .on_step_limit(|s: &mut App, max: bool, _tx: &mut Tx| {
            s.set_output_volume(if max {
                mdaw_model::settings::MAX_VOLUME
            } else {
                mdaw_model::settings::MIN_VOLUME
            });
        });
    let mut r = row().items_center().gap(6.0).child(mute).child(slider);
    if win_w >= 1500.0 {
        r = r.child(
            text(format!("{} dB", fmt_db_int(db)))
                .font(mono(11.0, 400.0))
                .color(th.muted_fg)
                .w(46.0)
                .align(Align::End),
        );
    }
    r
}

impl App {
    /// The output volume (clamped to −40..0 dB, whole dB) and its preference.
    pub fn set_output_volume(&mut self, db: f64) {
        let db = db
            .clamp(
                mdaw_model::settings::MIN_VOLUME,
                mdaw_model::settings::MAX_VOLUME,
            )
            .round();
        self.svc.engine.set_master_volume_db(db);
        self.with_settings_mut(|st| {
            let _ = mdaw_model::settings::write_master_volume(st, db);
        });
    }
}

fn fmt_db_int(db: f64) -> String {
    let v = db.round() as i64;
    if v > 0 {
        format!("+{v}")
    } else {
        format!("{v}")
    }
}

fn project_item(key: &str, ic: &'static rune::Icon, label: &str, shortcut: Option<String>) -> El {
    let th = t();
    let mut r = row()
        .w_full()
        .items_center()
        .gap(8.0)
        .child(icon(ic, 14.0).color(th.muted_fg))
        .child(text(label.to_owned()).font(ui(12.0, 500.0)).color(th.fg))
        .child(spacer());
    if let Some(sc) = shortcut {
        r = r.child(text(sc).font(mono(10.5, 400.0)).color(th.muted_fg));
    }
    select_option(key.to_owned(), r, false)
}

/// The project actions menu anchored to the project title pill in the TopBar.
pub fn project_menu(_s: &App) -> El {
    let th = t();
    let m = mod_key();
    let list = popover_frame(Some(224.0), 4.0)
        .key("project-menu")
        .child(
            project_item(
                "proj-save",
                &icons_views::SAVE,
                "Save",
                Some(format!("{m}S")),
            )
            .on_press(|s: &mut App, tx: &mut Tx| {
                s.close_menu();
                s.save_project(tx);
            }),
        )
        .child(
            project_item(
                "proj-save-as",
                &icons_views::SAVE,
                "Save As…",
                Some(format!("⇧{m}S")),
            )
            .on_press(|s: &mut App, tx: &mut Tx| {
                s.close_menu();
                s.save_project_as(tx);
            }),
        )
        .child(hrule(th.border).my(4.0))
        .child(
            project_item(
                "proj-new",
                &icons_views::FILE_PLUS,
                "New Project",
                Some(format!("{m}N")),
            )
            .on_press(|s: &mut App, tx: &mut Tx| {
                s.close_menu();
                s.request_project_op(ProjectOp::New, tx);
            }),
        )
        .child(
            project_item(
                "proj-template",
                &icons_views::LAYOUT_TEMPLATE,
                "New from Template…",
                None,
            )
            .on_press(|s: &mut App| {
                s.close_menu();
                s.open_dialog(Dialog::Templates);
            }),
        )
        .child(
            project_item(
                "proj-open",
                &icons::FOLDER_OPEN,
                "Open Project…",
                Some(format!("{m}O")),
            )
            .on_press(|s: &mut App, tx: &mut Tx| {
                s.close_menu();
                s.request_project_op(ProjectOp::Open, tx);
            }),
        )
        .child(hrule(th.border).my(4.0))
        .child(
            project_item(
                "proj-export",
                &icons::EXPORT_OUT,
                "Export…",
                Some(format!("{m}E")),
            )
            .on_press(|s: &mut App| {
                s.close_menu();
                s.open_dialog(Dialog::Export);
            }),
        );
    select_popup("project", Align::Start, list)
}

/// The topbar's height: also the window's titlebar band (`crate::titlebar`), so macOS centres
/// the traffic lights in this row.
pub const HEIGHT: f32 = 44.0;

pub fn view(s: &App, win_w: f32, inset: f32, safe: [f32; 3]) -> El {
    let [sa_t, sa_r, sa_l] = safe;
    let th = t();
    let touch = crate::ui::is_touch();
    let compact = win_w < 880.0;
    let m = mod_key();
    let daw = s.mode == AppMode::Daw;
    let um = s.svc.engine.doc().undo_manager();
    let mut left = row().min_w(0.0).items_center().gap(4.0).no_window_drag();
    left = left.child(
        Button::new(Variant::Ghost, Size::IconSm)
            .icon(&icons::PANEL_LEFT)
            .a11y("Toggle Sidebar")
            .tip("Toggle sidebar", None)
            .pressed(s.sidebar_open)
            .key("sidebar-trigger")
            .build(|s: &mut App, _| s.sidebar_open = !s.sidebar_open),
    );
    left = left.child(divider());
    let name_w = if win_w >= 1280.0 {
        164.0
    } else if compact {
        72.0
    } else {
        112.0
    };
    let dirty = s.dirty();
    let menu_open = s.menu == Some(Menu::Project);
    let mut project = row()
        .key("project")
        .role("button")
        .focusable(true)
        .label("Project menu")
        .help(if dirty {
            "Project menu (unsaved changes)"
        } else {
            "Project menu"
        })
        .h(28.0)
        .min_w(0.0)
        .items_center()
        .gap(6.0)
        .px(6.0)
        .radius(R_MD)
        .hover(th.surface3)
        .on_press(|s: &mut App| s.toggle_menu(Menu::Project))
        .child(app_mark())
        .child(
            text(s.project_name())
                .font(ui(13.0, 600.0))
                .color(th.fg)
                .truncate()
                .max_w(name_w),
        );
    if dirty {
        project = project.child(
            el().key("dirty-dot")
                .size(6.0, 6.0)
                .radius(3.0)
                .fill(th.warn)
                .label("Unsaved changes"),
        );
    }
    project = project.child(icon(&icons::CHEVRON_DOWN, 12.0).color(th.muted_fg));
    if menu_open {
        project = project.fill(th.surface3);
    }
    left = left.child(project);
    if daw {
        left = left.child(
            row()
                .ml(4.0)
                .items_center()
                .child(
                    Button::new(Variant::Ghost, Size::IconSm)
                        .icon(&icons::UNDO_2)
                        .a11y("Undo")
                        .tip("Undo", Some(&format!("{m}Z")))
                        .disabled(!um.can_undo())
                        .key("undo")
                        .build(|s: &mut App, _| s.undo()),
                )
                .child(
                    Button::new(Variant::Ghost, Size::IconSm)
                        .icon(&icons::REDO_2)
                        .a11y("Redo")
                        .tip("Redo", Some(&format!("{m}⇧Z")))
                        .disabled(!um.can_redo())
                        .key("redo")
                        .build(|s: &mut App, _| s.redo()),
                ),
        );
        left = left.child(divider());
        let mut browser_btn = Button::new(Variant::Ghost, Size::IconSm)
            .icon(&icons::LIBRARY_FOLDER)
            .a11y("Sample browser")
            .tip(
                if s.browser_open {
                    "Hide sample browser"
                } else {
                    "Show sample browser"
                },
                Some("B"),
            )
            .pressed(s.browser_open)
            .key("browser-toggle");
        if s.browser_open {
            browser_btn = browser_btn
                .fill(th.primary.alpha(0.15))
                .ink(th.primary)
                .icon_ink(th.primary);
        }
        left = left.child(browser_btn.build(|s: &mut App, _| s.toggle_browser()));
    }
    // The centre column grows to fill the row: only its content keeps its presses, so the
    // empty space around it moves the window and a double click there zooms (or minimises)
    // it as the system's titlebar setting says, like the rest of the bare band.
    let mut centre = row()
        .key("topbar-centre")
        .min_w(0.0)
        .grow(1.0)
        .justify_center()
        .items_center();
    if daw {
        centre = centre.child(crate::ui::song::transport::view(s, win_w).no_window_drag());
    }
    let mut right = row()
        .items_center()
        .justify_end()
        .gap(if compact { 4.0 } else { 8.0 })
        .no_window_drag();
    right = right.child(
        Button::new(Variant::Ghost, Size::IconSm)
            .icon(&icons::MIDI_CONTROLLER)
            .a11y("Controller setup")
            .tip("Controller setup: map pads and knobs", None)
            .key("controller-setup")
            .build(|s: &mut App, _| s.open_dialog(crate::views::Dialog::Controller)),
    );
    if !touch {
        right = right.child({
            // Musical typing (Ableton's computer MIDI keyboard): lit while the letter rows play notes.
            let on = s.key_piano;
            let mut b = Button::new(Variant::Ghost, Size::IconSm)
                .icon(&icons::KEYBOARD)
                .a11y("Computer keyboard plays notes")
                .tip(
                    if on {
                        "Computer keyboard plays notes: on (A to ; keys, Z / X octave)"
                    } else {
                        "Play notes with the computer keyboard"
                    },
                    Some("⇧⌘K"),
                )
                .pressed(on)
                .key("key-piano");
            if on {
                b = b
                    .fill(th.primary.alpha(0.15))
                    .ink(th.primary)
                    .icon_ink(th.primary);
            }
            b.build(|s: &mut App, _| s.toggle_key_piano())
        });
    }
    if win_w >= 1020.0 {
        right = right.child(vrule(16.0, th.border)).child(volume(s, win_w));
    }
    let pl = (if inset > 0.0 { inset } else { 8.0 }).max(sa_l + 8.0);
    let pr = 12.0_f32.max(sa_r + 12.0);
    row()
        .key("topbar")
        .h(HEIGHT + sa_t)
        .pt(sa_t)
        .w_full()
        .items_center()
        .gap(if compact { 6.0 } else { 12.0 })
        .pl(pl)
        .pr(pr)
        .fill(th.surface1)
        .border_sides([0.0, 0.0, 1.0, 0.0], th.border)
        .window_drag()
        .child(left)
        .child(centre)
        .child(right)
}
