//! The master limiter and the loudness meter on the real engine + core (offline): the ceiling
//! holds in playback and in the export, off is the old output bit for bit, the export starts at
//! beat 0 with the same length, takes and captured notes account for the look-ahead, a switch
//! during playback does not jump, quiet material passes unchanged, and the meter reads.

use std::sync::Arc;

use mdaw_dsp::buffer::AudioBuffer;
use mdaw_model::types::SampleRef;
use mdaw_model::{InstrumentType, MasterSettings};

use super::render_export_with;
use super::test_rig::{Rig, SR};
use super::tests_io::{TestPlugins, feed_input, onset, rounded, run_with_input, tone_track};

/// The limiter's look-ahead at the rig's rate (240 frames).
fn la() -> usize {
    crate::fx::limiter::lookahead_frames(SR) as usize
}

fn ceiling(db: f64) -> f32 {
    10f64.powf(db / 20.0) as f32
}

fn peak(v: &[f32]) -> f32 {
    v.iter().fold(0f32, |m, x| m.max(x.abs()))
}

/// A sine with a spike every 50 ms (transients), `seconds` long, as a sample.
fn spiky_sine(amp: f32, hz: f32, seconds: f64) -> Arc<AudioBuffer> {
    let n = (seconds * SR as f64) as usize;
    let v = (0..n)
        .map(|i| {
            let s = (i as f32 / SR as f32 * 2.0 * std::f32::consts::PI * hz).sin() * amp;
            if i % 2400 < 2 { s + amp } else { s }
        })
        .collect();
    Arc::new(AudioBuffer::mono(SR, v))
}

/// An audio track playing `buffer` from beat 0, at `volume_db`.
fn audio_track(rig: &mut Rig, name: &str, buffer: Arc<AudioBuffer>, volume_db: f64) -> String {
    let seconds = buffer.duration();
    rig.samples
        .buffers
        .lock()
        .unwrap()
        .insert(name.into(), buffer);
    let t = rig.e.edit(|d| d.add_track(InstrumentType::Audio, 0)).id;
    let s = SampleRef {
        id: name.into(),
        name: name.into(),
        path: format!("/data/{name}.wav"),
        duration_seconds: seconds,
        sample_rate: SR as f64,
        channels: 1,
    };
    rig.e.edit(|d| {
        d.add_audio_region(&t, Some(&s), 0.0);
        d.set_track_volume(&t, volume_db);
    });
    t
}

/// Four loud tracks (spiky sines at +6 dB): far over any ceiling once summed.
fn hot_mix(rig: &mut Rig) {
    for (i, hz) in [110.0, 220.0, 330.0, 523.0].into_iter().enumerate() {
        audio_track(rig, &format!("hot{i}"), spiky_sine(0.6, hz, 1.5), 6.0);
    }
}

fn set_master(rig: &mut Rig, m: Option<MasterSettings>) {
    if let Some(m) = m {
        rig.e.edit(|d| {
            d.init_new_project_master();
            d.set_master_limiter(m.limiter);
            d.set_master_ceiling(m.ceiling_db);
        });
    }
}

fn export(rig: &Rig) -> AudioBuffer {
    render_export_with(
        rig.e.doc().get_arrangement(),
        SR,
        rig.e.cache(),
        &*rig.samples,
        &mut TestPlugins::default(),
    )
    .unwrap()
}

const ON: MasterSettings = MasterSettings {
    limiter: true,
    ceiling_db: -1.0,
};

#[test]
fn a_hot_mix_never_exceeds_the_ceiling_in_playback_or_in_the_export() {
    for db in [-1.0, -3.0, -0.1] {
        let mut rig = Rig::new();
        hot_mix(&mut rig);
        set_master(
            &mut rig,
            Some(MasterSettings {
                limiter: true,
                ceiling_db: db,
            }),
        );
        let c = ceiling(db);
        // (a switch on warms up and fades in over 15 ms before it limits: let it settle)
        rig.run(0.05);
        rig.e.play();
        rig.run(1.2);
        let live = peak(&rig.left).max(peak(&rig.right));
        assert!(live <= c, "{db} dB, playback: {live} > {c}");
        assert!(live > 0.97 * c, "it limits, it does not mute ({live})");
        if db < -0.5 {
            assert!(
                rig.e.limiter_reduction_db() > 0.5,
                "the reduction is published"
            );
        }
        let out = export(&rig);
        let file = peak(&out.channels[0]).max(peak(&out.channels[1]));
        assert!(file <= c, "{db} dB, export: {file} > {c}");
        assert!(file > 0.97 * c);
    }
    // without the limiter the same mix goes past the ceiling (the soft clip's 0.98)
    let mut rig = Rig::new();
    hot_mix(&mut rig);
    let out = export(&rig);
    assert!(peak(&out.channels[0]) > ceiling(-1.0) + 0.05);
}

