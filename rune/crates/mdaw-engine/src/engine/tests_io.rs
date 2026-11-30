//! Live input, arming, hosted plugins and audio takes on the real engine + core (offline).

use std::sync::{Arc, Mutex};

use mdaw_model::{InstrumentType, PluginSlot, TrackInput};

use super::test_rig::{Rig, SR};
use super::{TransportState, render_export_with};
use crate::io::{InputFeed, input_pair};
use crate::plugin::test_support::{Call, Delay, Probe};
use crate::plugin::{PluginFactory, PluginProcessor};

type Log = Arc<Mutex<Vec<Call>>>;

/// Plugins named "gain" (an effect: ×0.5), "tone" (an instrument: +0.25 while a note is
/// down) and "delay" (a pure delay of [`DELAY_FRAMES`] that reports that latency; the factory
/// reports `latency_now` for it once set); anything else is "not installed". Logs per plugin
/// instance id.
#[derive(Default)]
pub(super) struct TestPlugins {
    logs: Arc<Mutex<Vec<(String, Log)>>>,
    offline: Arc<Mutex<Vec<String>>>,
    latency_now: Arc<Mutex<Option<u32>>>,
}

/// The "delay" test plugin's latency.
pub(super) const DELAY_FRAMES: u32 = 300;

impl TestPlugins {
    fn make(&self, p: &PluginSlot) -> Option<Box<dyn PluginProcessor>> {
        let (probe, log) = match p.name.as_str() {
            "gain" => Probe::effect(0.5),
            "tone" => Probe::instrument(0.25),
            "delay" => return Some(Box::new(Delay::new(DELAY_FRAMES))),
            _ => return None,
        };
        self.logs.lock().unwrap().push((p.id.clone(), log));
        Some(Box::new(probe))
    }
}

impl PluginFactory for TestPlugins {
    fn processor(&mut self, p: &PluginSlot, _: u32) -> Option<Box<dyn PluginProcessor>> {
        self.make(p)
    }
    fn offline_processor(&mut self, p: &PluginSlot, _: u32) -> Option<Box<dyn PluginProcessor>> {
        self.offline.lock().unwrap().push(p.id.clone());
        self.make(p)
    }
    fn latency(&mut self, p: &PluginSlot, _: u32) -> Option<u32> {
        (p.name == "delay")
            .then(|| *self.latency_now.lock().unwrap())
            .flatten()
    }
}

pub(super) fn plugin(id: &str, name: &str) -> PluginSlot {
    PluginSlot {
        id: id.to_owned(),
        format: "au".into(),
        kind: if name == "tone" { "aumu" } else { "aufx" }.into(),
        subtype: "test".into(),
        manufacturer: "mdaw".into(),
        name: name.to_owned(),
        vendor: String::new(),
        bypassed: false,
        state: None,
        extra: Default::default(),
    }
}

/// A two-channel input: channel 0 a DC of 0.5, channel 1 of −0.25.
pub(super) fn feed_input(rig: &mut Rig) -> InputFeed {
    let (feed, source) = input_pair(2, 128, SR);
    rig.e.set_input_source(Some(source));
    feed
}

/// Render `seconds`, pushing one input block before every quantum (as a device would).
pub(super) fn run_with_input(rig: &mut Rig, feed: &mut InputFeed, seconds: f64) {
    let quanta = ((seconds * SR as f64) / 128.0).ceil() as usize;
    let block: Vec<f32> = (0..128).flat_map(|_| [0.5f32, -0.25]).collect();
    for _ in 0..quanta {
        feed.push_interleaved(&block);
        rig.run(128.0 / SR as f64);
    }
}

/// The track's fader at unity and no pan, so the output is the slot's signal through the strip.
fn unity(rig: &mut Rig, id: &str) {
    rig.e.edit(|d| d.set_track_volume(id, 0.0));
}

fn tail(v: &[f32]) -> f32 {
    v[v.len() - 64]
}

