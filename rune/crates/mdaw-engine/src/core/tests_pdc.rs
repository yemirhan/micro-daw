//! Plugin delay compensation on the real core (`core/pdc.rs`): a fake latent insert (a pure
//! delay reporting its length) against identical sounds on other slots.

use super::test_support::SR;
use super::*;
use crate::contract::Instrument;
use crate::plugin::test_support::Delay;
use crate::plugin::{Insert, InsertChain};

/// One impulse (1.0 on both channels) at frame `at`, or a constant `dc` from frame `at` on.
struct Sound {
    at: u64,
    dc: Option<f32>,
}

impl Instrument for Sound {
    fn process(&mut self, frame: u64, l: &mut [f32], r: &mut [f32]) {
        for k in 0..l.len() {
            let f = frame + k as u64;
            let v = match self.dc {
                Some(v) if f >= self.at => v,
                None if f == self.at => 1.0,
                _ => continue,
            };
            l[k] += v;
            r[k] += v;
        }
    }
}

impl SynthInstrument for Sound {
    fn note_on(&mut self, _: f64, _: f64, _: f64) {}
    fn note_off(&mut self, _: f64, _: f64) {}
    fn release_all(&mut self, _: f64) {}
}

fn impulse(at: u64) -> Option<TrackInstrument> {
    Some(TrackInstrument::Synth(Box::new(Sound { at, dc: None })))
}

fn dc(at: u64, v: f32) -> Option<TrackInstrument> {
    Some(TrackInstrument::Synth(Box::new(Sound { at, dc: Some(v) })))
}

fn delay_chain(frames: u32) -> Option<InsertChain> {
    Some(InsertChain::new(vec![Insert {
        processor: Box::new(Delay::new(frames)),
        bypassed: false,
        tag: 0,
    }]))
}

fn core() -> (Core, CoreHandle) {
    let mut config = CoreConfig::new(SR);
    config.max_tracks = 8;
    let (core, h, _) = Core::new(config);
    (core, h)
}

fn nonzero(v: &[f32]) -> Vec<(usize, f32)> {
    v.iter()
        .enumerate()
        .filter(|(_, x)| **x != 0.0)
        .map(|(i, x)| (i, *x))
        .collect()
}

#[test]
fn a_latent_insert_and_an_identical_impulse_on_another_track_land_on_the_same_frame() {
    let (mut core, mut h) = core();
    h.set_instrument(0, impulse(1000));
    h.set_inserts(0, delay_chain(300));
    h.set_slot_latency(0, 300);
    h.set_instrument(1, impulse(1000));
    let out = core.render_offline(0.1);
    assert_eq!(nonzero(&out.channels[0]), vec![(1300, 2.0)]);
    assert_eq!(nonzero(&out.channels[1]), vec![(1300, 2.0)]);
}

#[test]
fn without_compensation_the_latent_track_plays_late() {
    // the control: what the test above corrects
    let (mut core, mut h) = core();
    h.set_instrument(0, impulse(1000));
    h.set_inserts(0, delay_chain(300));
    h.set_instrument(1, impulse(1000));
    let out = core.render_offline(0.1);
    assert_eq!(nonzero(&out.channels[0]), vec![(1000, 1.0), (1300, 1.0)]);
}

#[test]
fn slots_of_different_latencies_line_up_with_the_largest() {
    let (mut core, mut h) = core();
    for (slot, latency) in [(0, 0u32), (1, 77), (2, 450), (3, 129)] {
        h.set_instrument(slot, impulse(2000));
        if latency > 0 {
            h.set_inserts(slot, delay_chain(latency));
            h.set_slot_latency(slot, latency);
        }
    }
    let out = core.render_offline(0.1);
    assert_eq!(nonzero(&out.channels[0]), vec![(2450, 4.0)]);
}

#[test]
fn the_clicks_are_delayed_by_the_largest_latency() {
    let render = |latency: u32| {
        let (mut core, mut h) = core();
        h.set_metronome(true);
        // a latent slot that renders nothing: only the clicks are heard
        h.set_slot_latency(5, latency);
        h.start(None, 0.0);
        core.render_offline(1.2).channels.remove(0)
    };
    let (plain, late) = (render(0), render(300));
    assert!(nonzero(&plain).len() > 100, "the metronome clicks");
    assert!(late[..300].iter().all(|x| *x == 0.0));
    assert_eq!(
        late[300..],
        plain[..plain.len() - 300],
        "the same clicks, 300 frames later"
    );
}

#[test]
fn removing_the_latent_plugin_brings_every_track_back_to_no_delay() {
    let (mut core, mut h) = core();
    h.set_slot_latency(0, 300);
    h.set_instrument(1, dc(0, 0.5));
    core.render_offline(0.05);
    h.set_slot_latency(0, 0);
    core.render_offline(0.05);
    // settled: a fresh impulse on another slot plays at its own frame
    let at = core.delivered + 1000;
    h.set_instrument(2, impulse(at));
    let start = core.delivered as usize;
    let out = core.render_offline(0.05);
    let hits: Vec<usize> = out.channels[0]
        .iter()
        .enumerate()
        .filter(|(_, x)| (**x - 0.5).abs() > 1e-6)
        .map(|(i, _)| start + i)
        .collect();
    assert_eq!(hits, vec![at as usize]);
}

#[test]
fn a_latency_change_while_a_track_sounds_fades_without_a_click() {
    let (mut core, mut h) = core();
    h.set_instrument(1, dc(0, 0.5));
    let mut out = core.render_offline(0.05).channels.remove(0);
    h.set_slot_latency(0, 200);
    out.extend(core.render_offline(0.05).channels.remove(0));
    h.set_slot_latency(0, 40);
    out.extend(core.render_offline(0.05).channels.remove(0));
    h.set_slot_latency(0, 0);
    out.extend(core.render_offline(0.05).channels.remove(0));
    let step = out
        .windows(2)
        .map(|w| (w[1] - w[0]).abs())
        .fold(0f32, f32::max);
    assert!(step < 0.01, "largest step {step}");
    assert_eq!(*out.last().unwrap(), 0.5);
}

#[test]
fn a_track_that_goes_idle_still_plays_its_delayed_tail() {
    let (mut core, mut h) = core();
    h.set_slot_latency(0, 300);
    h.set_instrument(1, impulse(1000));
    // the impulse is rendered, then the slot empties before its delayed copy is heard
    let mut out = core.render_offline(1152.0 / SR as f64).channels.remove(0);
    h.set_instrument(1, None);
    out.extend(core.render_offline(0.05).channels.remove(0));
    assert_eq!(nonzero(&out), vec![(1300, 1.0)]);
}

#[test]
fn a_latency_beyond_the_cap_is_clamped() {
    let (mut core, mut h) = core();
    h.set_slot_latency(0, 1_000_000);
    h.set_instrument(1, impulse(10));
    let out = core.render_offline(0.5);
    assert_eq!(
        nonzero(&out.channels[0]),
        vec![(10 + MAX_COMPENSATION as usize, 1.0)]
    );
}
