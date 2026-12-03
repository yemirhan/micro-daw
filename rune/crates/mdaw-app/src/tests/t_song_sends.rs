//! Return tracks and sends through the UI (Rust-only, `mdaw-model/src/doc/sends.rs`): the
//! "Add track" menu's Return, the Track FX drawer's Sends (add, level knob, remove), the
//! return's header and mixer strip, deleting a return with its sends, the menu bar and the
//! command palette.

use super::harness::*;
use crate::menu;

fn sends(rt: &rune::Runtime<crate::app::App>, id: &str) -> Vec<(String, f64)> {
    rt.state
        .find_track(id)
        .unwrap()
        .sends
        .iter()
        .map(|s| (s.target.clone(), s.level))
        .collect()
}

fn returns(rt: &rune::Runtime<crate::app::App>) -> Vec<String> {
    rt.state
        .tracks()
        .iter()
        .filter(|t| t.is_return())
        .map(|t| t.id.clone())
        .collect()
}

#[test]
fn a_return_added_from_the_menu_gets_a_send_a_level_and_goes_with_its_sends() {
    let mut rt = song_rt();
    let b = tid(&rt, "Bass");
    // Add track → Return: a fully wet reverb at the bottom
    click(&mut rt, "add-track");
    click(&mut rt, "add-return");
    run(&mut rt, 0.3);
    let r = rt.state.tracks().last().unwrap().clone();
    assert!(r.is_return());
    assert_eq!(r.name, "Return");
    let fx = r.effects.clone().unwrap();
    assert!(fx.reverb.enabled && fx.reverb.wet == 1.0);
    assert_eq!(undo_label(&rt).as_deref(), Some("Add Return Track"));
    let r = r.id;
    // its header: the Return tag instead of the instrument, no arm button
    assert!(has(&rt, &format!("return-tag-{r}")));
    assert!(!has(&rt, &format!("instrument-{r}")));
    assert!(!has(&rt, &format!("arm-{r}")));
    assert!(has(&rt, &format!("mute-{r}")) && has(&rt, &format!("solo-{r}")));
    // the engine gave it a slot
    assert!(rt.state.svc.engine.track_slot(&r).is_some());

    // Bass's FX drawer: Sends lists the return; "Send" adds one at −12 dB
    click_settle(&mut rt, &format!("fx-{b}"));
    assert!(has(&rt, "fx-sends"));
    click(&mut rt, &format!("fx-send-add-{r}"));
    assert_eq!(sends(&rt, &b), [(r.clone(), -12.0)]);
    assert_eq!(undo_label(&rt).as_deref(), Some("Add Send"));
    run(&mut rt, 0.3);
    assert!(has(&rt, &format!("fx-send-level-{r}")));
    assert_eq!(texts_of_fed(&rt, &r), "1 track sends here");

    // the level knob: 200 points are the whole −40..0 range, 50 up ≈ +10 dB; no history
    let depth = undo_depth(&rt);
    let (x, y) = at(&rt, &format!("fx-send-level-{r}"));
    drag(&mut rt, x, y, 0.0, -50.0);
    let level = sends(&rt, &b)[0].1;
    assert!((level - -2.0).abs() < 1.0, "{level}");
    assert_eq!(undo_depth(&rt), depth, "a level change writes no history");
    // double-click: back to −12
    run(&mut rt, 0.5);
    double_click(&mut rt, &format!("fx-send-level-{r}"));
    assert_eq!(sends(&rt, &b)[0].1, -12.0);

    // remove the send, undo brings it back
    click(&mut rt, &format!("fx-send-remove-{r}"));
    assert!(sends(&rt, &b).is_empty());
    assert_eq!(undo_label(&rt).as_deref(), Some("Remove Send"));
    rt.state.undo();
    assert_eq!(sends(&rt, &b), [(r.clone(), -12.0)]);

    // deleting the return takes the send with it, in one undo step
    run(&mut rt, 0.3);
    click(&mut rt, &format!("delete-{r}"));
    assert!(rt.state.find_track(&r).is_none());
    assert!(sends(&rt, &b).is_empty());
    assert_eq!(undo_label(&rt).as_deref(), Some("Remove Track"));
    rt.state.undo();
    assert!(rt.state.find_track(&r).is_some());
    assert_eq!(sends(&rt, &b), [(r.clone(), -12.0)]);
}

fn texts_of_fed(rt: &rune::Runtime<crate::app::App>, r: &str) -> String {
    super::t_song_arr::texts_of(rt, &format!("return-fed-{r}"))
}

#[test]
fn without_a_return_the_drawer_offers_one_and_the_sidechain_never_lists_returns() {
    let mut rt = song_rt();
    let b = tid(&rt, "Bass");
    rt.state.toggle_fx(&b);
    rt.invalidate();
    run(&mut rt, 0.3);
    assert!(has(&rt, "fx-sends-empty"));
    click(&mut rt, "fx-sends-add-return");
    let r = returns(&rt);
    assert_eq!(r.len(), 1);
    run(&mut rt, 0.3);
    assert!(has(&rt, &format!("fx-send-add-{}", r[0])));
    // the compressor's key source: the other tracks, not the return
    rt.state.add_fx(crate::song::FxSection::Compressor);
    rt.invalidate();
    run(&mut rt, 0.5);
    click_settle(&mut rt, "fx-sidechain-source");
    assert!(has(&rt, &format!("sidechain-menu-{}", tid(&rt, "Drums"))));
    assert!(!has(&rt, &format!("sidechain-menu-{}", r[0])));
    // a return's own drawer shows what feeds it and has no Sends
    rt.state.menu = None;
    rt.state.toggle_fx(&r[0]);
    rt.invalidate();
    run(&mut rt, 0.3);
    assert!(!has(&rt, "fx-sends"));
    assert!(texts(&rt).contains(&"Sends (none yet)".to_owned()));
}

#[test]
fn the_menu_bar_and_the_palette_add_returns_and_the_mixer_shows_them_last() {
    let mut rt = song_rt();
    rt.update(|s, tx| menu::run(s, "add-return-track", tx));
    assert_eq!(returns(&rt).len(), 1);
    rt.update(|s, tx| s.run_command("add-return-track", tx));
    assert_eq!(returns(&rt).len(), 2);
    assert_eq!(rt.state.tracks().last().unwrap().name, "Return 2");
    // a track added now goes above the returns
    click(&mut rt, "add-track");
    click(&mut rt, "add-synth");
    let n = rt.state.tracks().len();
    assert!(rt.state.tracks()[n - 1].is_return() && rt.state.tracks()[n - 2].is_return());
    assert!(!rt.state.tracks()[n - 3].is_return());
    // the mixer: return strips after the tracks, before the master
    rt.state.song.show_mixer = true;
    rt.invalidate();
    run(&mut rt, 0.3);
    let r = returns(&rt);
    let synth = rt.state.tracks()[n - 3].id.clone();
    let x = |rt: &rune::Runtime<crate::app::App>, k: &str| rect(rt, k)[0];
    assert!(has(&rt, &format!("strip-return-{}", r[0])));
    assert!(x(&rt, &format!("strip-{synth}")) < x(&rt, &format!("strip-{}", r[0])));
    assert!(x(&rt, &format!("strip-{}", r[1])) < x(&rt, "master-strip"));
    assert!(has(&rt, "mixer-returns"));
    // grouping every track leaves the returns out
    rt.state.group_all_tracks();
    let g = rt.state.svc.engine.doc().get_groups()[0].track_ids.clone();
    assert!(r.iter().all(|id| !g.contains(id)));
}