/// A project without master settings (one saved before the limiter), one with the limiter
/// off, and one with it off at another ceiling render the same file bit for bit, live too.
#[test]
fn with_the_limiter_off_the_output_is_bit_identical() {
    let render = |m: Option<MasterSettings>| {
        let mut rig = Rig::new();
        hot_mix(&mut rig);
        // live: on for a while and off again first (the off path keeps no state)
        if m.is_some() {
            set_master(&mut rig, Some(ON));
        }
        rig.run(0.1);
        set_master(&mut rig, m);
        rig.run(0.1);
        let file = export(&rig);
        rig.e.play();
        rig.run(0.6);
        (file, rig.left[..20_000].to_vec())
    };
    let (old, old_live) = render(None);
    for m in [
        MasterSettings::OFF,
        MasterSettings {
            limiter: false,
            ceiling_db: -6.0,
        },
    ] {
        let (file, live) = render(Some(m));
        for c in 0..2 {
            assert!(
                file.channels[c]
                    .iter()
                    .zip(&old.channels[c])
                    .all(|(a, b)| a.to_bits() == b.to_bits()),
                "{m:?}: export channel {c}"
            );
        }
        assert!(
            live.iter()
                .zip(&old_live)
                .all(|(a, b)| a.to_bits() == b.to_bits())
        );
    }
}

/// (b) + (e): quiet material through the limiter is the plain export delayed by the
/// look-ahead, and the export drops that delay: the file starts at beat 0 (the tone's onset on
/// frame 0) with the same length, sample for sample the same as without the limiter.
#[test]
fn the_export_with_the_limiter_on_starts_at_beat_zero_with_the_same_length() {
    let render = |m: Option<MasterSettings>| {
        let mut rig = Rig::new();
        rig.e.set_plugin_factory(Box::new(TestPlugins::default()));
        tone_track(&mut rig, false);
        set_master(&mut rig, m);
        export(&rig)
    };
    let (plain, limited) = (render(None), render(Some(ON)));
    assert_eq!(limited.channels[0].len(), plain.channels[0].len());
    assert_eq!(onset(&limited.channels[0]), 0, "beat 0 is frame 0");
    assert_eq!(onset(&plain.channels[0]), 0);
    assert!(peak(&plain.channels[0]) < ceiling(-1.0), "quiet material");
    for c in 0..2 {
        assert!(
            limited.channels[c]
                .iter()
                .zip(&plain.channels[c])
                .all(|(a, b)| a.to_bits() == b.to_bits()),
            "channel {c}: quiet material passes unchanged"
        );
    }
}

/// (e) live: below the ceiling, the limiter only delays the mix by its look-ahead.
#[test]
fn quiet_material_plays_unchanged_apart_from_the_delay() {
    let play = |m: Option<MasterSettings>| {
        let mut rig = Rig::new();
        audio_track(&mut rig, "q", spiky_sine(0.2, 220.0, 1.0), -6.0);
        set_master(&mut rig, m);
        rig.run(0.05);
        let start = rig.left.len();
        rig.e.play();
        rig.run(0.5);
        rig.left[start..].to_vec()
    };
    let (plain, limited) = (play(None), play(Some(ON)));
    let (a, b) = (onset(&plain), onset(&limited));
    assert_eq!(b, a + la(), "the whole mix is the look-ahead later");
    let n = plain.len() - b;
    assert!(
        plain[a..a + n]
            .iter()
            .zip(&limited[b..])
            .all(|(x, y)| x.to_bits() == y.to_bits())
    );
}

#[test]
fn the_compensation_counts_the_look_ahead_while_the_limiter_is_on() {
    let mut rig = Rig::new();
    assert_eq!(rig.e.compensation_frames(), 0);
    set_master(&mut rig, Some(ON));
    assert_eq!(rig.e.compensation_frames(), la() as u32);
    rig.e.set_plugin_factory(Box::new(TestPlugins::default()));
    tone_track(&mut rig, true);
    assert_eq!(
        rig.e.compensation_frames(),
        la() as u32 + super::tests_io::DELAY_FRAMES
    );
    rig.e.edit(|d| d.set_master_limiter(false));
    assert_eq!(rig.e.compensation_frames(), super::tests_io::DELAY_FRAMES);
}

/// (c) The mix the player plays against comes out the look-ahead late: the take loses that
/// much from its start, like under plugin delay compensation.
#[test]
fn a_take_recorded_with_the_limiter_on_is_placed_that_much_earlier() {
    let take_len = |limited: bool| {
        let mut rig = Rig::new();
        let mut feed = feed_input(&mut rig);
        if limited {
            set_master(&mut rig, Some(ON));
        }
        let id = rig.e.edit(|d| d.add_track(InstrumentType::Audio, 0).id);
        rig.e.edit(|d| d.set_track_armed(&id, true));
        run_with_input(&mut rig, &mut feed, 0.1);
        rig.e.start_recording_to_track(Some(&id));
        run_with_input(&mut rig, &mut feed, 0.25);
        rig.e.stop();
        rig.e.take_recorded_audio().remove(0).channels[0].len()
    };
    assert_eq!(take_len(false) - take_len(true), la());
}

