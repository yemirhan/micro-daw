//! Sends and return tracks through the engine and the export: drum tracks playing a 20 ms
//! click (`/t/click`) into a return track ("r"). The return's signal is measured as the
//! difference between a render with the send and the same project without it (the source's own
//! output does not change when it sends), so every check is about what the return adds.

use std::sync::Arc;

use mdaw_dsp::buffer::AudioBuffer;
use mdaw_model::doc::ArrangementDoc;
use mdaw_model::types::KitState;
use mdaw_model::{Arrangement, PAD_COUNT, Track, TrackSend};
use serde_json::{Value, json};

use super::test_rig::*;
use super::{NoSamples, render_export};
use crate::buffers::{FsReader, PadBufferCache};

fn kit() -> KitState {
    KitState {
        id: "kit-click".into(),
        name: "click".into(),
        pads: (0..PAD_COUNT).map(|_| file_pad("click")).collect(),
        extra: Default::default(),
    }
}

/// A drum track playing pad 0 on each of `beats`, at 0 dB.
fn drum(id: &str, beats: &[f64]) -> Track {
    let notes: Vec<Value> = beats
        .iter()
        .map(|b| json!({"note": 36, "velocity": 1.0, "startBeat": b, "durationBeats": 0.25, "isDrum": true}))
        .collect();
    serde_json::from_value(json!({
        "id": id, "name": id,
        "instrument": {"type": "drums", "presetIndex": 0, "kit": kit()},
        "regions": [{"id": format!("r-{id}"), "startBeat": 0, "lengthBeats": 8, "notes": notes}],
        "volume": 0, "pan": 0, "muted": false, "solo": false, "color": "#f00"
    }))
    .unwrap()
}

/// The return track "r": every effect off (a plain strip), or its delay on, fully wet, with
/// `delay` seconds and no feedback.
fn ret(delay: Option<f64>) -> Track {
    let mut t: Track = serde_json::from_value(json!({
        "id": "r", "name": "Return",
        "instrument": {"type": "return", "presetIndex": 0},
        "regions": [], "volume": 0, "pan": 0, "muted": false, "solo": false, "color": "#0f0"
    }))
    .unwrap();
    let fx = t.effects.get_or_insert_with(Default::default);
    if let Some(time) = delay {
        (
            fx.delay.enabled,
            fx.delay.wet,
            fx.delay.time,
            fx.delay.feedback,
        ) = (true, 1.0, time, 0.0);
    }
    t
}

fn send(t: &mut Track, target: &str, level: f64) {
    t.sends.push(TrackSend {
        target: target.into(),
        level,
        extra: Default::default(),
    });
}

fn arrangement(tracks: Vec<Track>) -> Arrangement {
    let mut a: Arrangement =
        serde_json::from_value(json!({"id": "p", "name": "x", "bpm": 120, "lengthBeats": 16}))
            .unwrap();
    a.tracks = tracks;
    a
}

fn rig(arr: &Arrangement) -> Rig {
    let mut n = 0u64;
    let doc_ids = Box::new(move || {
        n += 1;
        format!("gen-{n}")
    });
    let mut doc = ArrangementDoc::with_id_generator(doc_ids);
    doc.load_project(arr);
    let mut r = Rig::with_doc(doc);
    r.e.wait_kits_ready();
    r
}

/// Play from beat 0 for `seconds` (after `before` edits the rig); (rig, start time).
fn play_with(arr: &Arrangement, seconds: f64, before: impl FnOnce(&mut Rig)) -> (Rig, f64) {
    let mut r = rig(arr);
    before(&mut r);
    r.e.play();
    let t0 = r.time_of_beat(0.0);
    r.run_until(t0 + seconds);
    (r, t0)
}

fn play(arr: &Arrangement, seconds: f64) -> (Rig, f64) {
    play_with(arr, seconds, |_| {})
}

/// `a − b`, left channel, frame by frame (same length).
fn diff(a: &[f32], b: &[f32]) -> Vec<f32> {
    assert_eq!(a.len(), b.len());
    a.iter().zip(b).map(|(x, y)| x - y).collect()
}

fn peak_at(v: &[f32]) -> (usize, f32) {
    v.iter()
        .enumerate()
        .map(|(i, x)| (i, x.abs()))
        .fold((0, 0.0), |m, x| if x.1 > m.1 { x } else { m })
}

/// The largest |w − c·d| over the frames, against the peak of d.
fn deviation(w: &[f32], d: &[f32], c: f32) -> f32 {
    let peak = peak_at(d).1;
    w.iter()
        .zip(d)
        .map(|(w, d)| (w - c * d).abs())
        .fold(0.0, f32::max)
        / peak
}

