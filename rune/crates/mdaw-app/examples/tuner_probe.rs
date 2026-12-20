//! The tuner's input path on the real devices (no window): the app's output is moved to the
//! output device's channels 5/6 and plays known tones there; the input monitor listens to
//! In 5 and the tuner's pitch detector reads them. On an Arturia MiniFuse 4, inputs 5/6 are a
//! loopback of outputs 5/6: no cable, and nothing is heard on the speakers.
//!
//!   MDAW_DATA_DIR=/tmp/mdaw-probe cargo run -p mdaw-app --example tuner_probe [device]
//!
//! Stops without playing anything unless the output device's name contains `device`
//! (default "MiniFuse").

use std::sync::Arc;
use std::time::{Duration, Instant};

use mdaw_app::services::{Driver, RunMode, Services};
use mdaw_dsp::buffer::AudioBuffer;
use mdaw_dsp::pitch::{PitchDetector, nearest_note, note_name};
use mdaw_engine::io::ScopeReader;
use mdaw_model::settings::SettingsStore;

fn pump(svc: &mut Services, t0: Instant, seconds: f64) {
    pump_with(svc, t0, seconds, None);
}

/// [`pump`], draining the input monitor every round (as the Tuner page does every frame).
fn pump_with(svc: &mut Services, t0: Instant, seconds: f64, mut scope: Option<&mut ScopeReader>) {
    let end = Instant::now() + Duration::from_secs_f64(seconds);
    while Instant::now() < end {
        svc.advance(t0.elapsed().as_secs_f64());
        svc.pump_audio_io();
        if let Some(s) = scope.as_deref_mut() {
            s.pump();
        }
        std::thread::sleep(Duration::from_millis(8));
    }
}

/// `seconds` of a string-like tone at `hz` (fundamental, octave, fifth), at −12 dBFS-ish.
fn tone(hz: f64, rate: u32, seconds: f64) -> AudioBuffer {
    let n = (rate as f64 * seconds) as usize;
    let ch: Vec<f32> = (0..n)
        .map(|i| {
            let p = std::f64::consts::TAU * hz * i as f64 / rate as f64;
            (0.15 * p.sin() + 0.07 * (2.0 * p).sin() + 0.04 * (3.0 * p).sin()) as f32
        })
        .collect();
    AudioBuffer {
        sample_rate: rate,
        channels: vec![ch.clone(), ch],
    }
}

fn main() {
    let want = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "MiniFuse".to_owned());
    let t0 = Instant::now();
    let mut svc = Services::new(RunMode::Window, SettingsStore::in_memory());
    let rate = svc.engine.sample_rate();
    pump(&mut svc, t0, 0.5);
    let Driver::Device(host) = &svc.driver else {
        println!("no output device");
        return;
    };
    let Some(info) = host.info() else {
        println!("the output is not open");
        return;
    };
    println!(
        "output: {} at {} Hz (context {rate} Hz)",
        info.device_name, info.device_rate
    );
    if !info.device_name.contains(&want) {
        println!("not {want}: nothing played");
        return;
    }
    // Everything the app plays goes to outputs 5/6 (the loopback).
    host.set_channel_offset(4);
    svc.engine.set_master_volume_db(0.0);

    // The Tuner page: the input opens, In 5 is monitored.
    svc.monitor_input = true;
    let mut det = PitchDetector::new(rate);
    let mut scope = svc.engine.open_input_monitor(4, det.window_len());
    pump(&mut svc, t0, 1.5);
    println!(
        "input: {:?} error {:?}",
        svc.audio_io
            .info
            .as_ref()
            .map(|i| (&i.device_name, i.channels, i.device_rate)),
        svc.audio_io.error
    );
    scope.pump();
    println!("silence on In 5 reads {:?}", det.detect(scope.window()));

    let a4 = 440.0;
    let mut worst = 0f64;
    // Low E (bass), the guitar strings with offsets, a high note.
    for (hz_nominal, off) in [
        (41.20, 0.0),
        (82.41, -12.0),
        (110.0, 10.0),
        (146.83, 0.0),
        (196.0, -3.0),
        (246.94, 25.0),
        (329.63, 0.0),
        (880.0, -7.0),
    ] {
        let hz = hz_nominal * 2f64.powf(off / 1200.0);
        let (n0, c0) = nearest_note(hz, a4);
        svc.engine.play_preview(Arc::new(tone(hz, rate, 1.6)));
        pump_with(&mut svc, t0, 0.6, Some(&mut scope));
        let stats = svc.engine.input_stats().cloned();
        let before = stats.as_ref().map(|s| (s.underruns(), s.dropped_frames()));
        let mut cents = Vec::new();
        let mut misses = 0;
        let end = Instant::now() + Duration::from_millis(700);
        while Instant::now() < end {
            pump_with(&mut svc, t0, 0.04, Some(&mut scope));
            match det.detect(scope.window()) {
                Some(p) => {
                    let (n, c) = nearest_note(p.hz, a4);
                    if n == n0 {
                        cents.push(c);
                    } else {
                        misses += 1;
                    }
                }
                None => misses += 1,
            }
        }
        let after = stats
            .as_ref()
            .map(|s| (s.underruns(), s.dropped_frames(), s.block_frames()));
        if std::env::var("PROBE_VERBOSE").is_ok() {
            let list: Vec<String> = cents.iter().map(|c| format!("{c:+.1}")).collect();
            println!(
                "    readings [{}] input before {before:?} after {after:?}",
                list.join(" ")
            );
        }
        let mean = cents.iter().sum::<f64>() / cents.len().max(1) as f64;
        let spread = cents.iter().fold(0f64, |m, c| m.max((c - mean).abs()));
        let (name, oct) = note_name(n0);
        worst = worst.max((mean - c0).abs());
        println!(
            "{hz:8.2} Hz = {name}{oct} {c0:+5.1}¢ → read {mean:+6.2}¢ (±{spread:.2}) over {} readings, {misses} missed",
            cents.len()
        );
        pump_with(&mut svc, t0, 1.1, Some(&mut scope));
    }
    println!("worst error {worst:.2} cents");
    svc.engine.close_input_monitor();
    host_reset(&svc);
}

fn host_reset(svc: &Services) {
    if let Driver::Device(host) = &svc.driver {
        host.set_channel_offset(0);
    }
}
