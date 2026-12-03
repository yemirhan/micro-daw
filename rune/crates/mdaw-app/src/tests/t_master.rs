//! The master limiter and the loudness readout in the mixer's master strip, the "Master
//! Limiter" command and menu item, a new project's default, and the export's loudness report.

use super::harness::*;
use super::t_song_arr::texts_of;
use crate::menu;
use mdaw_model::MasterSettings;

fn master(rt: &rune::Runtime<crate::App>) -> MasterSettings {
    rt.state.svc.engine.doc().get_master()
}

fn mixer_rt() -> rune::Runtime<crate::App> {
    let mut rt = song_rt();
    rt.state.song.show_mixer = true;
    rt.invalidate();
    run(&mut rt, 0.3);
    rt
}

/// A project opened from a template file without master settings (an old file) has the limiter
/// off; the strip's button turns it on and off (each an undo step, the menu's checkmark
/// follows) and undo brings each state back.
#[test]
fn the_limiter_button_toggles_the_document_and_undoes() {
    let mut rt = mixer_rt();
    assert_eq!(master(&rt), MasterSettings::OFF);
    assert!(rt.state.svc.engine.doc().get_arrangement().master.is_none());
    assert!(has(&rt, "master-limiter") && has(&rt, "loudness"));
    let depth = undo_depth(&rt);
    click_settle(&mut rt, "master-limiter");
    assert!(master(&rt).limiter);
    assert_eq!(master(&rt).ceiling_db, -1.0);
    assert_eq!(undo_label(&rt).as_deref(), Some("Master Limiter"));
    assert_eq!(undo_depth(&rt), depth + 1);
    assert!(menu::Checks::of(&rt.state).limiter);
    assert_eq!(rt.state.svc.engine.compensation_frames(), 240);
    click_settle(&mut rt, "master-limiter");
    assert!(!master(&rt).limiter);
    assert!(!menu::Checks::of(&rt.state).limiter);
    rt.state.undo();
    run(&mut rt, 0.1);
    assert!(master(&rt).limiter);
    rt.state.undo();
    run(&mut rt, 0.1);
    assert!(!master(&rt).limiter);
    assert_eq!(undo_depth(&rt), depth);
    // the document saves it once it has it
    rt.state.redo();
    assert!(
        rt.state
            .svc
            .engine
            .doc()
            .save_to_local_storage()
            .contains("\"master\":{\"limiter\":true,\"ceilingDb\":-1.0}")
    );
}

/// The ceiling knob: a drag is one undo step ('Limiter Ceiling'), clamped to −12..0, the
/// readout follows; a double-click goes back to −1 dB.
#[test]
fn the_ceiling_knob_drags_in_one_undo_step_and_undoes() {
    let mut rt = mixer_rt();
    click_settle(&mut rt, "master-limiter");
    let depth = undo_depth(&rt);
    let (x, y) = at(&rt, "limiter-ceiling");
    // 200 px is the knob's whole range (12 dB): 50 px down is −3 dB
    drag(&mut rt, x, y, 0.0, 50.0);
    run(&mut rt, 0.2);
    let c = master(&rt).ceiling_db;
    assert!((c + 4.0).abs() < 0.11, "{c}");
    assert_eq!(undo_label(&rt).as_deref(), Some("Limiter Ceiling"));
    assert_eq!(undo_depth(&rt), depth + 1, "the drag is one step");
    assert!(!rt.state.song.ceiling_group, "the group closed on release");
    assert!(texts(&rt).contains(&format!("{c:.1} dB")));
    // past the end: clamped
    drag(&mut rt, x, y, 0.0, 600.0);
    run(&mut rt, 0.2);
    assert_eq!(master(&rt).ceiling_db, -12.0);
    rt.state.undo();
    run(&mut rt, 0.1);
    assert!((master(&rt).ceiling_db - c).abs() < 1e-9);
    rt.state.undo();
    run(&mut rt, 0.1);
    assert_eq!(master(&rt).ceiling_db, -1.0);
    double_click(&mut rt, "limiter-ceiling");
    assert_eq!(master(&rt).ceiling_db, -1.0);
}

/// The palette's "Master Limiter" and the menu item run the same toggle.
#[test]
fn the_command_and_the_menu_item_toggle_the_limiter() {
    let mut rt = song_rt();
    let ids: Vec<String> =
        crate::ui::p9::dialogs::palette_items(crate::app::AppMode::Daw, "limiter")
            .into_iter()
            .map(|c| c.id)
            .collect();
    assert!(ids.contains(&"toggle-master-limiter".to_owned()), "{ids:?}");
    rt.update(|s, tx| s.run_command("toggle-master-limiter", tx));
    assert!(master(&rt).limiter);
    rt.update(|s, tx| menu::run(s, "toggle-master-limiter", tx));
    assert!(!master(&rt).limiter);
    let items = menu::items(&menu::Checks {
        limiter: true,
        ..Default::default()
    });
    assert_eq!(items.len(), menu::items(&menu::Checks::default()).len());
}

