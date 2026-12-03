//! Loudness metering after ITU-R BS.1770-4 / EBU R128 on the final master output (after the
//! limiter, `core/render.rs`), plus a sample-peak hold.
//!
//! - **K-weighting**: the two-stage pre-filter (a high shelf of ≈ +4 dB above ≈ 1.5 kHz, then
//!   the RLB high-pass at ≈ 38 Hz), each a biquad whose coefficients are derived from the analog
//!   prototype by the bilinear transform for the actual sample rate (the formulation of
//!   libebur128; at 48 kHz it gives the coefficients printed in BS.1770). Both channels weigh
//!   1.0 (stereo, no surround channels).
//! - The filtered squares are summed in **100 ms** hops. **Momentary** loudness is the last 4
//!   hops (400 ms), **short-term** the last 30 (3 s), each `−0.691 + 10·log10(Σ mean squares)`
//!   LUFS, updated every hop.
//! - **Integrated** loudness (since the last [`Loudness::reset`]): the 400 ms gating blocks
//!   (one per hop, 75 % overlap) above the absolute gate (−70 LUFS) go into a fixed histogram of
//!   [`BINS`] bins of 0.01 LU from −70 to +10 LUFS, each holding its block count and the exact
//!   sum of their mean squares (so the means are exact; only a block within 0.01 LU of the
//!   relative gate may land on the wrong side of it). The relative gate is the abs-gated mean
//!   − 10 LU; the integrated value is the mean of the blocks above it. Bounded and preallocated:
//!   any length of programme costs the same memory, no allocation on the audio thread.
//! - **Peak**: the largest absolute sample value of either channel since the last reset (dBFS,
//!   a sample peak, not true peak).
//!
//! The core resets integrated and peak when the transport starts from stop (and on the UI's
//! click-to-reset, [`crate::core::Command::ResetLoudness`]); momentary and short-term run on.
//! The WAV export measures its rendered file with the same code ([`measure`]).

/// Histogram bins (0.01 LU each, −70..+10 LUFS).
pub const BINS: usize = 8000;
const BIN_LU: f64 = 0.01;
const ABS_GATE: f64 = -70.0;
const REL_GATE: f64 = -10.0;
/// Hops in the short-term window (3 s).
const SHORT_HOPS: usize = 30;
const MOMENTARY_HOPS: usize = 4;

/// Mean square sum → LUFS (−∞ for silence).
pub fn lufs(mean_square: f64) -> f64 {
    if mean_square > 0.0 {
        -0.691 + 10.0 * mean_square.log10()
    } else {
        f64::NEG_INFINITY
    }
}

/// One biquad (transposed direct form II, f64).
#[derive(Debug, Clone, Copy, Default)]
struct Biquad {
    b: [f64; 3],
    a: [f64; 2],
    z: [f64; 2],
}

impl Biquad {
    fn run(&mut self, x: f64) -> f64 {
        let y = self.b[0] * x + self.z[0];
        self.z[0] = self.b[1] * x - self.a[0] * y + self.z[1];
        self.z[1] = self.b[2] * x - self.a[1] * y;
        y
    }
}

/// The K-weighting pre-filter's two stages at `sample_rate` (bilinear transform of the analog
/// prototypes; libebur128's constants).
fn k_weighting(sample_rate: f64) -> [Biquad; 2] {
    use std::f64::consts::PI;
    // stage 1: the high shelf
    let f0 = 1_681.974_450_955_533;
    let g = 3.999_843_853_973_347;
    let q = 0.707_175_236_955_419_6;
    let k = (PI * f0 / sample_rate).tan();
    let vh = 10f64.powf(g / 20.0);
    let vb = vh.powf(0.499_666_774_154_541_6);
    let a0 = 1.0 + k / q + k * k;
    let shelf = Biquad {
        b: [
            (vh + vb * k / q + k * k) / a0,
            2.0 * (k * k - vh) / a0,
            (vh - vb * k / q + k * k) / a0,
        ],
        a: [2.0 * (k * k - 1.0) / a0, (1.0 - k / q + k * k) / a0],
        z: [0.0; 2],
    };
    // stage 2: the RLB high-pass
    let f0 = 38.135_470_876_024_44;
    let q = 0.500_327_037_323_877_3;
    let k = (PI * f0 / sample_rate).tan();
    let a0 = 1.0 + k / q + k * k;
    let hp = Biquad {
        b: [1.0, -2.0, 1.0],
        a: [2.0 * (k * k - 1.0) / a0, (1.0 - k / q + k * k) / a0],
        z: [0.0; 2],
    };
    [shelf, hp]
}

/// A loudness reading (LUFS; −∞: nothing measured / silence).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LoudnessReading {
    pub momentary: f64,
    pub short_term: f64,
    pub integrated: f64,
    /// Sample peak since the last reset (dBFS, −∞ for silence).
    pub peak_db: f64,
}

