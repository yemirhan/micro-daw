//! The Tuner page's state and work (the view: `ui::tuner`).
//!
//! While the page shows, the device input is open (as it is for an armed audio track) and the
//! engine copies one input channel into an input monitor ([`mdaw_engine::io::ScopeReader`]).
//! About 25 times a second the newest window is run through YIN
//! ([`mdaw_dsp::pitch::PitchDetector`]); the median of the last three readings drops a single
//! octave slip, and the cents are smoothed while the same note holds. A reading stays on screen,
//! dimmed, for a moment after the note dies away.
//!
//! The channel is the armed audio track's input when the page opens (else the first audio
//! track's, else In 1) until one is picked on the page. The reference pitch (A4, 415 to 466 Hz)
//! is saved in the settings store.

use mdaw_dsp::pitch::{PitchDetector, nearest_note};
use mdaw_engine::io::ScopeReader;
use mdaw_model::InstrumentType;

use crate::app::{App, AppMode};

/// Settings-store key of the reference pitch (a number, as text).
pub const A4_KEY: &str = "micro-daw:tuner-a4";
pub const A4_DEFAULT: f64 = 440.0;
pub const A4_MIN: f64 = 415.0;
pub const A4_MAX: f64 = 466.0;
/// Seconds between two analyses.
const ANALYSIS_INTERVAL: f64 = 0.04;
/// How long a reading stays (dimmed) after the input stops being pitched.
const HOLD_SECONDS: f64 = 1.2;
/// Quieter than this (RMS) reads as no note: string noise, hum.
const GATE_RMS: f32 = 0.002;
/// Readings less periodic than this are dropped.
const MIN_CLARITY: f32 = 0.8;
/// Cents within which a note shows as in tune.
pub const IN_TUNE_CENTS: f64 = 3.0;

/// What the page shows.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Reading {
    /// MIDI note (A4 = 69).
    pub note: i32,
    /// −50 ..= 50, smoothed.
    pub cents: f64,
    pub hz: f64,
    /// False once the note died away (the reading is held, dimmed).
    pub live: bool,
}

/// See the module docs.
pub struct TunerUi {
    pub mounted: bool,
    /// The input channel listened to (0-based).
    pub channel: usize,
    /// The channel was picked on the page (it no longer follows the armed track).
    pub channel_picked: bool,
    pub a4: f64,
    pub reading: Option<Reading>,
    /// Input level of the last analysed window (RMS).
    pub rms: f32,
    reader: Option<ScopeReader>,
    detector: Option<PitchDetector>,
    next_at: f64,
    last_pitched: f64,
    /// The last raw readings in fractional MIDI notes (for the median).
    recent: Vec<f64>,
}

impl TunerUi {
    pub fn new(settings: &mdaw_model::settings::SettingsStore) -> Self {
        let a4 = settings
            .get_item(A4_KEY)
            .and_then(|v| v.trim().parse::<f64>().ok())
            .filter(|v| (A4_MIN..=A4_MAX).contains(v))
            .unwrap_or(A4_DEFAULT);
        Self {
            mounted: false,
            channel: 0,
            channel_picked: false,
            a4,
            reading: None,
            rms: 0.0,
            reader: None,
            detector: None,
            next_at: 0.0,
            last_pitched: f64::NEG_INFINITY,
            recent: Vec::with_capacity(3),
        }
    }

    /// Show `reading` and stop analysing (snapshot scenes: the headless input is silent).
    pub fn freeze(&mut self, reading: Option<Reading>, rms: f32) {
        self.reading = reading;
        self.rms = rms;
        self.next_at = f64::INFINITY;
    }

    /// Whether the page listens (the input must be open).
    pub fn listening(&self) -> bool {
        self.reader.is_some()
    }

    fn reset_reading(&mut self) {
        self.reading = None;
        self.rms = 0.0;
        self.recent.clear();
    }

