//! Sidechain compression through the engine and the export: a held DC note on track "b" whose
//! compressor is keyed by track "a" (a 0.25 s sine burst on beat 1). Levels are output RMS in
//! dB against the same project with b's compressor off. Track "a" sits at −100 dB (or is
//! muted) so the output is b alone: the key is dry, before a's fader and mute.

use std::sync::Arc;

use mdaw_model::doc::ArrangementDoc;
use mdaw_model::types::KitState;
use mdaw_model::{Arrangement, PAD_COUNT, Track};
use serde_json::{Value, json};

use super::test_rig::*;
use super::{NoSamples, render_export};
use crate::buffers::{FsReader, PadBufferCache};

/// A kit whose every pad plays `/t/<name>`.
fn kit(name: &str) -> KitState {
    KitState {
        id: format!("kit-{name}"),
        name: name.into(),
        pads: (0..PAD_COUNT).map(|_| file_pad(name)).collect(),
        extra: Default::default(),
    }
}

/// A drum track playing pad 0 (`sample`) on each of `beats`.
fn drum(id: &str, sample: &str, beats: &[f64], volume: f64, muted: bool) -> Track {
    let notes: Vec<Value> = beats
        .iter()
        .map(|b| json!({"note": 36, "velocity": 1.0, "startBeat": b, "durationBeats": 0.25, "isDrum": true}))
        .collect();
    serde_json::from_value(json!({
        "id": id, "name": id,
        "instrument": {"type": "drums", "presetIndex": 0, "kit": kit(sample)},
        "regions": [{"id": format!("r-{id}"), "startBeat": 0, "lengthBeats": 8, "notes": notes}],
        "volume": volume, "pan": 0, "muted": muted, "solo": false, "color": "#f00"
    }))
    .unwrap()
}

/// b's compressor (−50 dB, 12:1, 3 ms / 100 ms), keyed by `key` (None: its own signal; `off`:
/// the compressor disabled).
fn compressor(t: &mut Track, key: Option<&str>, low_pass: bool, on: bool) {
    let c = &mut t.effects.get_or_insert_with(Default::default).compressor;
    (c.enabled, c.threshold, c.ratio, c.attack, c.release) = (on, -50.0, 12.0, 0.003, 0.1);
    c.sidechain = key.map(str::to_owned);
    c.sidechain_low_pass = low_pass;
}

fn arrangement(tracks: Vec<Track>) -> Arrangement {
    let mut a: Arrangement =
        serde_json::from_value(json!({"id": "p", "name": "x", "bpm": 120, "lengthBeats": 16}))
            .unwrap();
    a.tracks = tracks;
    a
}

/// The project: "a" plays `key_sample` on `key_beats`; "b" holds DC from beat 0.
struct Project {
    key_sample: &'static str,
    key_beats: Vec<f64>,
    key_muted: bool,
    /// b's compressor: keyed by a (and with the low-pass), or off.
    keyed: bool,
    low_pass: bool,
    /// b before a in the track list.
    b_first: bool,
}

impl Default for Project {
    fn default() -> Self {
        Self {
            key_sample: "low",
            key_beats: vec![1.0],
            key_muted: false,
            keyed: true,
            low_pass: false,
            b_first: false,
        }
    }
}

impl Project {
    fn arrangement(&self) -> Arrangement {
        let a = drum(
            "a",
            self.key_sample,
            &self.key_beats,
            if self.key_muted { 0.0 } else { -100.0 },
            self.key_muted,
        );
        let mut b = drum("b", "hold", &[0.0], 0.0, false);
        compressor(&mut b, Some("a"), self.low_pass, self.keyed);
        if !self.keyed {
            compressor(&mut b, None, false, false);
        }
        arrangement(if self.b_first { vec![b, a] } else { vec![a, b] })
    }

    fn rig(&self) -> Rig {
        let mut n = 0u64;
        let doc_ids = Box::new(move || {
            n += 1;
            format!("gen-{n}")
        });
        let mut doc = ArrangementDoc::with_id_generator(doc_ids);
        doc.load_project(&self.arrangement());
        let mut r = Rig::with_doc(doc);
        r.e.wait_kits_ready();
        r
    }

