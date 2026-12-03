//! The master limiter: a look-ahead brickwall **sample-peak** limiter on the summed output, after
//! the master fader / +2 dB drive / soft clip (`core/render.rs`). Its output never exceeds the
//! ceiling (dBFS of a sample; there is no oversampled true-peak detection, so inter-sample peaks
//! of the reconstructed signal may go a little above it — the control is called "ceiling", not
//! "true peak").
//!
//! **Algorithm** (stereo linked, per sample `n`):
//! 1. the needed gain `g[n] = min(1, ceiling / max(|L[n]|, |R[n]|))`;
//! 2. a running minimum of `g` over the last `D + 1` samples (`D` = the look-ahead,
//!    [`lookahead_frames`]: 5 ms, 240 frames at 48 kHz), kept in a preallocated monotone queue;
//! 3. a program-style release: a fall of that minimum is taken at once, a rise is followed by a
//!    one-pole smoother ([`RELEASE_SECONDS`], ≈ 150 ms time constant);
//! 4. a moving average of the smoothed gain over the same `D + 1` samples (a running sum): the
//!    attack becomes a linear ramp spread across the look-ahead window;
//! 5. the signal is delayed by `D` frames (a preallocated delay line) and multiplied by it.
//!
//! Why nothing overshoots: a peak entering at `t` holds the minimum (2) at or below its gain for
//! `t..=t + D`; the smoothed gain (3) is never above the minimum; so the average (4) at `t + D`,
//! exactly when that peak leaves the delay line, is at or below its gain. A final clamp to the
//! ceiling catches float rounding and the one case the analysis cannot foresee: a **lower
//! ceiling set while audio is in the look-ahead window** — the (at most 5 ms of) samples
//! already analysed against the old ceiling are clipped to the new one as they leave; every
//! later sample is limited normally. A higher ceiling simply applies from the next sample.
//!
//! **Latency.** While on, the whole mix (clicks, previews, live input) leaves `D` frames later.
//! The engine adds `D` to its delay compensation (`engine/io.rs`: recorded takes and captured
//! notes are moved earlier by it) and the WAV export renders `D` frames more and drops them
//! from the start (`engine/export_wav.rs`), so the file still starts at beat 0.
//!
//! **Off is out of the path.** A limiter that is off and has finished fading out is never run:
//! the master output is bit-identical to a core without it, and no state is touched.
//!
//! **Switching** ([`Limiter::set`]) crossfades between the direct signal and the limited one
//! over [`TOGGLE_FADE_SECONDS`] (10 ms), so there is no step. Turning it on from off first runs
//! the limiter silently for `D` frames (the delay line and the analysis fill with the signal's
//! real history; the output is still the direct one), then fades in. During the fade the two
//! paths are the same audio `D` frames apart: what is heard is a brief 10 ms blend of the two
//! (a comb-like smear, no click), after which everything is `D` frames later (or earlier,
//! switching off). During the fade-in a hot direct signal is not limited yet (it is blended
//! out over the 10 ms). An `instant` switch (a fresh core, the export) skips the warm-up and
//! the fade: the delay line starts from silence, which is the true history at that point.
//!
//! Everything is allocated in [`Limiter::new`]; [`Limiter::process`] never allocates.

use super::Q;

/// The look-ahead (s).
pub const LOOKAHEAD_SECONDS: f64 = 0.005;
/// The release time constant (s).
pub const RELEASE_SECONDS: f64 = 0.15;
/// The on / off crossfade (s).
pub const TOGGLE_FADE_SECONDS: f64 = 0.01;

/// The limiter's look-ahead (its latency while on) at `sample_rate`, in frames (≥ 1).
pub fn lookahead_frames(sample_rate: u32) -> u32 {
    ((LOOKAHEAD_SECONDS * sample_rate.max(1) as f64).round() as u32).max(1)
}

/// dBFS → linear.
fn db_to_gain(db: f64) -> f32 {
    10f64.powf(db / 20.0) as f32
}

