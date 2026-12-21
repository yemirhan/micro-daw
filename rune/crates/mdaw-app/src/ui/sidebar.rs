//! `components/sidebar/Sidebar.tsx` on shadcn's collapsible sidebar: icons only by default
//! (3rem), 16rem with labels when opened from the top bar's trigger. Creative modes (DAW, Sound
//! Designer, Packs, Tuner), Project (New, Templates, Open), Recent (expanded only), and utility
//! footer (Developer, Settings).

use mdaw_model::types::UpdateStatus;
use rune::{El, Icon, Tx, col, el, icon, row, spacer, text};

use crate::app::{App, AppMode};
use crate::icons;
use crate::icons_song;
use crate::icons_views;
use crate::project::ProjectOp;
use crate::theme::{R_MD, daw_label, t, ui};
use crate::ui::widgets::mod_key;
use crate::views::Dialog;

fn item(
    open: bool,
    ic: &'static Icon,
    label: &'static str,
    shortcut: Option<String>,
    active: bool,
    key: &'static str,
    on: fn(&mut App, &mut Tx),
) -> El {
    let th = t();
    let touch = crate::ui::is_touch();
    let item_h = if touch { 40.0 } else { 32.0 };
    let mut b = row()
        .key(key)
        .role("button")
        .label(label)
        .h(item_h)
        .items_center()
        .gap(10.0)
        .padding(if !open && touch { 4.0 } else { 8.0 })
        .radius(R_MD)
        .hover(th.surface2)
        .child(icon(ic, 16.0).color(if active {
            th.primary
        } else {
            th.fg.alpha(0.65)
        }));
    b = if open {
        b.w_full().child(
            text(label)
                .font(ui(13.0, if active { 600.0 } else { 400.0 }))
                .color(if active { th.fg } else { th.fg.alpha(0.65) }),
        )
    } else if touch {
        b.w(40.0).justify_center()
    } else {
        b.w(32.0)
    };
    if active {
        b = b.fill(th.surface2);
    }
    b = b.help(label);
    if let Some(k) = shortcut {
        b = b.help_keys([k]);
    }
    b.on_press(on)
}

/// `SidebarGroupLabel`: h-8, px-2, 10.5 px bold uppercase, 0.08 em tracking, muted. `h` is 28
/// inside a column whose 4-point gap stands in for the rest.
fn group_label(ic: Option<&'static Icon>, label: &'static str, h: f32) -> El {
    let th = t();
    let mut r = row().h(h).px(8.0).items_center();
    if let Some(ic) = ic {
        r = r.child(icon(ic, 14.0).color(th.muted_fg).mr(8.0));
    }
    r.child(
        text(label)
            .font(daw_label(10.5))
            .text_case(rune::TextCase::Uppercase)
            .color(th.muted_fg),
    )
}

/// The always-collapsed icon rail (used inline under the expanded overlay drawer on compact viewports).
pub fn rail(s: &App) -> El {
    build(s, false, "sidebar-rail")
}

pub fn view(s: &App) -> El {
    build(s, s.sidebar_open, "sidebar")
}