/// (c) Captured notes and hits move earlier by the look-ahead (in beats at 120 BPM), lengths
/// unchanged.
#[test]
fn a_song_note_recorded_with_the_limiter_on_lands_that_much_earlier() {
    let take = |limited: bool| {
        let mut rig = Rig::new();
        rig.e.set_plugin_factory(Box::new(TestPlugins::default()));
        let id = rig.e.edit(|d| d.add_track(InstrumentType::Synth, 1).id);
        if limited {
            set_master(&mut rig, Some(ON));
        }
        rig.e.edit(|d| d.arm_track_for_recording(Some(&id)));
        rig.e.start_recording_to_track(Some(&id));
        rig.run(0.01);
        rig.hit_at_beat(1.0, 3, 0.7);
        let t = rig.time_of_beat(2.0);
        rig.live.capture_synth_note(60.0, 0.9, true, Some(t));
        rig.live
            .capture_synth_note(60.0, 0.0, false, Some(t + 0.75));
        rig.run_until(t + 1.0);
        rounded(&rig.e.stop_recording_to_track().unwrap().notes)
    };
    assert_eq!(take(false), [(39.0, 1.0, 0.25), (60.0, 2.0, 1.5)]);
    let s = la() as f64 / SR as f64 * 2.0;
    let r = |x: f64| (x * 1e6).round() / 1e6;
    assert_eq!(
        take(true),
        [(39.0, r(1.0 - s), 0.25), (60.0, r(2.0 - s), 1.5)]
    );
}

/// (d) Switching the limiter on and off while a track plays crossfades: no sample-to-sample
/// step beyond the material's own plus a small bound. Hot and quiet material.
#[test]
fn toggling_the_limiter_during_playback_does_not_jump() {
    for (amp, vol) in [(0.3f32, -6.0), (0.9, 6.0)] {
        let mut rig = Rig::new();
        // a plain sine (no spikes): its own largest step is small and known
        let n = (3.0 * SR as f64) as usize;
        let hz = 150.0f32;
        let v = (0..n)
            .map(|i| (i as f32 / SR as f32 * 2.0 * std::f32::consts::PI * hz).sin() * amp)
            .collect();
        audio_track(&mut rig, "s", Arc::new(AudioBuffer::mono(SR, v)), vol);
        rig.e.play();
        rig.run(0.3);
        let from = rig.left.len();
        let own = rig.left[from - 4800..from]
            .windows(2)
            .map(|w| (w[1] - w[0]).abs())
            .fold(0f32, f32::max);
        for on in [true, false, true, false] {
            rig.e.edit(|d| {
                if d.get_master() == MasterSettings::OFF && on {
                    d.init_new_project_master();
                } else {
                    d.set_master_limiter(on);
                }
            });
            rig.run(0.2);
        }
        let worst = rig.left[from..]
            .windows(2)
            .map(|w| (w[1] - w[0]).abs())
            .fold(0f32, f32::max);
        eprintln!("toggle (amp {amp}, {vol} dB): worst step {worst:.4}, the material's {own:.4}");
        assert!(worst < own + 0.02, "{worst} vs {own}");
    }
}

/// The loudness meter reads the master (the K-weighted sine reads about its level), the peak
/// holds, and playback starting resets the integrated value.
#[test]
fn the_loudness_meter_reads_the_master_and_resets_when_playback_starts() {
    let mut rig = Rig::new();
    // a 1 kHz sine at −20 dBFS on an audio track at unity
    let n = (4.0 * SR as f64) as usize;
    let a = 10f32.powf(-20.0 / 20.0);
    let v = (0..n)
        .map(|i| (i as f32 / SR as f32 * 2.0 * std::f32::consts::PI * 1000.0).sin() * a)
        .collect();
    audio_track(&mut rig, "k", Arc::new(AudioBuffer::mono(SR, v)), 0.0);
    let start = rig.left.len();
    rig.e.play();
    rig.run(3.5);
    let r = rig.e.loudness();
    // the live meter reads what the offline measurement of the same output reads (its hops
    // start with the playback: the start resets them)
    let out = AudioBuffer {
        sample_rate: SR,
        channels: vec![rig.left[start..].to_vec(), rig.right[start..].to_vec()],
    };
    let offline = crate::fx::loudness::measure(&out);
    eprintln!("engine loudness: {r:?}, offline: {offline:?}");
    assert!((r.integrated - offline.integrated).abs() < 0.01, "{r:?}");
    assert!((r.peak_db - offline.peak_db).abs() < 1e-6, "{r:?}");
    assert!(
        (r.short_term - r.integrated).abs() < 0.3,
        "a steady sine: {r:?}"
    );
    // the sine after the strip and the master drive is around −21 dBFS
    assert!((r.peak_db + 21.0).abs() < 0.5, "{r:?}");
    assert!((r.integrated + 21.5).abs() < 1.0, "{r:?}");
    rig.e.stop();
    rig.run(0.2);
    rig.e.play();
    rig.run(0.05);
    let r = rig.e.loudness();
    assert_eq!(r.integrated, f64::NEG_INFINITY, "reset by the start: {r:?}");
    rig.run(1.0);
    assert!(rig.e.loudness().integrated.is_finite());
    rig.e.reset_loudness();
    rig.run(0.01);
    assert_eq!(rig.e.loudness().integrated, f64::NEG_INFINITY);
}