/// See the module docs.
pub struct Limiter {
    /// The look-ahead `D` (frames).
    la: usize,
    /// Delay lines (`D` frames each) and their position.
    dl: Box<[f32]>,
    dr: Box<[f32]>,
    pos: usize,
    /// The running minimum: a monotone queue (ring of `D + 1`) of (sample index, needed gain).
    q_idx: Box<[u64]>,
    q_val: Box<[f32]>,
    q_head: usize,
    q_len: usize,
    /// Samples analysed since the last reset.
    n: u64,
    /// The release smoother's gain.
    rel: f32,
    rel_coef: f32,
    /// The averaging window (`D + 1` smoothed gains) and its sum.
    avg: Box<[f32]>,
    avg_pos: usize,
    avg_sum: f64,
    ceiling: f32,
    /// Wanted on.
    on: bool,
    /// Warm-up frames left before the fade-in.
    warm: usize,
    /// The limited path's share of the output (0: direct, 1: limited).
    mix: f32,
    step: f32,
}

impl Limiter {
    pub fn new(sample_rate: u32) -> Self {
        let sr = sample_rate.max(1) as f64;
        let la = lookahead_frames(sample_rate) as usize;
        let fade = (TOGGLE_FADE_SECONDS * sr).round().max(1.0);
        let mut l = Self {
            la,
            dl: vec![0.0; la].into_boxed_slice(),
            dr: vec![0.0; la].into_boxed_slice(),
            pos: 0,
            q_idx: vec![0; la + 1].into_boxed_slice(),
            q_val: vec![0.0; la + 1].into_boxed_slice(),
            q_head: 0,
            q_len: 0,
            n: 0,
            rel: 1.0,
            rel_coef: (1.0 - (-1.0 / (RELEASE_SECONDS * sr)).exp()) as f32,
            avg: vec![1.0; la + 1].into_boxed_slice(),
            avg_pos: 0,
            avg_sum: (la + 1) as f64,
            ceiling: db_to_gain(mdaw_model::types::DEFAULT_LIMITER_CEILING_DB),
            on: false,
            warm: 0,
            mix: 0.0,
            step: (1.0 / fade) as f32,
        };
        l.reset();
        l
    }

    /// The look-ahead (frames).
    pub fn lookahead(&self) -> usize {
        self.la
    }

    /// The linear ceiling.
    pub fn ceiling(&self) -> f32 {
        self.ceiling
    }

    /// Whether the limiter runs (on, or still fading out).
    pub fn active(&self) -> bool {
        self.on || self.mix > 0.0
    }

    /// On / off and the ceiling (dBFS, clamped to −12..0). `instant`: no warm-up and no
    /// crossfade (see the module docs).
    pub fn set(&mut self, on: bool, ceiling_db: f64, instant: bool) {
        self.ceiling = db_to_gain(mdaw_model::types::MasterSettings::clamp_ceiling(ceiling_db));
        if on && !self.active() {
            // from off: the analysis starts from silence
            self.reset();
            self.warm = if instant { 0 } else { self.la };
        }
        if instant {
            self.warm = 0;
            if !on && self.active() {
                self.reset();
            }
            self.mix = if on { 1.0 } else { 0.0 };
        }
        self.on = on;
    }

    fn reset(&mut self) {
        self.dl.fill(0.0);
        self.dr.fill(0.0);
        self.pos = 0;
        self.q_head = 0;
        self.q_len = 0;
        self.n = 0;
        self.rel = 1.0;
        self.avg.fill(1.0);
        self.avg_pos = 0;
        self.avg_sum = self.avg.len() as f64;
    }

