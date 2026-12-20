//! Pitch detection for the tuner: YIN (de Cheveigné & Kawahara, 2002) on a window of one input
//! channel, and the note / cents of a frequency.
//!
//! [`PitchDetector::detect`] takes the newest [`PitchDetector::window_len`] samples. The
//! difference function is computed lag by lag and stops at the first dip of the cumulative
//! mean normalised difference under [`YIN_THRESHOLD`] (the YIN "absolute threshold" step, which
//! keeps it off the sub-octaves), so a high note costs a fraction of a low one. The dip is
//! refined by parabolic interpolation: well under a cent on a clean string.

/// Lowest frequency looked for: a five-string bass's low B is 30.9 Hz.
pub const MIN_HZ: f64 = 28.0;
/// Highest frequency looked for (above a guitar's 24th fret on the high E: 1319 Hz).
pub const MAX_HZ: f64 = 2000.0;
/// YIN's absolute threshold on the normalised difference.
pub const YIN_THRESHOLD: f32 = 0.15;
/// Without a dip under the threshold, the deepest one still counts up to this (a noisy or
/// decaying note); above it the window is unpitched.
const FALLBACK_THRESHOLD: f32 = 0.35;
/// A window quieter than this (RMS, about -66 dBFS) is not analysed.
const MIN_RMS: f32 = 5e-4;

/// One reading.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Pitch {
    pub hz: f64,
    /// 1 − YIN's aperiodicity at the period (1: a pure periodic signal).
    pub clarity: f32,
    /// RMS of the window.
    pub rms: f32,
}

/// See the module docs. Allocates once, in [`PitchDetector::new`].
pub struct PitchDetector {
    sr: f64,
    tau_min: usize,
    tau_max: usize,
    /// Samples the difference function sums over.
    w: usize,
    x: Vec<f32>,
    /// The cumulative mean normalised difference, d'(τ).
    cmnd: Vec<f32>,
}

impl PitchDetector {
    pub fn new(sample_rate: u32) -> Self {
        let sr = sample_rate.max(8000) as f64;
        let tau_max = (sr / MIN_HZ).ceil() as usize;
        let tau_min = ((sr / MAX_HZ).floor() as usize).max(2);
        // The summed window covers at least two periods of the lowest note.
        let w = tau_max + tau_max / 2;
        Self {
            sr,
            tau_min,
            tau_max,
            w,
            x: vec![0.0; w + tau_max + 2],
            cmnd: vec![0.0; tau_max + 2],
        }
    }

    /// Samples [`Self::detect`] reads (about 80 ms at 48 kHz).
    pub fn window_len(&self) -> usize {
        self.w + self.tau_max + 2
    }

    pub fn sample_rate(&self) -> f64 {
        self.sr
    }