/// The first frame whose |sample| exceeds 1e-4.
fn onset(v: &[f32]) -> usize {
    v.iter().position(|x| x.abs() > 1e-4).unwrap()
}

fn db(x: f64) -> f32 {
    10f64.powf(x / 20.0) as f32
}

/// (with send, without) of `a` playing beats 1 and 3 into a plain return.
fn wet_and_dry(level: f64) -> (Vec<f32>, Vec<f32>) {
    let mut a = drum("a", &[1.0, 3.0]);
    send(&mut a, "r", level);
    let (with, _) = play(&arrangement(vec![a, ret(None)]), 2.0);
    let (dry, _) = play(&arrangement(vec![drum("a", &[1.0, 3.0]), ret(None)]), 2.0);
    (with.left, dry.left)
}

/// The return's strip with every effect off is the track strip of the Electron app (the
/// −56 dB leaks of the disabled effects colour it a little; the
/// core's own pure pass-through case is `core/tests_sends.rs`): the wet copy starts on the
/// dry hit's frame and scales exactly with the send level.
#[test]
fn a_send_to_a_plain_return_adds_a_scaled_copy_on_the_same_frames() {
    let (with0, dry) = wet_and_dry(0.0);
    let (with6, dry6) = wet_and_dry(-6.0);
    assert_eq!(dry, dry6, "the source's own output does not change");
    let (w0, w6) = (diff(&with0, &dry), diff(&with6, &dry));
    assert_eq!(
        onset(&w0),
        onset(&dry),
        "the copy starts on the hit's frame"
    );
    // (the first hit only: the two hits peak alike, so the larger one is a rounding matter)
    let first = SR as usize;
    assert!(
        peak_at(&w0[..first]).0.abs_diff(peak_at(&dry[..first]).0) <= 1,
        "{:?} vs {:?}",
        peak_at(&w0[..first]),
        peak_at(&dry[..first])
    );
    assert!(
        peak_at(&w0).1 > 0.25 * peak_at(&dry).1,
        "{:?}",
        peak_at(&w0)
    );
    let dev = deviation(&w6, &w0, db(-6.0));
    assert!(dev < 1e-4, "−6 dB of send = −6 dB of wet ({dev})");
}

#[test]
fn a_fully_wet_delay_on_the_return_echoes_at_its_delay_time() {
    let mut a = drum("a", &[1.0]);
    send(&mut a, "r", 0.0);
    let (with, t0) = play(&arrangement(vec![a, ret(Some(0.25))]), 1.5);
    let (dry, _) = play(&arrangement(vec![drum("a", &[1.0]), ret(Some(0.25))]), 1.5);
    let wet = diff(&with.left, &dry.left);
    let (hit, _) = peak_at(&dry.left);
    let (echo, level) = peak_at(&wet);
    let on_beat = ((t0 + 0.5) * SR as f64).round() as usize;
    assert!(
        hit.abs_diff(on_beat) <= 2,
        "the hit on beat 1 ({hit} vs {on_beat})"
    );
    let delay = (echo as f64 - hit as f64) / SR as f64;
    assert!((delay - 0.25).abs() < 0.002, "echo {delay} s after the hit");
    assert!(level > 0.1, "an audible echo ({level})");
    // fully wet: nothing of the return on the hit itself
    let around_hit = wet[hit - 200..hit + 400]
        .iter()
        .fold(0f32, |m, x| m.max(x.abs()));
    assert!(around_hit < 0.01 * level, "{around_hit}");
}

#[test]
fn muting_the_source_silences_the_return_and_its_fader_scales_the_send() {
    let mut a = drum("a", &[1.0]);
    send(&mut a, "r", 0.0);
    a.muted = true;
    let (r, _) = play(&arrangement(vec![a, ret(None)]), 1.0);
    assert!(r.left.iter().chain(&r.right).all(|x| *x == 0.0), "silent");
    // the fader: −6 dB on the source scales its dry and its send alike
    let quiet = |volume: f64| {
        let mut a = drum("a", &[1.0]);
        a.volume = volume;
        send(&mut a, "r", 0.0);
        let mut b = drum("a", &[1.0]);
        b.volume = volume;
        let (w, _) = play(&arrangement(vec![a, ret(None)]), 1.0);
        let (d, _) = play(&arrangement(vec![b, ret(None)]), 1.0);
        peak_at(&diff(&w.left, &d.left)).1
    };
    let ratio = quiet(-6.0) / quiet(0.0);
    assert!((ratio - db(-6.0)).abs() < 1e-3, "{ratio}");
}