#[test]
fn an_armed_audio_track_is_heard_through_its_inserts_and_silent_when_disarmed() {
    let mut rig = Rig::new();
    let mut feed = feed_input(&mut rig);
    let id = rig.e.edit(|d| d.add_track(InstrumentType::Audio, 0).id);
    unity(&mut rig, &id);
    run_with_input(&mut rig, &mut feed, 0.2);
    assert_eq!(rig.rms(0.0, 0.2), 0.0, "not armed: the input is not heard");

    rig.e.edit(|d| d.set_track_armed(&id, true));
    run_with_input(&mut rig, &mut feed, 0.3);
    let dry = tail(&rig.left);
    assert!(dry > 0.2, "armed: input 1 is heard ({dry})");
    assert!(
        (tail(&rig.left) - tail(&rig.right)).abs() < 1e-3,
        "a mono input sits in the centre"
    );

    // an insert halves it
    rig.e.set_plugin_factory(Box::new(TestPlugins::default()));
    rig.e
        .edit(|d| d.add_track_plugin(&id, plugin("p1", "gain")));
    run_with_input(&mut rig, &mut feed, 0.3);
    let wet = tail(&rig.left);
    assert!((wet / dry - 0.5).abs() < 0.02, "{wet} vs {dry}");
    // bypassed: dry again; a plugin that is not installed is skipped
    rig.e.edit(|d| {
        d.set_track_plugin_bypassed(&id, "p1", true);
        d.add_track_plugin(&id, plugin("p2", "missing"));
    });
    run_with_input(&mut rig, &mut feed, 0.3);
    assert!((tail(&rig.left) / dry - 1.0).abs() < 0.02);

    // a stereo pair: left = input 1, right = input 2
    rig.e.edit(|d| {
        d.set_track_input(
            &id,
            TrackInput {
                channel: 0,
                stereo: true,
            },
        )
    });
    run_with_input(&mut rig, &mut feed, 0.3);
    assert!(tail(&rig.left) > 0.2 && tail(&rig.right) < -0.1);

    rig.e.edit(|d| d.set_track_armed(&id, false));
    run_with_input(&mut rig, &mut feed, 0.3);
    assert!(tail(&rig.left).abs() < 1e-3, "disarmed: silent again");
    // removing the armed track leaves nothing behind
    rig.e.edit(|d| d.set_track_armed(&id, true));
    rig.e.edit(|d| d.remove_track(&id));
    run_with_input(&mut rig, &mut feed, 0.2);
    assert_eq!(tail(&rig.left), 0.0);
}

#[test]
fn keys_play_the_armed_synth_tracks_else_the_first_synth_track_else_the_live_synth() {
    let mut rig = Rig::new();
    let targets = rig.e.synth_targets();
    let live = rig.e.live_synth_slot();
    let mut seen = Vec::new();
    targets.for_each(|s| seen.push(s));
    assert_eq!(seen, vec![live]);

    let a = rig.e.edit(|d| d.add_track(InstrumentType::Synth, 1).id);
    let b = rig.e.edit(|d| d.add_track(InstrumentType::Synth, 2).id);
    let audio = rig.e.edit(|d| d.add_track(InstrumentType::Audio, 0).id);
    rig.e.edit(|d| {
        d.set_track_armed(&a, true);
        d.set_track_armed(&b, true);
        d.set_track_armed(&audio, true);
    });
    let (sa, sb) = (rig.e.track_slot(&a).unwrap(), rig.e.track_slot(&b).unwrap());
    assert_eq!(targets.armed(), vec![sa, sb], "audio tracks take no keys");
    assert_eq!(rig.e.doc().get_armed_track_id(), Some(b.as_str()));

    // an instrument change rebuilds the track in (possibly) another slot: the keys follow
    rig.e.edit(|d| d.set_track_armed(&a, false));
    assert_eq!(targets.armed(), vec![sb]);
    rig.e.edit(|d| d.remove_track(&b));
    assert_eq!(rig.e.doc().armed_track_ids(), vec![audio.as_str()]);
    // no synth track armed: the keys play the project's first synth track
    assert_eq!(targets.armed(), vec![rig.e.track_slot(&a).unwrap()]);
    // no synth track at all: the live synth again
    rig.e.edit(|d| d.remove_track(&a));
    assert!(targets.armed().is_empty());
}