    /// The pitch of the newest [`Self::window_len`] samples of `input` (fewer: None). None when
    /// the window is quiet or unpitched.
    pub fn detect(&mut self, input: &[f32]) -> Option<Pitch> {
        let n = self.window_len();
        if input.len() < n {
            return None;
        }
        let src = &input[input.len() - n..];
        let finite = |v: &f32| if v.is_finite() { *v as f64 } else { 0.0 };
        let mean = src.iter().map(finite).sum::<f64>() / n as f64;
        for (d, s) in self.x.iter_mut().zip(src) {
            *d = if s.is_finite() {
                (*s as f64 - mean) as f32
            } else {
                0.0
            };
        }
        let w = self.w;
        let x = &self.x;
        let e0: f64 = x[..w].iter().map(|v| (*v as f64) * (*v as f64)).sum();
        let rms = (e0 / w as f64).sqrt() as f32;
        if rms < MIN_RMS {
            return None;
        }
        // d(τ) = Σ (x_j − x_{j+τ})² = e0 + eτ − 2·r(τ), with eτ kept as a running sum.
        let mut e_tau = e0;
        let mut running = 0.0f64;
        self.cmnd[0] = 1.0;
        let mut found: Option<usize> = None;
        let mut best = (f32::INFINITY, 0usize);
        let mut last = self.tau_max;
        for tau in 1..=self.tau_max {
            let xo = x[tau - 1] as f64;
            let xi = x[w + tau - 1] as f64;
            e_tau += xi * xi - xo * xo;
            let r = dot(&x[..w], &x[tau..tau + w]) as f64;
            let d = (e0 + e_tau - 2.0 * r).max(0.0);
            running += d;
            let c = if running > 0.0 {
                (d * tau as f64 / running) as f32
            } else {
                1.0
            };
            self.cmnd[tau] = c;
            if tau < self.tau_min + 1 {
                continue;
            }
            let prev = tau - 1;
            match found {
                // Walk down the dip that crossed the threshold; stop once it rises again.
                Some(_) if c < self.cmnd[prev] => found = Some(tau),
                Some(_) => {
                    last = tau;
                    break;
                }
                None if self.cmnd[prev] < YIN_THRESHOLD && prev >= self.tau_min => {
                    found = Some(prev);
                    if c >= self.cmnd[prev] {
                        last = tau;
                        break;
                    }
                    found = Some(tau);
                }
                None => {}
            }
            if self.cmnd[prev] < best.0 && prev >= self.tau_min {
                best = (self.cmnd[prev], prev);
            }
        }
        let tau = match found {
            Some(t) => t,
            None if best.0 < FALLBACK_THRESHOLD => best.1,
            None => return None,
        };
        // A dip at the end of the range has no right neighbour to interpolate with.
        if tau >= last.min(self.tau_max) {
            return None;
        }
        let (a, b, c) = (
            self.cmnd[tau - 1] as f64,
            self.cmnd[tau] as f64,
            self.cmnd[tau + 1] as f64,
        );
        let den = a - 2.0 * b + c;
        let shift = if den.abs() > 1e-12 {
            (0.5 * (a - c) / den).clamp(-1.0, 1.0)
        } else {
            0.0
        };
        let period = tau as f64 + shift;
        let hz = self.sr / period;
        if !(MIN_HZ..=MAX_HZ).contains(&hz) {
            return None;
        }
        Some(Pitch {
            hz,
            clarity: (1.0 - self.cmnd[tau]).clamp(0.0, 1.0),
            rms,
        })
    }
}

/// Σ a·b in eight lanes (vectorised by the compiler).
fn dot(a: &[f32], b: &[f32]) -> f32 {
    let mut acc = [0f32; 8];
    let (ac, ar) = a.as_chunks::<8>();
    let (bc, br) = b.as_chunks::<8>();
    for (x, y) in ac.iter().zip(bc) {
        for k in 0..8 {
            acc[k] += x[k] * y[k];
        }
    }
    let mut s: f32 = acc.iter().sum();
    for (x, y) in ar.iter().zip(br) {
        s += x * y;
    }
    s
}

/// Note names with sharps, from C.
pub const NOTE_NAMES: [&str; 12] = [
    "C",
    "C\u{266f}",
    "D",
    "D\u{266f}",
    "E",
    "F",
    "F\u{266f}",
    "G",
    "G\u{266f}",
    "A",
    "A\u{266f}",
    "B",
];

/// The nearest equal-tempered note to `hz` (MIDI number, A4 = 69 at `a4` Hz) and how far `hz`
/// is from it in cents (−50 ..= 50).
pub fn nearest_note(hz: f64, a4: f64) -> (i32, f64) {
    let semis = 12.0 * (hz / a4).log2() + 69.0;
    let note = semis.round();
    (note as i32, (semis - note) * 100.0)
}

/// The frequency of MIDI note `note` with A4 at `a4` Hz.
pub fn note_hz(note: i32, a4: f64) -> f64 {
    a4 * 2f64.powf((note as f64 - 69.0) / 12.0)
}

