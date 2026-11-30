//! Sends and return slots on the real core (`core/render.rs` pass 3, `core/sends.rs`): impulses
//! on source slots, a return slot whose chain is a pure pass-through (a 0-frame insert) or a
//! latent one (a pure delay reporting its length).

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

fn dc(v: f32) -> Option<TrackInstrument> {
    Some(TrackInstrument::Synth(Box::new(Sound {
        at: 0,
        dc: Some(v),
    })))
}

fn chain(frames: u32) -> Option<InsertChain> {
    Some(InsertChain::new(vec![Insert {
        processor: Box::new(Delay::new(frames)),
        bypassed: false,
        tag: 0,
    }]))
}

fn new_core() -> (Core, CoreHandle) {
    let mut config = CoreConfig::new(SR);
    config.max_tracks = 8;
    let (core, h, _) = Core::new(config);
    (core, h)
}

/// A return slot whose chain delays by `latency` frames (0: a pure pass-through).
fn make_return(h: &mut CoreHandle, slot: usize, latency: u32) {
    h.set_inserts(slot, chain(latency));
    h.set_slot_latency(slot, latency);
    h.set_slot_return(slot, true);
}

fn nonzero(v: &[f32]) -> Vec<(usize, f32)> {
    v.iter()
        .enumerate()
        .filter(|(_, x)| **x != 0.0)
        .map(|(i, x)| (i, *x))
        .collect()
}

#[test]
fn a_send_adds_a_scaled_copy_on_the_same_frame() {
    let (mut core, mut h) = new_core();
    h.set_instrument(0, impulse(1000));
    make_return(&mut h, 3, 0);
    h.set_sends(0, &[(3, 0.5)], true);
    let out = core.render_offline(0.05);
    assert_eq!(nonzero(&out.channels[0]), vec![(1000, 1.5)]);
    assert_eq!(nonzero(&out.channels[1]), vec![(1000, 1.5)]);
}

#[test]
fn the_mix_does_not_depend_on_the_slot_order() {
    let render = |src: usize, ret: usize, other: usize| {
        let (mut core, mut h) = new_core();
        h.set_instrument(src, impulse(1000));
        h.set_instrument(other, impulse(1500));
        make_return(&mut h, ret, 0);
        h.set_sends(src, &[(ret, 0.5)], true);
        h.set_sends(other, &[(ret, 0.25)], true);
        core.render_offline(0.05)
    };
    let a = render(0, 5, 6);
    let b = render(6, 1, 0);
    assert_eq!(a.channels, b.channels);
    assert_eq!(
        nonzero(&a.channels[0]),
        vec![(1000, 1.5), (1500, 1.25)],
        "two sources into one return"
    );
}

#[test]
fn a_muted_source_sends_nothing_and_a_dry_muted_one_is_heard_only_through_the_return() {
    for (muted, dry_muted, want) in [
        (true, false, vec![]),
        (false, true, vec![(1000, 0.5)]),
        (true, true, vec![]),
    ] {
        let (mut core, mut h) = new_core();
        h.set_instrument(0, impulse(1000));
        make_return(&mut h, 3, 0);
        h.set_sends(0, &[(3, 0.5)], true);
        h.set_track_mute(0, muted);
        h.set_slot_dry_mute(0, dry_muted);
        let out = core.render_offline(0.05);
        assert_eq!(nonzero(&out.channels[0]), want, "{muted} {dry_muted}");
    }
}

#[test]
fn a_send_to_a_slot_that_is_no_return_is_silent_and_a_send_follows_the_fader() {
    let (mut core, mut h) = new_core();
    h.set_instrument(0, impulse(1000));
    h.set_inserts(3, chain(0));
    h.set_sends(0, &[(3, 0.5)], true);
    let out = core.render_offline(0.05);
    assert_eq!(nonzero(&out.channels[0]), vec![(1000, 1.0)]);
    // post-fader: the source's gain scales the send
    let (mut core, mut h) = new_core();
    h.set_instrument(0, impulse(1000));
    h.set_track_gain(0, 0.5);
    make_return(&mut h, 3, 0);
    h.set_sends(0, &[(3, 0.5)], true);
    let out = core.render_offline(0.05);
    assert_eq!(nonzero(&out.channels[0]), vec![(1000, 0.75)]);
}

#[test]
fn a_latent_return_and_latent_sources_stay_aligned_with_the_dry_mix() {
    // source 0: 300 frames latent, source 1: none, return 4: 200 frames latent
    let (mut core, mut h) = new_core();
    h.set_instrument(0, impulse(1000));
    h.set_inserts(0, chain(300));
    h.set_slot_latency(0, 300);
    h.set_instrument(1, impulse(1000));
    make_return(&mut h, 4, 200);
    h.set_sends(0, &[(4, 0.5)], true);
    h.set_sends(1, &[(4, 0.25)], true);
    let out = core.render_offline(0.1);
    // every dry and wet copy at 1000 + 300 + 200
    assert_eq!(nonzero(&out.channels[0]), vec![(1500, 2.75)]);
    // the return's latency going away: back to 300, no doubled or lost impulse after the fade
    let (mut core, mut h) = new_core();
    h.set_instrument(1, impulse(5000));
    make_return(&mut h, 4, 200);
    h.set_sends(1, &[(4, 0.25)], true);
    core.render_offline(0.02);
    h.set_inserts(4, chain(0));
    h.set_slot_latency(4, 0);
    let out = core.render_offline(0.2);
    let first = 960; // 0.02 s
    assert_eq!(nonzero(&out.channels[0]), vec![(5000 - first, 1.25)]);
}

#[test]
fn a_level_change_ramps_without_a_jump() {
    let (mut core, mut h) = new_core();
    h.set_instrument(0, dc(0.5));
    h.set_track_mute(0, false);
    h.set_slot_dry_mute(0, true);
    make_return(&mut h, 3, 0);
    h.set_sends(0, &[(3, 0.2)], true);
    core.render_offline(0.05);
    h.set_sends(0, &[(3, 1.0)], false);
    let out = core.render_offline(0.1);
    let l = &out.channels[0];
    let max_step = l
        .windows(2)
        .map(|w| (w[1] - w[0]).abs())
        .fold(0f32, f32::max);
    assert!(max_step < 0.001, "ramped ({max_step})");
    assert!((l[0] - 0.1).abs() < 1e-4 && (l[l.len() - 1] - 0.5).abs() < 1e-6);
    // removed: ramps out to silence
    h.set_sends(0, &[], false);
    let out = core.render_offline(0.1);
    let l = &out.channels[0];
    assert!(l[0] > 0.49 && l[l.len() - 1] == 0.0);
}

#[test]
fn a_slot_that_stops_being_a_return_takes_no_more_sends() {
    let (mut core, mut h) = new_core();
    h.set_instrument(0, impulse(4000));
    make_return(&mut h, 3, 0);
    h.set_sends(0, &[(3, 0.5)], true);
    core.render_offline(0.02);
    h.set_slot_return(3, false);
    h.set_slot_return(3, true);
    let out = core.render_offline(0.1);
    assert_eq!(
        nonzero(&out.channels[0]),
        vec![(4000 - 960, 1.0)],
        "the send was cut"
    );
}