#[test]
fn song_recording_records_the_armed_audio_tracks_input_from_the_transport_start() {
    let mut rig = Rig::new();
    let mut feed = feed_input(&mut rig);
    let id = rig.e.edit(|d| d.add_track(InstrumentType::Audio, 0).id);
    rig.e.edit(|d| d.set_track_armed(&id, true));
    // prime the input, then record 0.5 s
    run_with_input(&mut rig, &mut feed, 0.1);
    rig.e.set_cue(2.0);
    rig.e.start_recording_to_track(None);
    assert_eq!(rig.e.get_state(), TransportState::Recording);
    assert_eq!(rig.e.recording_audio_tracks(), vec![(id.as_str(), 2.0)]);
    run_with_input(&mut rig, &mut feed, 0.5);
    assert!(!rig.e.live_take_peaks(&id).is_empty());
    assert_eq!(
        rig.e.stop_recording_to_track(),
        None,
        "no note track: no region here"
    );
    assert_eq!(rig.e.get_state(), TransportState::Stopped);

    let takes = rig.e.take_recorded_audio();
    assert_eq!(takes.len(), 1);
    let t = &takes[0];
    assert_eq!(
        (t.track_id.as_str(), t.start_beat, t.sample_rate),
        (id.as_str(), 2.0, SR)
    );
    assert_eq!(t.channels.len(), 1, "a mono input records one channel");
    let frames = t.channels[0].len() as f64;
    assert!(
        (frames - 0.5 * SR as f64).abs() <= 256.0,
        "about half a second ({frames} frames)"
    );
    assert!(
        t.channels[0].iter().all(|v| (*v - 0.5).abs() < 1e-6),
        "the dry input"
    );
    assert_eq!(t.dropped_frames, 0);
    assert!(rig.e.take_recorded_audio().is_empty());
    assert!(rig.e.recording_audio_tracks().is_empty());
}

#[test]
fn latency_compensation_moves_a_take_earlier() {
    let take_len = |latency: f64| {
        let mut rig = Rig::new();
        let mut feed = feed_input(&mut rig);
        let id = rig.e.edit(|d| d.add_track(InstrumentType::Audio, 0).id);
        rig.e.edit(|d| {
            d.set_track_armed(&id, true);
            d.set_track_input(
                &id,
                TrackInput {
                    channel: 0,
                    stereo: true,
                },
            );
        });
        rig.e.set_record_latency(latency);
        run_with_input(&mut rig, &mut feed, 0.1);
        rig.e.start_recording_to_track(None);
        run_with_input(&mut rig, &mut feed, 0.25);
        rig.e.stop();
        let t = rig.e.take_recorded_audio().remove(0);
        assert_eq!(t.channels.len(), 2);
        assert!(t.channels[1].iter().all(|v| (*v + 0.25).abs() < 1e-6));
        t.channels[0].len()
    };
    // The first 10 ms captured after the transport start were played before it: cut. The last
    // thing captured was played 10 ms before the stop, so the take is that much shorter.
    assert_eq!(take_len(0.0) - take_len(0.010), 480);
}