impl LoudnessReading {
    pub const SILENT: LoudnessReading = LoudnessReading {
        momentary: f64::NEG_INFINITY,
        short_term: f64::NEG_INFINITY,
        integrated: f64::NEG_INFINITY,
        peak_db: f64::NEG_INFINITY,
    };
}

/// The meter (see the module docs). Allocated in [`Loudness::new`]; [`Loudness::process`]
/// never allocates.
pub struct Loudness {
    filters: [[Biquad; 2]; 2],
    /// Frames per hop (100 ms).
    hop: usize,
    /// The current hop's sum of squares (both channels) and its frames.
    acc: f64,
    acc_n: usize,
    /// The last [`SHORT_HOPS`] hops' sums of squares (ring) and where the next one goes.
    hops: [f64; SHORT_HOPS],
    hop_pos: usize,
    /// Hops completed since the meter started (momentary / short-term) and since the reset
    /// (gating blocks).
    hops_total: u64,
    hops_since_reset: u64,
    hist_n: Box<[u32]>,
    hist_sum: Box<[f64]>,
    /// The bins in use (`lo > hi`: none).
    lo: usize,
    hi: usize,
    peak: f32,
    reading: LoudnessReading,
}

impl Loudness {
    pub fn new(sample_rate: u32) -> Self {
        let sr = sample_rate.max(1) as f64;
        let k = k_weighting(sr);
        Self {
            filters: [k, k],
            hop: ((0.1 * sr).round() as usize).max(1),
            acc: 0.0,
            acc_n: 0,
            hops: [0.0; SHORT_HOPS],
            hop_pos: 0,
            hops_total: 0,
            hops_since_reset: 0,
            hist_n: vec![0; BINS].into_boxed_slice(),
            hist_sum: vec![0.0; BINS].into_boxed_slice(),
            lo: BINS,
            hi: 0,
            peak: 0.0,
            reading: LoudnessReading::SILENT,
        }
    }

    /// Start integrated loudness and the peak over (the momentary / short-term windows run on;
    /// the hop grid restarts here, so the first gating block is the 400 ms after the reset).
    pub fn reset(&mut self) {
        if self.lo <= self.hi {
            self.hist_n[self.lo..=self.hi].fill(0);
            self.hist_sum[self.lo..=self.hi].fill(0.0);
        }
        self.lo = BINS;
        self.hi = 0;
        self.peak = 0.0;
        self.acc = 0.0;
        self.acc_n = 0;
        self.hops_since_reset = 0;
        self.reading.integrated = f64::NEG_INFINITY;
        self.reading.peak_db = f64::NEG_INFINITY;
    }

    /// The latest values.
    pub fn reading(&self) -> LoudnessReading {
        self.reading
    }

    /// Meter `l` / `r` (any length, the same for both). True when a hop completed (momentary,
    /// short-term and integrated changed); the peak is current after every call.
    pub fn process(&mut self, l: &[f32], r: &[f32]) -> bool {
        let mut hopped = false;
        let mut peak = self.peak;
        for (x, y) in l.iter().zip(r.iter()) {
            peak = peak.max(x.abs()).max(y.abs());
            let [fl, fr] = &mut self.filters;
            let sl = fl[0].run(*x as f64);
            let zl = fl[1].run(sl);
            let sr = fr[0].run(*y as f64);
            let zr = fr[1].run(sr);
            self.acc += zl * zl + zr * zr;
            self.acc_n += 1;
            if self.acc_n == self.hop {
                self.end_hop();
                hopped = true;
            }
        }
        // a filter state that went non-finite (it cannot from finite input) starts over
        if !self.acc.is_finite() {
            let k = self.filters[0];
            self.filters = [
                [
                    Biquad {
                        z: [0.0; 2],
                        ..k[0]
                    },
                    Biquad {
                        z: [0.0; 2],
                        ..k[1]
                    },
                ],
                [
                    Biquad {
                        z: [0.0; 2],
                        ..k[0]
                    },
                    Biquad {
                        z: [0.0; 2],
                        ..k[1]
                    },
                ],
            ];
            self.acc = 0.0;
        }
        if peak.is_finite() {
            self.peak = peak;
        }
        self.reading.peak_db = if self.peak > 0.0 {
            20.0 * (self.peak as f64).log10()
        } else {
            f64::NEG_INFINITY
        };
        hopped
    }