fn build(s: &App, open: bool, key: &'static str) -> El {
    let th = t();
    let touch = crate::ui::is_touch();
    let m = mod_key();
    let w = if open { 256.0 } else { 48.0 };
    let rail_pad = if !open && touch { 4.0 } else { 8.0 };
    let modes = col()
        .padding(rail_pad)
        .gap(4.0)
        .child(item(
            open,
            &icons::MUSIC,
            "DAW",
            Some(format!("{m}1")),
            s.mode == AppMode::Daw,
            "mode-daw",
            |s, _| s.switch_mode(AppMode::Daw),
        ))
        .child(item(
            open,
            &icons::WAVEFORM,
            "Sound Designer",
            Some(format!("{m}2")),
            s.mode == AppMode::Samples,
            "mode-samples",
            |s, _| s.switch_mode(AppMode::Samples),
        ))
        .child(item(
            open,
            &icons::PACKAGE,
            "Packs",
            Some(format!("{m}3")),
            s.mode == AppMode::Packs,
            "mode-packs",
            |s, _| s.switch_mode(AppMode::Packs),
        ))
        .child(item(
            open,
            &icons::TUNING_FORK,
            "Tuner",
            Some(format!("{m}5")),
            s.mode == AppMode::Tuner,
            "mode-tuner",
            |s, _| s.switch_mode(AppMode::Tuner),
        ));
    let mut project = col().padding(rail_pad).gap(4.0);
    if open {
        project = project.child(group_label(None, "Project", 28.0));
    }
    project = project
        .child(item(
            open,
            &icons_views::FILE_PLUS,
            "New",
            Some(format!("{m}N")),
            false,
            "project-new",
            |s, tx| s.request_project_op(ProjectOp::New, tx),
        ))
        .child(item(
            open,
            &icons_views::LAYOUT_TEMPLATE,
            "Templates",
            None,
            false,
            "project-templates",
            |s, _| s.open_dialog(Dialog::Templates),
        ))
        .child(item(
            open,
            &icons::FOLDER_OPEN,
            "Open",
            Some(format!("{m}O")),
            false,
            "project-open",
            |s, tx| s.request_project_op(ProjectOp::Open, tx),
        ));
    // Recent projects (expanded sidebar only): `title={filePath}`, opens behind the prompt.
    // `SidebarGroup` (p-2, `gap-2` from the previous group) + `SidebarMenu` (`gap-1`) of
    // `size="sm"` buttons (h-7, text-xs).
    let mut recent = col().key("recent-projects").padding(8.0).mt(8.0);
    let show_recent = open && !s.project.recent.is_empty();
    if show_recent {
        recent = recent.child(group_label(None, "Recent", 32.0));
        let mut rows = col().w_full().gap(4.0);
        for (i, p) in s.project.recent.iter().enumerate() {
            let path = p.file_path.clone();
            rows = rows.child(
                row()
                    .key(format!("recent-{i}"))
                    .role("button")
                    .label(p.name.clone())
                    .help(p.file_path.clone())
                    .w_full()
                    .h(if touch { 36.0 } else { 28.0 })
                    .items_center()
                    .px(8.0)
                    .radius(R_MD)
                    .hover(th.surface2)
                    .child(
                        text(p.name.clone())
                            .font(ui(12.0, 400.0))
                            .color(th.fg.alpha(0.65))
                            .truncate(),
                    )
                    .on_press(move |s: &mut App, tx: &mut Tx| {
                        s.request_project_op(ProjectOp::OpenPath(path.clone()), tx)
                    }),
            );
        }
        recent = recent.child(rows);
    }
    let update_dot = match &s.shell.updater.status {
        UpdateStatus::Downloaded { .. } => Some(th.play),
        UpdateStatus::Available { .. } | UpdateStatus::Downloading { .. } => Some(th.primary),
        _ => None,
    };
    let mut settings_item = item(
        open,
        &icons::SETTINGS,
        "Settings",
        Some(format!("{m},")),
        s.mode == AppMode::Settings,
        "mode-settings",
        |s, _| {
            let next = if s.mode == AppMode::Settings {
                AppMode::Daw
            } else {
                AppMode::Settings
            };
            s.switch_mode(next)
        },
    );
    if let Some(dot_color) = update_dot {
        if open {
            settings_item = settings_item
                .child(spacer())
                .child(el().size(6.0, 6.0).radius(3.0).fill(dot_color));
        } else {
            settings_item = settings_item.child(
                el().absolute(22.0, 5.0)
                    .size(6.0, 6.0)
                    .radius(3.0)
                    .fill(dot_color),
            );
        }
    }
    let footer = col()
        .padding(rail_pad)
        .gap(4.0)
        .child(item(
            open,
            &icons_song::ACTIVITY,
            "Developer",
            Some(format!("{m}4")),
            s.mode == AppMode::Dev,
            "mode-dev",
            |s, _| s.switch_mode(AppMode::Dev),
        ))
        .child(settings_item);
    col()
        .key(key)
        .w(w)
        .h_full()
        .fill(th.sidebar)
        .border_sides([0.0, 1.0, 0.0, 0.0], th.sidebar_border)
        .child(modes)
        // `SidebarSeparator` between the groups, `SidebarContent`'s `gap-2` around it.
        .child(el().h(1.0).mx(8.0).my(8.0).fill(th.sidebar_border))
        .child(project)
        .child(if show_recent { recent } else { el() })
        .child(spacer())
        .child(el().h(1.0).mx(8.0).fill(th.sidebar_border))
        .child(footer)
}