#[test]
fn a_note_track_and_audio_tracks_record_together_and_the_song_plays_meanwhile() {
    let mut rig = Rig::new();
    let mut feed = feed_input(&mut rig);
    let drums = rig.drum_track();
    // a pattern hit on beat 1 that must be heard while recording
    rig.e.edit(|d| d.toggle_step(&drums, 0, 4, 0.25, None));
    let synth = rig.e.edit(|d| d.add_track(InstrumentType::Synth, 1).id);
    let audio = rig.e.edit(|d| d.add_track(InstrumentType::Audio, 0).id);
    rig.e.edit(|d| {
        d.set_track_armed(&synth, true);
        d.set_track_armed(&audio, true);
        d.set_track_mute(&audio, true);
    });
    run_with_input(&mut rig, &mut feed, 0.1);
    rig.e.start_recording_to_track(None);
    assert_eq!(rig.e.get_recording_track_id(), Some(synth.as_str()));
    let t0 = rig.now();
    rig.e.capture_note_on(60.0, 0.8, None);
    run_with_input(&mut rig, &mut feed, 0.2);
    rig.e.capture_note_off(60.0, None);
    run_with_input(&mut rig, &mut feed, 0.6);
    assert!(
        rig.pattern_hits()
            .iter()
            .any(|(t, _, at)| *t == drums && *at > t0),
        "the drum pattern plays during the recording"
    );
    let region = rig.e.stop_recording_to_track().expect("the notes' region");
    assert_eq!(region.notes.len(), 1);
    assert_eq!(rig.e.take_recorded_audio().len(), 1);
}

#[test]
fn a_plugin_instrument_plays_the_tracks_notes_and_the_keys() {
    let mut rig = Rig::new();
    let plugins = TestPlugins::default();
    let logs = plugins.logs.clone();
    rig.e.set_plugin_factory(Box::new(plugins));
    let id = rig.e.edit(|d| d.add_track(InstrumentType::Synth, 3).id);
    unity(&mut rig, &id);
    rig.e
        .edit(|d| d.set_track_plugin_instrument(&id, Some(plugin("inst", "tone"))));
    assert_eq!(rig.e.doc().get_tracks()[0].name, "tone");
    rig.e.preview_note(&id, 64.0, 0.8, 0.1);
    rig.run(0.05);
    assert!(tail(&rig.left) > 0.1, "the plugin's output reaches the mix");
    rig.run(0.2);
    assert!(
        tail(&rig.left).abs() < 1e-3,
        "released after the preview length"
    );
    let log = logs.lock().unwrap().last().unwrap().1.clone();
    let midi: Vec<Call> = log
        .lock()
        .unwrap()
        .iter()
        .filter(|c| matches!(c, Call::Midi(..)))
        .cloned()
        .collect();
    assert!(matches!(midi[0], Call::Midi(0x90, 64, 102, _)));
    assert!(matches!(midi[1], Call::Midi(0x80, 64, 0, _)));

    // a plugin that is not installed: the built-in preset plays instead
    rig.e
        .edit(|d| d.set_track_plugin_instrument(&id, Some(plugin("gone", "missing"))));
    rig.e.preview_note(&id, 64.0, 0.8, 0.1);
    rig.run(0.05);
    assert!(rig.rms(rig.now() - 0.04, rig.now()) > 0.0);
    // and back to the preset
    rig.e.edit(|d| d.set_track_plugin_instrument(&id, None));
    assert!(rig.e.doc().get_tracks()[0].instrument.plugin.is_none());
}

#[test]
fn export_renders_plugins_with_fresh_offline_processors() {
    let mut rig = Rig::new();
    let id = rig.e.edit(|d| d.add_track(InstrumentType::Synth, 3).id);
    rig.e.edit(|d| {
        d.set_track_volume(&id, 0.0);
        d.set_track_plugin_instrument(&id, Some(plugin("inst", "tone")));
        d.add_track_plugin(&id, plugin("fx", "gain"));
        d.add_track_plugin(&id, plugin("off", "gain"));
        d.set_track_plugin_bypassed(&id, "off", true);
        let notes = vec![mdaw_model::RegionNote {
            note: 60.0,
            velocity: 0.8,
            start_beat: 0.0,
            duration_beats: 1.0,
            is_drum: false,
        }];
        d.add_region(
            &id,
            mdaw_model::Region {
                id: "r".into(),
                start_beat: 0.0,
                length_beats: 4.0,
                notes,
                color: None,
                name: None,
                audio: None,
                extra: Default::default(),
            },
        );
    });
    let mut plugins = TestPlugins::default();
    let offline = plugins.offline.clone();
    let out = render_export_with(
        rig.e.doc().get_arrangement(),
        SR,
        rig.e.cache(),
        &*rig.samples,
        &mut plugins,
    )
    .unwrap();
    assert_eq!(*offline.lock().unwrap(), vec!["fx", "inst"]);
    // 0.25 from the instrument, halved by the insert, through the strip and the master bus
    let at = (0.25 * SR as f64) as usize;
    assert!(out.channels[0][at] > 0.05, "{}", out.channels[0][at]);
    let after = (0.75 * SR as f64) as usize;
    assert!(out.channels[0][after].abs() < 1e-3, "the note ended");
}