    fn end_hop(&mut self) {
        self.hops[self.hop_pos] = self.acc;
        self.hop_pos = (self.hop_pos + 1) % SHORT_HOPS;
        self.acc = 0.0;
        self.acc_n = 0;
        self.hops_total += 1;
        self.hops_since_reset += 1;
        let last = |n: usize, hops: &[f64; SHORT_HOPS], pos: usize| {
            (1..=n)
                .map(|i| hops[(pos + SHORT_HOPS - i) % SHORT_HOPS])
                .sum::<f64>()
        };
        let window = |n: usize| (n * self.hop) as f64;
        let m = last(MOMENTARY_HOPS, &self.hops, self.hop_pos) / window(MOMENTARY_HOPS);
        let s = last(SHORT_HOPS, &self.hops, self.hop_pos) / window(SHORT_HOPS);
        self.reading.momentary = lufs(m);
        self.reading.short_term = lufs(s);
        if self.hops_since_reset >= MOMENTARY_HOPS as u64 {
            self.add_block(m);
        }
    }

    /// One gating block (its mean square).
    fn add_block(&mut self, z: f64) {
        let level = lufs(z);
        if level <= ABS_GATE {
            return;
        }
        let i = (((level - ABS_GATE) / BIN_LU).floor().max(0.0) as usize).min(BINS - 1);
        self.hist_n[i] += 1;
        self.hist_sum[i] += z;
        self.lo = self.lo.min(i);
        self.hi = self.hi.max(i);
        self.reading.integrated = self.integrated();
    }

    /// The gated mean of the histogram (module docs).
    fn integrated(&self) -> f64 {
        if self.lo > self.hi {
            return f64::NEG_INFINITY;
        }
        let range = self.lo..=self.hi;
        let (n, sum) = range.clone().fold((0u64, 0f64), |(n, s), i| {
            (n + self.hist_n[i] as u64, s + self.hist_sum[i])
        });
        if n == 0 {
            return f64::NEG_INFINITY;
        }
        let gate = lufs(sum / n as f64) + REL_GATE;
        let (n, sum) = range.fold((0u64, 0f64), |(n, s), i| {
            // a bin is in when its centre is above the gate
            let centre = ABS_GATE + (i as f64 + 0.5) * BIN_LU;
            if centre > gate {
                (n + self.hist_n[i] as u64, s + self.hist_sum[i])
            } else {
                (n, s)
            }
        });
        if n == 0 {
            f64::NEG_INFINITY
        } else {
            lufs(sum / n as f64)
        }
    }
}

/// The loudness of a finished render (the export's report).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LoudnessReport {
    /// Integrated loudness (LUFS; −∞ for silence).
    pub integrated: f64,
    /// The largest short-term loudness (LUFS).
    pub max_short_term: f64,
    /// Sample peak (dBFS).
    pub peak_db: f64,
}