#[test]
fn a_soloed_source_keeps_its_return_audible_while_the_other_tracks_are_silent() {
    // a hits beat 1 and sends; b hits beat 2 and does not
    // (b hits between a's echoes: the delay's feedback 0 plays as 0.3, the TS `|| 0.3`)
    let mut a = drum("a", &[1.0]);
    send(&mut a, "r", 0.0);
    a.solo = true;
    let b = drum("b", &[1.75]);
    let (r, t0) = play(&arrangement(vec![a, b, ret(Some(0.25))]), 1.6);
    let frame = |s: f64| ((t0 + s) * SR as f64) as usize;
    let peak = |a: f64, b: f64| peak_at(&r.left[frame(a)..frame(b)]).1;
    assert!(peak(0.49, 0.55) > 0.1, "a is heard");
    assert!(peak(0.74, 0.8) > 0.1, "and its echo through the return");
    assert!(peak(0.87, 0.95) < 5e-3, "b is silent");
    // a soloed return plays only what feeds it: a's echo, not a's own hit, nor b
    let mut a = drum("a", &[1.0]);
    send(&mut a, "r", 0.0);
    let mut r_solo = ret(Some(0.25));
    r_solo.solo = true;
    let (r, t0) = play(&arrangement(vec![a, drum("b", &[1.75]), r_solo]), 1.6);
    let frame = |s: f64| ((t0 + s) * SR as f64) as usize;
    let peak = |a: f64, b: f64| peak_at(&r.left[frame(a)..frame(b)]).1;
    assert!(peak(0.49, 0.55) < 1e-3, "a's own hit is silent");
    assert!(peak(0.74, 0.8) > 0.1, "a through the return");
    assert!(peak(0.87, 0.95) < 5e-3, "b is silent");
}

#[test]
fn two_sources_into_one_return_sum() {
    let project = |send_a: bool, send_b: bool| {
        let mut a = drum("a", &[1.0, 2.0]);
        let mut b = drum("b", &[1.5, 2.0]);
        if send_a {
            send(&mut a, "r", -3.0);
        }
        if send_b {
            send(&mut b, "r", -9.0);
        }
        play(&arrangement(vec![a, b, ret(Some(0.1))]), 1.6).0.left
    };
    let none = project(false, false);
    let wa = diff(&project(true, false), &none);
    let wb = diff(&project(false, true), &none);
    let both = diff(&project(true, true), &none);
    let err = both
        .iter()
        .zip(wa.iter().zip(&wb))
        .map(|(x, (a, b))| (x - a - b).abs())
        .fold(0f32, f32::max);
    assert!(peak_at(&wa).1 > 0.1 && peak_at(&wb).1 > 0.01);
    assert!(err < 1e-5, "the return's input is the sum ({err})");
}

#[test]
fn the_mix_is_bit_identical_whatever_slots_the_source_and_the_return_got() {
    let mut a = drum("a", &[1.0, 2.5]);
    send(&mut a, "r", -4.0);
    let arr = arrangement(vec![a, ret(Some(0.2))]);
    let (x, tx) = play(&arr, 1.6);
    // removing the source and undoing rebuilds every track: the two swap slots
    let (y, ty) = play_with(&arr, 1.6, |r| {
        r.e.edit(|d| d.remove_track("a"));
        r.e.edit(|d| d.perform_undo());
        r.e.wait_kits_ready();
    });
    let lower = |r: &Rig| r.e.track_slot("a").unwrap() < r.e.track_slot("r").unwrap();
    assert_ne!(lower(&x), lower(&y), "the two runs swap the slots");
    let (fx, fy) = ((tx * SR as f64) as usize, (ty * SR as f64) as usize);
    let n = (x.left.len() - fx).min(y.left.len() - fy);
    assert!(
        x.left[fx..fx + n] == y.left[fy..fy + n] && x.right[fx..fx + n] == y.right[fy..fy + n],
        "bit-identical renders"
    );
    assert!(peak_at(&x.left[fx..fx + n]).1 > 0.1);
}

fn export(arr: &Arrangement) -> AudioBuffer {
    let cache = PadBufferCache::new(SR, None, Arc::new(FsReader), Arc::new(TestFiles::default()));
    render_export(arr, SR, &cache, &NoSamples).unwrap()
}