/// The track's chain order reaches the core, plugins included: a ×0.5 plugin before the
/// distortion is not the same as after it, and the default (no saved order) is plugins first.
#[test]
fn the_chain_order_places_plugins_among_the_built_in_effects() {
    use mdaw_model::doc::{ChainItem, EffectName};
    let level = |reorder: bool| {
        let mut rig = Rig::new();
        rig.e.set_plugin_factory(Box::new(TestPlugins::default()));
        let mut feed = feed_input(&mut rig);
        let id = rig.e.edit(|d| d.add_track(InstrumentType::Audio, 0).id);
        rig.e.edit(|d| {
            d.set_track_armed(&id, true);
            d.add_track_plugin(&id, plugin("p1", "gain"));
            let on = serde_json::json!({"enabled": true, "amount": 0.9, "wet": 1.0});
            d.set_track_effect(&id, EffectName::Distortion, on.as_object().unwrap());
        });
        // "Add" put the plugin at the end of the chain: start from plugins first.
        let first = [
            ChainItem::Plugin("p1".into()),
            ChainItem::Effect(EffectName::Distortion),
        ];
        rig.e
            .edit(|d| d.set_track_chain(&id, &first, "Reorder Effects"));
        if reorder {
            let swapped = [first[1].clone(), first[0].clone()];
            rig.e
                .edit(|d| d.set_track_chain(&id, &swapped, "Reorder Effects"));
            assert_eq!(
                rig.e.doc().get_tracks()[0].fx_order[..2],
                ["distortion", "plugin:p1"]
            );
        }
        run_with_input(&mut rig, &mut feed, 0.5);
        let slot = rig.e.track_slot(&id).unwrap();
        rig.e.shared().slot_mean_square(slot)
    };
    let (plugin_first, distortion_first) = (level(false), level(true));
    assert!(plugin_first > 0.0 && distortion_first > 0.0);
    let ratio = distortion_first / plugin_first;
    assert!(
        !(0.9..1.1).contains(&ratio),
        "both orders sound the same ({plugin_first} vs {distortion_first})"
    );
}

/// A synth track playing the "tone" plugin instrument at unity, optionally through the "delay"
/// insert, with one note on beats 0..1.
pub(super) fn tone_track(rig: &mut Rig, delayed: bool) -> String {
    let id = rig.e.edit(|d| d.add_track(InstrumentType::Synth, 3).id);
    let n = rig.e.doc().get_tracks().len();
    rig.e.edit(|d| {
        d.set_track_volume(&id, 0.0);
        d.set_track_plugin_instrument(&id, Some(plugin(&format!("inst{n}"), "tone")));
        if delayed {
            d.add_track_plugin(&id, plugin(&format!("delay{n}"), "delay"));
        }
        let notes = vec![mdaw_model::RegionNote {
            note: 60.0,
            velocity: 0.8,
            start_beat: 0.0,
            duration_beats: 1.0,
            is_drum: false,
        }];
        d.add_region(
            &id,
            mdaw_model::Region {
                id: format!("r{n}"),
                start_beat: 0.0,
                length_beats: 4.0,
                notes,
                color: None,
                name: None,
                audio: None,
                extra: Default::default(),
            },
        );
    });
    id
}