/// Measure a render (its first two channels; a mono one counts its channel twice, as a mono
/// file played on both speakers) with the same meter the master runs.
pub fn measure(buffer: &mdaw_dsp::buffer::AudioBuffer) -> LoudnessReport {
    let mut m = Loudness::new(buffer.sample_rate);
    let l = buffer.channels.first().map_or(&[][..], |c| c.as_slice());
    let r = buffer.channels.get(1).map_or(l, |c| c.as_slice());
    let mut max_short = f64::NEG_INFINITY;
    for (cl, cr) in l.chunks(4096).zip(r.chunks(4096)) {
        // per hop, so the short-term maximum sees every value
        let mut at = 0;
        while at < cl.len() {
            let n = (m.hop - m.acc_n).min(cl.len() - at);
            if m.process(&cl[at..at + n], &cr[at..at + n]) {
                max_short = max_short.max(m.reading().short_term);
            }
            at += n;
        }
    }
    let r = m.reading();
    LoudnessReport {
        integrated: r.integrated,
        max_short_term: max_short,
        peak_db: r.peak_db,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mdaw_dsp::buffer::AudioBuffer;

    fn sine(sr: u32, hz: f64, dbfs: f64, seconds: f64) -> Vec<f32> {
        let a = 10f64.powf(dbfs / 20.0);
        (0..(seconds * sr as f64) as usize)
            .map(|i| (a * (2.0 * std::f64::consts::PI * hz * i as f64 / sr as f64).sin()) as f32)
            .collect()
    }

    fn stereo(sr: u32, x: Vec<f32>) -> AudioBuffer {
        AudioBuffer {
            sample_rate: sr,
            channels: vec![x.clone(), x],
        }
    }

    /// The standard's reference: a 997 Hz / 1 kHz sine at −23 dBFS in both channels reads
    /// −23.0 LUFS (EBU Tech 3341 case 1 style), at 48 kHz within 0.1 LU and at 44.1 kHz within
    /// 0.2 LU, for integrated, momentary and short-term alike.
    #[test]
    fn a_minus_23_dbfs_sine_reads_minus_23_lufs() {
        for (sr, tol) in [(48_000, 0.1), (44_100, 0.2), (96_000, 0.1)] {
            for hz in [997.0, 1000.0] {
                let x = sine(sr, hz, -23.0, 20.0);
                let rep = measure(&stereo(sr, x.clone()));
                eprintln!(
                    "{sr} Hz, {hz} Hz sine at -23 dBFS: integrated {:.4} LUFS, short-term max \
                     {:.4}, peak {:.3} dBFS",
                    rep.integrated, rep.max_short_term, rep.peak_db
                );
                assert!((rep.integrated + 23.0).abs() < tol, "{sr} {hz}: {rep:?}");
                assert!(
                    (rep.max_short_term + 23.0).abs() < tol,
                    "{sr} {hz}: {rep:?}"
                );
                assert!((rep.peak_db + 23.0).abs() < 0.01, "{rep:?}");
                let mut m = Loudness::new(sr);
                m.process(&x, &x);
                let r = m.reading();
                assert!((r.momentary + 23.0).abs() < tol, "{r:?}");
                assert!((r.short_term + 23.0).abs() < tol, "{r:?}");
            }
        }
    }

    /// EBU Tech 3341 case 2-like: −33 dBFS reads −33 LUFS (the scale is linear in dB).
    #[test]
    fn ten_db_quieter_reads_ten_lu_lower() {
        let rep = measure(&stereo(48_000, sine(48_000, 1000.0, -33.0, 20.0)));
        assert!((rep.integrated + 33.0).abs() < 0.1, "{rep:?}");
    }

    /// A silent passage between two loud ones is gated out (absolute gate), and a much quieter
    /// passage too (relative gate: more than 10 LU under the programme).
    #[test]
    fn silence_and_quiet_passages_are_gated_out_of_the_integrated_value() {
        let sr = 48_000;
        let loud = sine(sr, 1000.0, -20.0, 10.0);
        let mut x = loud.clone();
        x.extend(std::iter::repeat_n(0.0, 10 * sr as usize));
        x.extend(loud.iter().copied());
        let rep = measure(&stereo(sr, x));
        assert!((rep.integrated + 20.0).abs() < 0.1, "silence: {rep:?}");
        let mut y = loud.clone();
        y.extend(sine(sr, 1000.0, -45.0, 10.0));
        y.extend(loud.iter().copied());
        let rep = measure(&stereo(sr, y));
        assert!((rep.integrated + 20.0).abs() < 0.1, "quiet: {rep:?}");
        // without gating the mean would have been ≈ 1.76 LU lower
        let mut m = Loudness::new(sr);
        let half = sine(sr, 1000.0, -26.0, 10.0);
        let mut z = loud.clone();
        z.extend(half);
        m.process(&z, &z);
        // −20 and −26 (within 10 LU): both count: 10·log10((1 + 0.251)/2) − 20 ≈ −22.04
        assert!(
            (m.reading().integrated + 22.04).abs() < 0.1,
            "{:?}",
            m.reading()
        );
    }

    #[test]
    fn reset_restarts_integrated_and_peak_only() {
        let sr = 48_000;
        let mut m = Loudness::new(sr);
        let a = sine(sr, 1000.0, -10.0, 5.0);
        m.process(&a, &a);
        assert!((m.reading().peak_db + 10.0).abs() < 0.01);
        m.reset();
        assert_eq!(m.reading().integrated, f64::NEG_INFINITY);
        assert_eq!(m.reading().peak_db, f64::NEG_INFINITY);
        assert!((m.reading().short_term + 10.0).abs() < 0.2, "runs on");
        let b = sine(sr, 1000.0, -30.0, 5.0);
        m.process(&b, &b);
        assert!(
            (m.reading().integrated + 30.0).abs() < 0.1,
            "{:?}",
            m.reading()
        );
        assert!((m.reading().peak_db + 30.0).abs() < 0.01);
    }

    #[test]
    fn the_k_filter_is_derived_for_the_sample_rate() {
        // BS.1770-4's printed 48 kHz coefficients
        let [s, h] = k_weighting(48_000.0);
        let close = |a: f64, b: f64| (a - b).abs() < 1e-8;
        assert!(close(s.b[0], 1.535_124_859_586_97));
        assert!(close(s.b[1], -2.691_696_189_406_38));
        assert!(close(s.b[2], 1.198_392_810_852_85));
        assert!(close(s.a[0], -1.690_659_293_182_41));
        assert!(close(s.a[1], 0.732_480_774_215_85));
        assert!(close(h.a[0], -1.990_047_454_833_98));
        assert!(close(h.a[1], 0.990_072_250_366_21));
        // and a different filter at another rate
        let [s44, _] = k_weighting(44_100.0);
        assert!((s44.b[0] - s.b[0]).abs() > 1e-3);
    }
}