#[test]
fn the_export_renders_sends_and_returns_like_playback() {
    let mut a = drum("a", &[1.0]);
    send(&mut a, "r", -6.0);
    let dry = export(&arrangement(vec![drum("a", &[1.0]), ret(None)]));
    let with = export(&arrangement(vec![a.clone(), ret(None)]));
    let wet = diff(&with.channels[0], &dry.channels[0]);
    assert_eq!(onset(&wet), onset(&dry.channels[0]), "same frame");
    // the same copy as in playback
    let (pw, pd) = wet_and_dry(-6.0);
    let play_ratio = peak_at(&diff(&pw, &pd)).1 / peak_at(&pd).1;
    let ratio = peak_at(&wet).1 / peak_at(&dry.channels[0]).1;
    assert!(
        (ratio / play_ratio - 1.0).abs() < 0.02,
        "{ratio} vs {play_ratio}"
    );
    // the echo of a delay return at the delay time, as in playback
    let with = export(&arrangement(vec![a.clone(), ret(Some(0.25))]));
    let dry = export(&arrangement(vec![drum("a", &[1.0]), ret(Some(0.25))]));
    // a fed delay return renders its echoes' tail on top
    let n = dry.channels[0].len();
    assert!(with.channels[0].len() > n);
    let wet = diff(&with.channels[0][..n], &dry.channels[0]);
    let delay = (peak_at(&wet).0 as f64 - peak_at(&dry.channels[0]).0 as f64) / SR as f64;
    assert!((delay - 0.25).abs() < 0.002, "{delay}");
    // a muted return takes its sends with it; a muted source sends nothing
    let mut muted_return = ret(None);
    muted_return.muted = true;
    let out = export(&arrangement(vec![a.clone(), muted_return]));
    let plain = export(&arrangement(vec![drum("a", &[1.0])]));
    assert_eq!(out.channels, plain.channels);
    let mut muted_source = a;
    muted_source.muted = true;
    let other = drum("b", &[2.0]);
    let out = export(&arrangement(vec![muted_source, other.clone(), ret(None)]));
    let plain = export(&arrangement(vec![other, ret(None)]));
    assert_eq!(out.channels, plain.channels);
}

#[test]
fn deleting_the_return_during_playback_leaves_the_dry_signal_intact() {
    let mut a = drum("a", &[1.0, 3.0]);
    send(&mut a, "r", 0.0);
    let arr = arrangement(vec![a, ret(Some(0.1))]);
    let mut r = rig(&arr);
    r.e.play();
    let t0 = r.time_of_beat(0.0);
    r.run_until(t0 + 1.0);
    r.e.edit(|d| d.remove_track("r"));
    assert!(
        r.e.doc().get_tracks()[0].sends.is_empty(),
        "the send went with it"
    );
    r.run_until(t0 + 1.8);
    let (dry, _) = play(&arrangement(vec![drum("a", &[1.0, 3.0])]), 1.8);
    assert!(r.left.iter().chain(&r.right).all(|v| v.is_finite()));
    // the hit on beat 3 (1.5 s) is the dry hit alone
    let (fa, fz) = (
        ((t0 + 1.2) * SR as f64) as usize,
        ((t0 + 1.8) * SR as f64) as usize,
    );
    let err = r.left[fa..fz]
        .iter()
        .zip(&dry.left[fa..fz])
        .map(|(x, y)| (x - y).abs())
        .fold(0f32, f32::max);
    assert!(peak_at(&dry.left[fa..fz]).1 > 0.1);
    assert!(err < 1e-6, "{err}");
    // and the first hit had its echo
    let echo =
        peak_at(&r.left[((t0 + 0.58) * SR as f64) as usize..((t0 + 0.65) * SR as f64) as usize]);
    assert!(echo.1 > 0.1);
}

#[test]
fn the_midi_export_leaves_return_tracks_out() {
    let mut a = drum("a", &[1.0]);
    send(&mut a, "r", 0.0);
    let with = crate::export::midi_export(&arrangement(vec![a, ret(None)])).unwrap();
    let plain = crate::export::midi_export(&arrangement(vec![drum("a", &[1.0])])).unwrap();
    assert_eq!(with, plain);
}

/// A return keeps the panning of what is sent to it: a hard-left source comes back on the left
/// only, in playback and in the export.
#[test]
fn a_return_keeps_the_panning_of_its_sources() {
    let mut a = drum("a", &[1.0]);
    a.pan = -1.0;
    send(&mut a, "r", 0.0);
    let mut dry_a = drum("a", &[1.0]);
    dry_a.pan = -1.0;
    let (with, _) = play(&arrangement(vec![a, ret(None)]), 1.0);
    let (dry, _) = play(&arrangement(vec![dry_a, ret(None)]), 1.0);
    let wet_l = peak_at(&diff(&with.left, &dry.left)).1;
    let wet_r = peak_at(&diff(&with.right, &dry.right)).1;
    assert!(wet_l > 0.05, "the return plays on the left ({wet_l})");
    assert!(
        wet_r < wet_l * 0.01,
        "and not on the right ({wet_r} vs {wet_l})"
    );
}