/// The first non-zero frame of `v`.
pub(super) fn onset(v: &[f32]) -> usize {
    v.iter().position(|x| x.abs() > 1e-6).expect("a sound")
}

/// The largest difference of two signals over `frames` frames.
fn max_diff(a: &[f32], b: &[f32], frames: usize) -> f32 {
    a[..frames]
        .iter()
        .zip(&b[..frames])
        .map(|(x, y)| (x - y).abs())
        .fold(0f32, f32::max)
}

/// Live playback of two "tone" tracks (the first behind the "delay" insert when `delayed`)
/// whose notes start in the same quantum: the rig, the output from that quantum on and the
/// tracks' ids.
fn play_two_tones(delayed: bool) -> (Rig, Vec<f32>, [String; 2]) {
    let mut rig = Rig::new();
    rig.e.set_plugin_factory(Box::new(TestPlugins::default()));
    let ids = [tone_track(&mut rig, delayed), tone_track(&mut rig, false)];
    rig.run(0.05);
    let start = rig.left.len();
    for id in &ids {
        rig.e.preview_note(id, 64.0, 0.8, 0.2);
    }
    rig.run(0.1);
    let out = rig.left[start..].to_vec();
    (rig, out, ids)
}

#[test]
fn live_playback_lines_up_a_track_behind_a_latent_insert_with_the_others() {
    let (_, plain, _) = play_two_tones(false);
    let (mut rig, late, [id, other]) = play_two_tones(true);
    assert_eq!(rig.e.compensation_frames(), DELAY_FRAMES);
    let (a, b) = (onset(&plain), onset(&late));
    assert_eq!(
        b,
        a + DELAY_FRAMES as usize,
        "the whole mix is 300 frames later"
    );
    // and both tracks start on that frame: the same sound as without the plugin
    assert!(max_diff(&plain[a..], &late[b..], 2000) < 1e-6);

    // the plugin bypassed: no compensation, the mix is on time again
    let plugin_id = rig.e.doc().get_tracks()[0].plugins[0].id.clone();
    rig.e
        .edit(|d| d.set_track_plugin_bypassed(&id, &plugin_id, true));
    assert_eq!(rig.e.compensation_frames(), 0);
    rig.run(0.3);
    let start = rig.left.len();
    rig.e.preview_note(&id, 64.0, 0.8, 0.2);
    rig.e.preview_note(&other, 64.0, 0.8, 0.2);
    rig.run(0.1);
    assert_eq!(onset(&rig.left[start..]), a);
}

#[test]
fn a_plugin_that_changes_its_latency_is_compensated_again() {
    let mut rig = Rig::new();
    let plugins = TestPlugins::default();
    let latency_now = plugins.latency_now.clone();
    rig.e.set_plugin_factory(Box::new(plugins));
    tone_track(&mut rig, true);
    assert_eq!(rig.e.compensation_frames(), DELAY_FRAMES);
    *latency_now.lock().unwrap() = Some(1000);
    // the factory is polled every LATENCY_POLL_TICKS UI frames
    rig.run(super::io::LATENCY_POLL_TICKS as f64 * 128.0 / SR as f64 + 0.01);
    assert_eq!(rig.e.compensation_frames(), 1000);
    *latency_now.lock().unwrap() = Some(0);
    rig.run(super::io::LATENCY_POLL_TICKS as f64 * 128.0 / SR as f64 + 0.01);
    assert_eq!(rig.e.compensation_frames(), 0);
}