/// "A", "C♯" and the octave of MIDI note `note` (C4 = 60).
pub fn note_name(note: i32) -> (&'static str, i32) {
    (
        NOTE_NAMES[note.rem_euclid(12) as usize],
        note.div_euclid(12) - 1,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const SR: u32 = 48_000;

    /// A plucked-string-like tone: harmonics falling off as 1/k, a little noise.
    fn tone(hz: f64, len: usize, harmonics: usize, noise: f32) -> Vec<f32> {
        let mut seed = 0x1234_5678u32;
        (0..len)
            .map(|i| {
                let t = i as f64 / SR as f64;
                let mut v = 0.0;
                for k in 1..=harmonics {
                    v += (2.0 * std::f64::consts::PI * hz * k as f64 * t + k as f64).sin()
                        / k as f64;
                }
                seed ^= seed << 13;
                seed ^= seed >> 17;
                seed ^= seed << 5;
                let n = (seed as f32 / u32::MAX as f32 - 0.5) * 2.0 * noise;
                (0.2 * v) as f32 + n
            })
            .collect()
    }

    fn cents(a: f64, b: f64) -> f64 {
        1200.0 * (a / b).log2()
    }

    #[test]
    fn guitar_and_bass_strings_read_within_a_cent() {
        let mut d = PitchDetector::new(SR);
        let len = d.window_len();
        // Bass B0 / E1, the six guitar strings, a high fret.
        for hz in [
            30.87, 41.2, 82.41, 110.0, 146.83, 196.0, 246.94, 329.63, 880.0, 1174.66,
        ] {
            for harmonics in [1, 6] {
                let p = d.detect(&tone(hz, len, harmonics, 0.0)).expect("pitched");
                assert!(
                    cents(p.hz, hz).abs() < 1.0,
                    "{hz} Hz ({harmonics} harmonics) read {:.3} Hz",
                    p.hz
                );
                assert!(p.clarity > 0.85, "{hz}: clarity {}", p.clarity);
            }
        }
    }

    #[test]
    fn detuned_notes_and_noise() {
        let mut d = PitchDetector::new(SR);
        let len = d.window_len();
        // 7 cents sharp of A2, with noise 20 dB under the tone.
        let hz = 110.0 * 2f64.powf(7.0 / 1200.0);
        let p = d.detect(&tone(hz, len, 6, 0.02)).expect("pitched");
        let (note, c) = nearest_note(p.hz, 440.0);
        assert_eq!(note, 45);
        assert!((c - 7.0).abs() < 1.5, "{c}");
        // Low E with a strong octave does not read an octave off.
        let p = d.detect(&tone(82.41, len, 3, 0.0)).unwrap();
        assert!(cents(p.hz, 82.41).abs() < 1.0, "{}", p.hz);
    }

    #[test]
    fn silence_noise_and_short_windows_are_unpitched() {
        let mut d = PitchDetector::new(SR);
        let len = d.window_len();
        assert_eq!(d.detect(&vec![0.0; len]), None);
        assert_eq!(d.detect(&vec![0.3; len]), None, "DC only");
        assert_eq!(d.detect(&tone(110.0, len - 1, 3, 0.0)), None);
        let noise = tone(110.0, len, 0, 0.5);
        assert_eq!(d.detect(&noise), None);
        let mut bad = tone(110.0, len, 3, 0.0);
        bad[10] = f32::NAN;
        assert!(d.detect(&bad).is_some(), "a non-finite sample is dropped");
    }

    #[test]
    fn note_names_and_cents() {
        assert_eq!(nearest_note(440.0, 440.0), (69, 0.0));
        let (n, c) = nearest_note(442.0, 440.0);
        assert_eq!(n, 69);
        assert!((c - 7.85).abs() < 0.01);
        let (n, c) = nearest_note(440.0, 432.0);
        assert_eq!(n, 69);
        assert!((c - 31.77).abs() < 0.01, "{c}");
        assert_eq!(note_name(69), ("A", 4));
        assert_eq!(note_name(40), ("E", 2));
        assert_eq!(note_name(61), ("C\u{266f}", 4));
        assert!((note_hz(40, 440.0) - 82.4069).abs() < 1e-3);
    }
}