/// New, New from Template and the first-run starter are new projects: limiter on at −1 dB,
/// with no undo step for it.
#[test]
fn a_new_project_starts_with_the_limiter_on() {
    let mut rt = rt();
    let d = std::env::temp_dir().join(format!("mdaw-lim-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&d).unwrap();
    assert!(
        rt.state
            .new_project_at(&d.join("a.mdaw").to_string_lossy(), None)
    );
    assert_eq!(master(&rt), MasterSettings::NEW_PROJECT);
    assert!(!rt.state.svc.engine.doc().undo_manager().can_undo());
    rt.state
        .svc
        .engine
        .edit(|doc| doc.set_master_limiter(false));
    assert!(
        rt.state
            .new_project_at(&d.join("b.mdaw").to_string_lossy(), Some(1))
    );
    assert_eq!(master(&rt), MasterSettings::NEW_PROJECT);
    assert!(!rt.state.svc.engine.doc().undo_manager().can_undo());
    // the first run (no saved project) is the starter: a new project too
    let fresh = crate::App::headless();
    if !fresh.svc.restored_autosave {
        assert_eq!(
            fresh.svc.engine.doc().get_master(),
            MasterSettings::NEW_PROJECT
        );
    }
}

/// While the song plays the readouts show short-term / integrated LUFS and the peak; a click
/// on the readout resets integrated and peak.
#[test]
fn the_loudness_readout_shows_values_and_a_click_resets_it() {
    let mut rt = mixer_rt();
    click_settle(&mut rt, "master-limiter");
    rt.state.song_play();
    run(&mut rt, 2.0);
    let num = |rt: &rune::Runtime<crate::App>, k: &str| texts_of(rt, k).parse::<f64>().ok();
    let s = num(&rt, "lufs-short").expect("short-term shows a value");
    let i = num(&rt, "lufs-int").expect("integrated shows a value");
    let pk = num(&rt, "lufs-peak").expect("peak shows a value");
    assert!(
        (-60.0..0.0).contains(&s) && (-60.0..0.0).contains(&i),
        "{s} {i}"
    );
    assert!(pk <= -1.0 + 0.05, "the limiter holds −1 dB: {pk}");
    rt.state.song_stop();
    run(&mut rt, 0.2);
    click(&mut rt, "loudness");
    run(&mut rt, 0.1);
    // integrated needs 400 ms of signal again; the peak holds only what rang out since
    assert_eq!(texts_of(&rt, "lufs-int"), "—");
    assert_eq!(rt.state.svc.engine.loudness().integrated, f64::NEG_INFINITY);
    let after = num(&rt, "lufs-peak").unwrap_or(f64::NEG_INFINITY);
    assert!(
        after < pk - 10.0,
        "the peak hold restarted: {after} vs {pk}"
    );
}

/// A finished WAV export reports its loudness in the dialog ("… LUFS, peak … dB"), measured
/// on the rendered file; with the limiter on the peak is at most the ceiling.
#[test]
fn the_export_dialog_reports_the_files_loudness() {
    let mut rt = song_rt();
    rt.state.svc.engine.edit(|d| d.init_new_project_master());
    rt.state.open_dialog(crate::views::Dialog::Export);
    let dir = std::env::temp_dir().join(format!("mdaw-export-lim-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    rt.state
        .export_to(crate::views::ExportKind::Wav, dir.join("song.wav"));
    frames(&mut rt, 3);
    let r = rt.state.p9.export.loudness.expect("measured");
    assert!(r.integrated.is_finite() && r.integrated < 0.0, "{r:?}");
    assert!(r.peak_db <= -1.0 + 1e-3, "{r:?}");
    let line = texts_of(&rt, "export-loudness");
    assert_eq!(
        line,
        format!("{:.1} LUFS, peak {:.1} dB", r.integrated, r.peak_db)
    );
    assert!(texts(&rt).contains(&"Exported song.wav".to_owned()));
    // the file on disk measures the same (16-bit rounding aside)
    let b = mdaw_dsp::audio_io::decode_file(dir.join("song.wav")).expect("the file decodes");
    let m = mdaw_engine::fx::loudness::measure(&b);
    assert!((m.integrated - r.integrated).abs() < 0.05, "{m:?} vs {r:?}");
    // reopening the dialog clears the report
    rt.state.close_dialog();
    rt.state.open_dialog(crate::views::Dialog::Export);
    rt.invalidate();
    frames(&mut rt, 2);
    assert!(!has(&rt, "export-loudness"));
}