#[test]
fn export_lines_up_a_track_behind_a_latent_insert_and_starts_at_beat_zero() {
    let render = |delayed: bool| {
        let mut rig = Rig::new();
        tone_track(&mut rig, delayed);
        tone_track(&mut rig, false);
        render_export_with(
            rig.e.doc().get_arrangement(),
            SR,
            rig.e.cache(),
            &*rig.samples,
            &mut TestPlugins::default(),
        )
        .unwrap()
    };
    let (plain, late) = (render(false), render(true));
    let n = plain.channels[0].len();
    assert_eq!(late.channels[0].len(), n);
    assert_eq!(
        onset(&late.channels[0]),
        0,
        "beat 0 is the file's first frame"
    );
    // the delay plugin only delays: compensated (both tracks on the same frame, the
    // compensation dropped from the start), the export is the plain one
    for c in 0..2 {
        let diff = max_diff(&plain.channels[c], &late.channels[c], n);
        assert!(diff < 1e-6, "{diff}");
    }
}

#[test]
fn a_take_recorded_under_compensation_is_placed_that_much_earlier() {
    let take_len = |compensated: bool| {
        let mut rig = Rig::new();
        rig.e.set_plugin_factory(Box::new(TestPlugins::default()));
        let mut feed = feed_input(&mut rig);
        if compensated {
            tone_track(&mut rig, true);
        }
        let id = rig.e.edit(|d| d.add_track(InstrumentType::Audio, 0).id);
        rig.e.edit(|d| d.set_track_armed(&id, true));
        run_with_input(&mut rig, &mut feed, 0.1);
        rig.e.start_recording_to_track(Some(&id));
        run_with_input(&mut rig, &mut feed, 0.25);
        rig.e.stop();
        rig.e.take_recorded_audio().remove(0).channels[0].len()
    };
    // The mix came out 300 frames late: what was captured in the first 300 frames after the
    // start was played before the player heard the start.
    assert_eq!(take_len(false) - take_len(true), DELAY_FRAMES as usize);
}

// --- Recording under delay compensation ---------------------------------------------------

/// The "delay" plugin's compensation in beats at the rig's 120 BPM (300 frames).
const SHIFT_BEATS: f64 = DELAY_FRAMES as f64 / SR as f64 * 2.0;

pub(super) fn rounded(notes: &[mdaw_model::RegionNote]) -> Vec<(f64, f64, f64)> {
    let r = |x: f64| (x * 1e6).round() / 1e6;
    notes
        .iter()
        .map(|n| (n.note, r(n.start_beat), r(n.duration_beats)))
        .collect()
}

