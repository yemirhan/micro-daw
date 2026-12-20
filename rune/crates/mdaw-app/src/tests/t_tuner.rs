//! The Tuner page (Rust-only): the sidebar / ⌘5 open it, it reads the note on the chosen input
//! channel through the engine's input monitor, and leaving it stops listening.

use mdaw_engine::io::{InputFeed, input_pair};
use rune::Key;

use super::harness::*;
use crate::app::{App, AppMode};

/// A two-channel device input: silence on In 1, `hz` on In 2.
fn device(rt: &mut rune::Runtime<App>) -> InputFeed {
    let rate = rt.state.svc.engine.sample_rate();
    let (feed, source) = input_pair(2, 800, rate);
    rt.state.svc.engine.set_input_source(Some(source));
    feed
}

/// `seconds` of frames, pushing one frame's worth of input before each (as a device would).
fn play(rt: &mut rune::Runtime<App>, feed: &mut InputFeed, hz: f64, phase: &mut f64, seconds: f64) {
    let rate = rt.state.svc.engine.sample_rate() as f64;
    let n = (rate * DT).round() as usize;
    for _ in 0..(seconds / DT).ceil() as usize {
        let mut block = Vec::with_capacity(2 * n);
        for _ in 0..n {
            // A string-like tone: fundamental, octave and fifth above.
            let p = *phase * std::f64::consts::TAU;
            let v = 0.3 * p.sin() + 0.15 * (2.0 * p).sin() + 0.08 * (3.0 * p).sin();
            block.extend_from_slice(&[0.0, v as f32]);
            *phase = (*phase + hz / rate).fract();
        }
        feed.push_interleaved(&block);
        rt.frame(DT);
    }
}

#[test]
fn the_tuner_reads_the_note_on_the_chosen_input_channel() {
    let mut rt = rt();
    assert!(has(&rt, "mode-tuner"));
    click(&mut rt, "mode-tuner");
    assert_eq!(rt.state.mode, AppMode::Tuner);
    assert!(has(&rt, "tuner-view"));
    assert!(rt.state.tuner.listening());
    assert!(rt.state.svc.monitor_input, "the input opens for the page");
    let mut feed = device(&mut rt);
    let mut phase = 0.0;
    // In 1 is silent: no note.
    play(&mut rt, &mut feed, 110.0, &mut phase, 0.4);
    assert_eq!(rt.state.tuner.reading, None);
    assert!(!has(&rt, "tuner-needle"));
    // In 2: an A2 ten cents sharp.
    click(&mut rt, "tuner-channel-1");
    assert_eq!(rt.state.tuner.channel, 1);
    let hz = 110.0 * 2f64.powf(10.0 / 1200.0);
    play(&mut rt, &mut feed, hz, &mut phase, 0.6);
    let r = rt.state.tuner.reading.expect("a note");
    assert!(r.live);
    assert_eq!(r.note, 45, "A2");
    assert!((r.cents - 10.0).abs() < 1.0, "{}", r.cents);
    assert!(has(&rt, "tuner-needle"));
    assert!(
        texts(&rt)
            .iter()
            .any(|t| t.contains("+10.") || t.contains("+9.")),
        "the cents show"
    );
    assert!(texts(&rt).iter().any(|t| t == "Sharp \u{2014} tune down"));
    // A reference of 442 Hz: the same tone reads about 2 cents sharp.
    for _ in 0..2 {
        click(&mut rt, "tuner-a4-up");
    }
    assert_eq!(rt.state.tuner.a4, 442.0);
    assert_eq!(
        rt.state
            .svc
            .settings
            .borrow()
            .get_item(crate::tuner::A4_KEY),
        Some("442")
    );
    play(&mut rt, &mut feed, hz, &mut phase, 0.6);
    let r = rt.state.tuner.reading.unwrap();
    assert!((r.cents - 2.15).abs() < 1.0, "{}", r.cents);
    // The note stops: the reading is held, dimmed, then cleared.
    for _ in 0..6 {
        feed.push_interleaved(&vec![0.0; 2 * 800]);
        rt.frame(DT);
    }
    assert!(rt.state.tuner.reading.is_some_and(|r| !r.live));
    let mut silence = 0.0;
    play(&mut rt, &mut feed, 0.0, &mut silence, 1.5);
    assert_eq!(rt.state.tuner.reading, None);
    // Leaving the page stops listening.
    press(&mut rt, ev(Key::Command('1'), cmd()));
    frames(&mut rt, 2);
    assert_eq!(rt.state.mode, AppMode::Daw);
    assert!(!rt.state.tuner.listening());
    assert!(!rt.state.svc.monitor_input);
    // ⌘5 opens it again, on the channel picked before.
    press(&mut rt, ev(Key::Command('5'), cmd()));
    frames(&mut rt, 2);
    assert_eq!(rt.state.mode, AppMode::Tuner);
    assert_eq!(rt.state.tuner.channel, 1);
}

#[test]
fn the_tuner_starts_on_the_armed_audio_tracks_input() {
    let mut rt = song_rt();
    let id = rt.state.svc.engine.edit(|d| {
        let t = d.add_track(mdaw_model::InstrumentType::Audio, 0);
        d.set_track_input(
            &t.id,
            mdaw_model::TrackInput {
                channel: 2,
                stereo: false,
            },
        );
        t.id
    });
    rt.state.svc.engine.edit(|d| d.set_track_armed(&id, true));
    rt.invalidate();
    press(&mut rt, ev(Key::Command('5'), cmd()));
    frames(&mut rt, 2);
    assert_eq!(rt.state.tuner.channel, 2);
    assert!(has(&rt, "tuner-channel-2"));
}