    /// Play from beat 0 for `seconds`; the start time.
    fn play(&self, seconds: f64) -> (Rig, f64) {
        let mut r = self.rig();
        r.e.play();
        let t0 = r.time_of_beat(0.0);
        r.run_until(t0 + seconds);
        (r, t0)
    }
}

fn db(x: f64) -> f64 {
    20.0 * x.log10()
}

/// Output level (dB) over [t0 + a, t0 + b).
fn level(r: &Rig, t0: f64, a: f64, b: f64) -> f64 {
    db(r.rms(t0 + a, t0 + b))
}

/// Before the key (beat 1 = 0.5 s), while it sounds, and 0.55 s after it ended.
const BEFORE: (f64, f64) = (0.2, 0.45);
const DURING: (f64, f64) = (0.6, 0.72);
const AFTER: (f64, f64) = (1.3, 1.5);

/// (before, during, after) in dB.
fn levels(r: &Rig, t0: f64) -> (f64, f64, f64) {
    (
        level(r, t0, BEFORE.0, BEFORE.1),
        level(r, t0, DURING.0, DURING.1),
        level(r, t0, AFTER.0, AFTER.1),
    )
}

/// The unducked reference: b's compressor off.
fn reference() -> f64 {
    let (r, t0) = Project {
        keyed: false,
        ..Project::default()
    }
    .play(1.6);
    let (before, during, after) = levels(&r, t0);
    assert!((before - during).abs() < 0.05 && (before - after).abs() < 0.05);
    assert!(before > -20.0, "b sounds ({before} dB)");
    before
}

#[test]
fn a_keyed_compressor_ducks_while_the_key_plays_and_recovers_after_the_release() {
    let reference = reference();
    let (r, t0) = Project::default().play(1.6);
    let (before, during, after) = levels(&r, t0);
    // a keyed compressor has no makeup: unity while the key is silent
    assert!((before - reference).abs() < 0.3, "{before} vs {reference}");
    let duck = during - reference;
    assert!((-40.0..-6.0).contains(&duck), "ducked by {duck} dB");
    assert!(
        (after - reference).abs() < 0.5,
        "recovered to {after} vs {reference}"
    );
}

#[test]
fn the_key_low_pass_lets_a_low_key_duck_and_mostly_ignores_a_high_one() {
    let duck = |sample, low_pass| {
        let (r, t0) = Project {
            key_sample: sample,
            low_pass,
            ..Project::default()
        }
        .play(0.8);
        let (before, during, _) = levels(&r, t0);
        during - before
    };
    let (low, high) = (duck("low", true), duck("high", true));
    assert!(
        low < -6.0,
        "a 60 Hz key ducks through the low-pass ({low} dB)"
    );
    assert!(
        high > -1.0,
        "a 6 kHz key barely ducks through it ({high} dB)"
    );
    let full = duck("high", false);
    assert!(
        full < -6.0,
        "the full-range key ducks on the 6 kHz burst ({full} dB)"
    );
}

#[test]
fn a_muted_source_still_keys() {
    let audible = Project::default().play(0.8);
    let muted = Project {
        key_muted: true,
        ..Project::default()
    }
    .play(0.8);
    let (b0, d0, _) = levels(&audible.0, audible.1);
    let (b1, d1, _) = levels(&muted.0, muted.1);
    assert!(d1 - b1 < -6.0, "ducked by {} dB", d1 - b1);
    assert!(
        (d1 - d0).abs() < 0.1 && (b1 - b0).abs() < 0.1,
        "{d1} / {d0}"
    );
}

/// a hits on beats 1 and 3; the key goes away on beat 2: the second hit no longer ducks.
fn second_hit_after(change: impl FnOnce(&mut Rig)) -> (f64, f64, f64) {
    let p = Project {
        key_beats: vec![1.0, 3.0],
        ..Project::default()
    };
    let mut r = p.rig();
    r.e.play();
    let t0 = r.time_of_beat(0.0);
    r.run_until(t0 + 1.0);
    change(&mut r);
    r.run_until(t0 + 1.9);
    let first = level(&r, t0, DURING.0, DURING.1) - level(&r, t0, BEFORE.0, BEFORE.1);
    let steady = level(&r, t0, 1.2, 1.4);
    let second = level(&r, t0, 1.6, 1.72);
    assert!(r.left.iter().chain(&r.right).all(|v| v.is_finite()));
    (first, steady, second)
}