/// A Song recording on a synth track (behind the latent "delay" insert when `compensated`): a
/// pad hit on beat 1 and a live synth note (MIDI path) on beats 2..3.5.
fn song_take(compensated: bool) -> Vec<(f64, f64, f64)> {
    let mut rig = Rig::new();
    rig.e.set_plugin_factory(Box::new(TestPlugins::default()));
    let id = rig.e.edit(|d| d.add_track(InstrumentType::Synth, 1).id);
    if compensated {
        rig.e
            .edit(|d| d.add_track_plugin(&id, plugin("lat", "delay")));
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
    let region = rig.e.stop_recording_to_track().unwrap();
    rounded(&region.notes)
}

#[test]
fn a_song_note_recorded_under_compensation_lands_that_much_earlier_with_its_length() {
    let plain = song_take(false);
    assert_eq!(plain, [(39.0, 1.0, 0.25), (60.0, 2.0, 1.5)]);
    let late = song_take(true);
    let s = (SHIFT_BEATS * 1e6).round() / 1e6;
    assert_eq!(late, [(39.0, 1.0 - s, 0.25), (60.0, 2.0 - s, 1.5)]);
}

#[test]
fn a_punch_hit_captured_just_after_the_loop_start_wraps_to_the_loop_end() {
    let take = |compensated: bool| {
        let mut rig = Rig::new();
        rig.e.set_plugin_factory(Box::new(TestPlugins::default()));
        let id = rig.drum_track();
        if compensated {
            rig.e
                .edit(|d| d.add_track_plugin(&id, plugin("lat", "delay")));
        }
        rig.e.edit(|d| {
            d.set_loop_enabled(true);
            d.set_loop_markers(4.0, 8.0);
        });
        rig.e.start_recording_to_track(Some(&id));
        rig.run(0.01);
        rig.hit_at_beat(8.005, 1, 0.8); // second pass, 0.005 after the loop start
        let region = rig.e.stop_recording_to_track().unwrap();
        rounded(&region.notes)
    };
    assert_eq!(take(false), [(37.0, 0.005, 0.25)]);
    let at = ((4.005 - SHIFT_BEATS) * 1e6).round() / 1e6;
    assert_eq!(take(true), [(37.0, at, 0.25)], "heard before the wrap");
}

/// A loop take (1 bar, quantize off) on the drum track (behind the latent "delay" insert when
/// `compensated`): one-shot hits at 0.5 and 4.005 (just after the second pass's loop start),
/// gate pad 2 held 1.5 → 2.5 and 7.5 → 8.5 (across a wrap). The pattern as (pad, start, length).
fn loop_take(compensated: bool) -> Vec<(f64, f64, f64)> {
    let mut rig = Rig::new();
    rig.e.set_plugin_factory(Box::new(TestPlugins::default()));
    let id = rig.drum_track();
    let gate = serde_json::json!({"mode": "gate"});
    rig.e
        .edit(|d| d.update_pad(&id, 2, gate.as_object().unwrap()));
    if compensated {
        rig.e
            .edit(|d| d.add_track_plugin(&id, plugin("lat", "delay")));
    }
    let settings: mdaw_model::doc::LoopSettingsPatch = serde_json::from_value(serde_json::json!(
        {"bars": 1, "quantize": "off", "countInBars": 0, "swing": 0, "metronome": false}
    ))
    .unwrap();
    rig.e.edit(|d| d.set_loop_settings(&settings));
    rig.e.start_loop_recording();
    rig.run(0.01);
    rig.hit_at_beat(0.5, 1, 0.8);
    for on in [1.5, 4.005, 7.5] {
        let t = rig.time_of_beat(on);
        if on == 4.005 {
            rig.hit_at_beat(on, 3, 0.8);
        } else {
            rig.pad_down(2, 0.8, Some(t));
            rig.pad_up(2, Some(t + 60.0 / 120.0));
            rig.run_until(t + 0.51);
        }
    }
    rig.e.stop_loop_recording();
    let mut notes = rounded(&rig.e.doc().get_pattern_region(&id).unwrap().notes);
    notes.sort_by(|a, b| a.1.total_cmp(&b.1));
    notes
}

#[test]
fn a_loop_hit_recorded_under_compensation_lands_earlier_and_wraps_backwards() {
    let plain = loop_take(false);
    assert_eq!(
        plain.iter().map(|n| (n.0, n.1)).collect::<Vec<_>>(),
        [(39.0, 0.005), (37.0, 0.5), (38.0, 1.5), (38.0, 3.5)]
    );
    let late = loop_take(true);
    let r = |x: f64| (x * 1e6).round() / 1e6;
    assert_eq!(
        late.iter().map(|n| (n.0, n.1)).collect::<Vec<_>>(),
        [
            (37.0, r(0.5 - SHIFT_BEATS)),
            (38.0, r(1.5 - SHIFT_BEATS)),
            (38.0, r(3.5 - SHIFT_BEATS)),
            // captured 0.005 after the loop start, heard before it: the end of the loop
            (39.0, r(4.0 + 0.005 - SHIFT_BEATS)),
        ]
    );
    // gate lengths (one across the wrap) and one-shot lengths are unchanged
    let lengths = |v: &[(f64, f64, f64)]| {
        let mut l: Vec<(f64, f64)> = v.iter().map(|n| (n.0, n.2)).collect();
        l.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.total_cmp(&b.1)));
        l
    };
    assert_eq!(lengths(&late), lengths(&plain));
    assert!(plain.iter().filter(|n| n.0 == 38.0).all(|n| n.2 == 1.0));
}