    /// Limit one quantum in place. Returns the smallest gain applied to the limited path in it
    /// (1: no reduction, or the limiter is off).
    pub fn process(&mut self, l: &mut [f32; Q], r: &mut [f32; Q]) -> f32 {
        if !self.active() {
            return 1.0;
        }
        let w = self.la + 1;
        let c = self.ceiling;
        let mut min_gain = 1f32;
        for k in 0..Q {
            let (xl, xr) = (l[k], r[k]);
            // 1. the needed gain
            let peak = xl.abs().max(xr.abs());
            let need = if peak > c { c / peak } else { 1.0 };
            // 2. its minimum over the window (monotone queue): the entry that left the window
            // goes first, so the queue never holds more than the window
            while self.q_len > 0 && self.q_idx[self.q_head] + w as u64 <= self.n {
                self.q_head = (self.q_head + 1) % w;
                self.q_len -= 1;
            }
            while self.q_len > 0 {
                let back = (self.q_head + self.q_len - 1) % w;
                if self.q_val[back] >= need {
                    self.q_len -= 1;
                } else {
                    break;
                }
            }
            let at = (self.q_head + self.q_len) % w;
            self.q_idx[at] = self.n;
            self.q_val[at] = need;
            self.q_len += 1;
            let held = self.q_val[self.q_head];
            self.n += 1;
            // 3. instant fall, smoothed rise
            self.rel = if held < self.rel {
                held
            } else {
                self.rel + (held - self.rel) * self.rel_coef
            };
            // 4. the average over the window
            self.avg_sum += self.rel as f64 - self.avg[self.avg_pos] as f64;
            self.avg[self.avg_pos] = self.rel;
            self.avg_pos = (self.avg_pos + 1) % w;
            let g = ((self.avg_sum / w as f64) as f32).min(1.0);
            min_gain = min_gain.min(g);
            // 5. the delayed signal × the gain, clamped to the ceiling
            let yl = (self.dl[self.pos] * g).clamp(-c, c);
            let yr = (self.dr[self.pos] * g).clamp(-c, c);
            self.dl[self.pos] = xl;
            self.dr[self.pos] = xr;
            self.pos = (self.pos + 1) % self.la;
            // the switch's crossfade
            if self.on {
                if self.warm > 0 {
                    self.warm -= 1;
                } else {
                    self.mix = (self.mix + self.step).min(1.0);
                }
            } else {
                self.mix = (self.mix - self.step).max(0.0);
            }
            let m = self.mix;
            if m >= 1.0 {
                l[k] = yl;
                r[k] = yr;
            } else if m > 0.0 {
                l[k] = xl + (yl - xl) * m;
                r[k] = xr + (yr - xr) * m;
            }
            // (m == 0: the direct sample stays)
        }
        min_gain
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SR: u32 = 48_000;

    /// A hot signal: a 0 dBFS-plus sine with spikes up to +12 dB, different on each channel.
    fn hot(i: usize) -> (f32, f32) {
        let t = i as f32 / SR as f32;
        let s = (t * 2.0 * std::f32::consts::PI * 97.0).sin() * 1.6;
        let spike = if i % 1013 < 3 { 4.0 } else { 0.0 };
        let l = s + spike * if i.is_multiple_of(2) { 1.0 } else { -1.0 };
        let r = (t * 2.0 * std::f32::consts::PI * 151.0).cos() * 0.9 - spike * 0.5;
        (l, r)
    }

    fn run(
        lim: &mut Limiter,
        quanta: usize,
        from: usize,
        src: impl Fn(usize) -> (f32, f32),
    ) -> Vec<(f32, f32)> {
        let mut out = Vec::with_capacity(quanta * Q);
        for q in 0..quanta {
            let (mut l, mut r) = ([0f32; Q], [0f32; Q]);
            for k in 0..Q {
                (l[k], r[k]) = src(from + q * Q + k);
            }
            lim.process(&mut l, &mut r);
            out.extend(l.iter().copied().zip(r.iter().copied()));
        }
        out
    }

    #[test]
    fn the_look_ahead_is_5_ms() {
        assert_eq!(lookahead_frames(48_000), 240);
        assert_eq!(lookahead_frames(44_100), 221);
        assert_eq!(lookahead_frames(96_000), 480);
    }

    #[test]
    fn no_output_sample_exceeds_the_ceiling_across_blocks() {
        for db in [-1.0, -6.0, 0.0, -12.0] {
            let mut lim = Limiter::new(SR);
            lim.set(true, db, true);
            let c = lim.ceiling();
            let out = run(&mut lim, 800, 0, hot);
            let worst = out
                .iter()
                .fold(0f32, |m, (l, r)| m.max(l.abs()).max(r.abs()));
            assert!(worst <= c, "{db} dB: {worst} > {c}");
            // and it does limit, not mute: the loud parts sit near the ceiling
            assert!(worst > 0.95 * c, "{db} dB: {worst}");
        }
    }

    #[test]
    fn a_ceiling_change_mid_stream_holds_from_the_next_sample() {
        let mut lim = Limiter::new(SR);
        lim.set(true, -1.0, true);
        let a = run(&mut lim, 100, 0, hot);
        let c1 = lim.ceiling();
        assert!(a.iter().all(|(l, r)| l.abs() <= c1 && r.abs() <= c1));
        lim.set(true, -9.0, false);
        let c2 = lim.ceiling();
        let b = run(&mut lim, 200, 100 * Q, hot);
        let worst = b.iter().fold(0f32, |m, (l, r)| m.max(l.abs()).max(r.abs()));
        assert!(worst <= c2, "{worst} > {c2}");
        lim.set(true, -0.1, false);
        let c3 = lim.ceiling();
        let d = run(&mut lim, 200, 300 * Q, hot);
        assert!(d.iter().all(|(l, r)| l.abs() <= c3 && r.abs() <= c3));
    }

    #[test]
    fn quiet_material_passes_unchanged_apart_from_the_delay() {
        let quiet = |i: usize| {
            let t = i as f32 / SR as f32;
            let v = (t * 2.0 * std::f32::consts::PI * 440.0).sin() * 0.5;
            (v, -v * 0.7)
        };
        let mut lim = Limiter::new(SR);
        lim.set(true, -1.0, true);
        let out = run(&mut lim, 100, 0, quiet);
        let d = lim.lookahead();
        for (i, (l, r)) in out.iter().enumerate() {
            let want = if i < d { (0.0, 0.0) } else { quiet(i - d) };
            assert_eq!((*l, *r), want, "frame {i}");
        }
    }

    #[test]
    fn an_off_limiter_is_the_direct_path() {
        let mut lim = Limiter::new(SR);
        let out = run(&mut lim, 50, 0, hot);
        for (i, (l, r)) in out.iter().enumerate() {
            assert_eq!(
                (l.to_bits(), r.to_bits()),
                (hot(i).0.to_bits(), hot(i).1.to_bits())
            );
        }
        // on, then off again: once faded out it is the direct path again, bit for bit
        lim.set(true, -1.0, false);
        run(&mut lim, 50, 50 * Q, hot);
        lim.set(false, -1.0, false);
        run(&mut lim, 10, 100 * Q, hot);
        assert!(!lim.active());
        let out = run(&mut lim, 20, 110 * Q, hot);
        for (i, (l, r)) in out.iter().enumerate() {
            let x = hot(110 * Q + i);
            assert_eq!((l.to_bits(), r.to_bits()), (x.0.to_bits(), x.1.to_bits()));
        }
    }

    #[test]
    fn switching_crossfades_without_a_jump() {
        // a 0.5 amplitude 200 Hz sine (below the ceiling: the two paths differ by the delay)
        let sine = |i: usize| {
            let v = (i as f32 / SR as f32 * 2.0 * std::f32::consts::PI * 200.0).sin() * 0.5;
            (v, v)
        };
        let own_step = 0.5 * 2.0 * std::f32::consts::PI * 200.0 / SR as f32;
        let mut lim = Limiter::new(SR);
        let mut out = run(&mut lim, 20, 0, sine);
        lim.set(true, -1.0, false);
        out.extend(run(&mut lim, 40, 20 * Q, sine));
        lim.set(false, -1.0, false);
        out.extend(run(&mut lim, 40, 60 * Q, sine));
        let worst = out
            .windows(2)
            .map(|w| (w[1].0 - w[0].0).abs())
            .fold(0f32, f32::max);
        assert!(worst < own_step + 0.01, "{worst} vs {own_step}");
    }

    #[test]
    fn gain_reduction_is_reported_and_recovers() {
        let mut lim = Limiter::new(SR);
        lim.set(true, -6.0, true);
        let mut g = 1.0;
        for _ in 0..20 {
            let (mut l, mut r) = ([1.0f32; Q], [1.0f32; Q]);
            g = lim.process(&mut l, &mut r);
        }
        assert!((20.0 * g.log10() + 6.0).abs() < 0.01, "{g}");
        // silence: the release brings the gain back up (≈150 ms time constant)
        for _ in 0..(SR as usize / Q) {
            let (mut l, mut r) = ([0f32; Q], [0f32; Q]);
            g = lim.process(&mut l, &mut r);
        }
        assert!(g > 0.99, "{g}");
    }
}