#[test]
fn removing_the_source_track_or_the_key_stops_the_ducking() {
    for remove_track in [true, false] {
        let (first, steady, second) = second_hit_after(|r| {
            r.e.edit(|d| {
                if remove_track {
                    d.remove_track("a");
                } else {
                    d.set_track_sidechain("b", None);
                }
            });
        });
        assert!(first < -6.0, "the first hit ducks ({first} dB)");
        assert!(
            (second - steady).abs() < 0.3,
            "remove track {remove_track}: the second hit does not duck ({second} vs {steady})"
        );
        if remove_track {
            let doc = rig_doc_after_removal();
            assert_eq!(doc, None, "the reference is cleared");
        }
    }
}

/// b's sidechain after "a" is removed.
fn rig_doc_after_removal() -> Option<String> {
    let mut r = Project::default().rig();
    r.e.edit(|d| d.remove_track("a"));
    r.e.doc().get_tracks()[0]
        .effects
        .as_ref()
        .and_then(|e| e.compressor.sidechain.clone())
}

#[test]
fn the_export_ducks_like_playback_and_renders_a_muted_source() {
    let cache = PadBufferCache::new(SR, None, Arc::new(FsReader), Arc::new(TestFiles::default()));
    let render = |p: Project| render_export(&p.arrangement(), SR, &cache, &NoSamples).unwrap();
    let rms = |b: &mdaw_dsp::buffer::AudioBuffer, (a, z): (f64, f64)| {
        let (fa, fz) = ((a * SR as f64) as usize, (z * SR as f64) as usize);
        let s: f64 = b
            .channels
            .iter()
            .flat_map(|c| &c[fa..fz])
            .map(|v| (*v as f64).powi(2))
            .sum();
        db((s / (2 * (fz - fa)) as f64).sqrt())
    };
    let plain = render(Project {
        keyed: false,
        ..Project::default()
    });
    let reference = rms(&plain, BEFORE);
    assert!((rms(&plain, DURING) - reference).abs() < 0.05);
    for key_muted in [false, true] {
        let out = render(Project {
            key_muted,
            ..Project::default()
        });
        let (before, during, after) = (rms(&out, BEFORE), rms(&out, DURING), rms(&out, AFTER));
        assert!((before - reference).abs() < 0.3, "{before} vs {reference}");
        let duck = during - reference;
        assert!(
            (-40.0..-6.0).contains(&duck),
            "muted {key_muted}: {duck} dB"
        );
        assert!((after - reference).abs() < 0.5, "{after}");
    }
    // the export and playback agree on the ducking
    let (r, t0) = Project::default().play(0.8);
    let (pb, pd, _) = levels(&r, t0);
    let out = render(Project::default());
    let (eb, ed) = (rms(&out, BEFORE), rms(&out, DURING));
    assert!(
        ((pd - pb) - (ed - eb)).abs() < 0.5,
        "{} vs {}",
        pd - pb,
        ed - eb
    );
}

#[test]
fn the_result_does_not_depend_on_which_track_got_the_lower_slot() {
    let run = |b_first| {
        let p = Project {
            b_first,
            low_pass: true,
            ..Project::default()
        };
        let (r, t0) = p.play(1.6);
        let (a, b) = (r.e.track_slot("a").unwrap(), r.e.track_slot("b").unwrap());
        (r, t0, a < b)
    };
    let (x, tx, a_lower) = run(false);
    let (y, ty, a_lower_too) = run(true);
    assert_ne!(a_lower, a_lower_too, "the two runs swap the slots");
    assert_eq!(tx, ty);
    assert_eq!(x.left.len(), y.left.len());
    assert!(
        x.left == y.left && x.right == y.right,
        "bit-identical renders"
    );
    let (_, during, _) = levels(&x, tx);
    assert!(during - levels(&x, tx).0 < -6.0, "and it does duck");
}