    /// One analysis of the window at `now`. True when what the page shows changed.
    fn analyse(&mut self, now: f64) -> bool {
        let (Some(reader), Some(det)) = (self.reader.as_mut(), self.detector.as_mut()) else {
            return false;
        };
        let before = (self.reading, self.rms);
        let window = reader.window();
        let pitch = det.detect(window);
        let n = det.window_len().min(window.len());
        let tail = &window[window.len() - n..];
        self.rms = (tail.iter().map(|v| v * v).sum::<f32>() / n.max(1) as f32).sqrt();
        match pitch.filter(|p| p.rms >= GATE_RMS && p.clarity >= MIN_CLARITY) {
            Some(p) => {
                let semis = 12.0 * (p.hz / self.a4).log2() + 69.0;
                if self.recent.len() == 3 {
                    self.recent.remove(0);
                }
                self.recent.push(semis);
                let mut sorted = self.recent.clone();
                sorted.sort_by(f64::total_cmp);
                let median = sorted[sorted.len() / 2];
                let hz = self.a4 * 2f64.powf((median - 69.0) / 12.0);
                let (note, cents) = nearest_note(hz, self.a4);
                let cents = match self.reading {
                    // The same note: ease toward the new value (a steady needle).
                    Some(r) if r.live && r.note == note => r.cents + 0.35 * (cents - r.cents),
                    _ => cents,
                };
                self.reading = Some(Reading {
                    note,
                    cents,
                    hz,
                    live: true,
                });
                self.last_pitched = now;
            }
            None => {
                self.recent.clear();
                if let Some(r) = self.reading.as_mut() {
                    if now - self.last_pitched > HOLD_SECONDS {
                        self.reading = None;
                    } else {
                        r.live = false;
                    }
                }
            }
        }
        // The level meter moves in coarse steps: no re-render for noise in the last digit.
        let level = |v: f32| (20.0 * v.max(1e-6).log10()).round() as i32;
        before.0 != self.reading || level(before.1) != level(self.rms)
    }
}

/// The armed audio track's input channel, else the first audio track's, else 0.
fn default_channel(s: &App) -> usize {
    let doc = s.svc.engine.doc();
    let armed = doc.armed_track_ids();
    let audio = doc
        .get_tracks()
        .iter()
        .filter(|t| t.instrument.kind == InstrumentType::Audio);
    let channel_of = |t: &mdaw_model::Track| t.input.map(|i| i.channel as usize);
    audio
        .clone()
        .filter(|t| armed.contains(&t.id.as_str()))
        .find_map(channel_of)
        .or_else(|| audio.clone().find_map(channel_of))
        .unwrap_or(0)
}

impl App {
    /// Listen to input channel `channel` (picked on the page).
    pub fn tuner_set_channel(&mut self, channel: usize) {
        self.tuner.channel_picked = true;
        if channel == self.tuner.channel {
            return;
        }
        self.tuner.channel = channel;
        self.tuner.reset_reading();
        if self.tuner.reader.is_some() {
            self.tuner_listen();
        }
    }

    /// Move the reference pitch by `delta` Hz (kept in 415 ..= 466) and save it.
    pub fn tuner_nudge_a4(&mut self, delta: f64) {
        let a4 = (self.tuner.a4 + delta).round().clamp(A4_MIN, A4_MAX);
        self.tuner_set_a4(a4);
    }

    pub fn tuner_set_a4(&mut self, a4: f64) {
        if a4 == self.tuner.a4 {
            return;
        }
        self.tuner.a4 = a4;
        self.tuner.reset_reading();
        let _ = self
            .svc
            .settings
            .borrow_mut()
            .set_item(A4_KEY, format!("{a4}"));
    }

    fn tuner_listen(&mut self) {
        let rate = self.svc.engine.sample_rate();
        let det = PitchDetector::new(rate);
        let window = det.window_len();
        self.tuner.reader = Some(
            self.svc
                .engine
                .open_input_monitor(self.tuner.channel, window),
        );
        self.tuner.detector = Some(det);
    }

    /// One frame of the Tuner page: start / stop listening as it shows / hides, analyse the
    /// input. True when the view must re-run.
    pub fn tuner_poll(&mut self, now: f64) -> bool {
        let shown = self.started() && self.mode == AppMode::Tuner;
        let mut changed = false;
        if shown != self.tuner.mounted {
            self.tuner.mounted = shown;
            self.tuner.reset_reading();
            if shown {
                if !self.tuner.channel_picked {
                    self.tuner.channel = default_channel(self);
                }
                self.tuner_listen();
            } else {
                self.svc.engine.close_input_monitor();
                self.tuner.reader = None;
            }
            changed = true;
        }
        self.svc.monitor_input = shown;
        if !shown {
            return changed;
        }
        if let Some(r) = self.tuner.reader.as_mut() {
            r.pump();
            r.take_fresh();
        }
        if now >= self.tuner.next_at {
            self.tuner.next_at = now + ANALYSIS_INTERVAL;
            changed |= self.tuner.analyse(now);
        }
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a4_reads_back_from_the_store_within_range() {
        let mut st = mdaw_model::settings::SettingsStore::in_memory();
        assert_eq!(TunerUi::new(&st).a4, 440.0);
        st.set_item(A4_KEY, "432").unwrap();
        assert_eq!(TunerUi::new(&st).a4, 432.0);
        st.set_item(A4_KEY, "1000").unwrap();
        assert_eq!(TunerUi::new(&st).a4, 440.0);
        st.set_item(A4_KEY, "x").unwrap();
        assert_eq!(TunerUi::new(&st).a4, 440.0);
    }
}
