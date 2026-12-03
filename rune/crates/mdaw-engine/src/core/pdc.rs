//! Plugin delay compensation (PDC).
//!
//! A hosted plugin that reports a processing delay (a look-ahead limiter, a linear-phase EQ, an
//! amp simulator's oversampling) plays its track that much late. The control side tells the core
//! each slot's **latency** ([`super::Command::SetSlotLatency`]: the sum of the active insert
//! plugins' latencies plus the plugin instrument's, in frames at the core's rate, re-sent on
//! every chain change and when a plugin changes its own latency, `engine/io.rs`). The core
//! delays every slot's output by `max − own` frames before it joins the mix, where `max` is the
//! largest latency of any slot, so all tracks line up sample-accurately; the metronome and
//! count-in clicks are delayed by `max` too. A slot whose delay is 0 (every slot of a project
//! without a latent plugin) takes the direct path: its output is bit-identical to a core
//! without PDC and no delay line is touched.
//!
//! **Storage.** One stereo ring of [`RING`] frames per slot plus one for the clicks, allocated
//! zeroed in `Core::new` as one block (≈ 128 KiB per slot, ≈ 33 MiB for the live core's
//! [`super::MAX_SLOTS`]; the block comes from the system's zero pages, so only the rings that
//! are used become resident, and their first use may take a page fault on the audio thread).
//! A latency beyond [`MAX_COMPENSATION`] frames (341 ms at 48 kHz, 170 ms at 96 kHz) is clamped:
//! such a slot plays that much early against the others.
//!
//! **Changes.** A change of a slot's delay (a latent plugin added, removed, bypassed or
//! reordered anywhere, or a latency change) crossfades linearly from the old read position to
//! the new one over [`FADE`] frames: no click, the audio in between is skipped (shorter delay)
//! or repeated / stretched into the gap (longer delay). A slot that was silent before (no
//! instrument, nothing playing) starts straight at its new delay. A slot that goes idle while
//! its ring still holds audio keeps being flushed until that tail has played out.
//!
//! **Return tracks.** The core runs two of these: `Core::comp` for the normal slots (their
//! sends are tapped after it, so every source reaches a return aligned) and `Core::bus_comp`,
//! the bus stage after the sends, where only the return slots have a latency of their own (the
//! largest one, `R`, delays every normal slot and the clicks; a return by `R − own`). Without a
//! latent return the bus stage is the direct path everywhere. See `core/render.rs`. Both are
//! allocated in `Core::new` (twice the storage below; still zero pages until a ring is used).
//!
//! **Live playing.** Nothing can be compensated backwards: a monitored live input and live-played
//! notes go through their slot's delay like everything else, so while a latent plugin is in the
//! project everything heard — live input, live keys and pads, the clicks — is `max` frames later
//! than without it (honest and simple; the alternative, "low-latency monitoring" that bypasses
//! the compensation for armed tracks, would put the live signal off the grid against the
//! backing). Audio takes are placed `max` earlier on top of the round-trip compensation, since
//! the player played against a mix that came out `max` late (`engine/io.rs`).

use super::Q;

/// Frames of one slot's ring (a power of two: indices wrap with a mask).
pub const RING: usize = 16_384;
const MASK: usize = RING - 1;
/// The largest delay a slot gets (a latency beyond it is clamped).
pub const MAX_COMPENSATION: u32 = (RING - 1) as u32;
/// Crossfade length of a delay change (frames; ≈ 5 ms at 48 kHz).
pub const FADE: u32 = 256;

/// One slot's delay state (one per slot, the clicks' last).
#[derive(Debug, Clone, Copy, Default)]
struct Lane {
    /// The slot's own latency (frames, clamped).
    own: u32,
    /// The delay its output gets now (`max − own`).
    delay: u32,
    /// The delay being faded out, while `fade > 0`.
    from: u32,
    /// Crossfade frames left.
    fade: u32,
    /// Write index into the ring.
    pos: usize,
    /// The quantum the ring continues at: it holds the slot's output up to there (another
    /// quantum: the ring is stale and starts over).
    next: u64,
    /// The quantum after the last one the slot was heard in (delayed or direct).
    heard: u64,
    /// Frames of silence written since the slot went idle (its tail is flushed).
    tail: u32,
    /// The ring may hold non-zero samples.
    dirty: bool,
    /// Frames written since the ring started over while the slot was heard (it has no history
    /// from before: a delayed read fades in as history builds up). `u32::MAX`: full history.
    fresh: u32,
}

impl Lane {
    fn needs_ring(&self) -> bool {
        self.delay > 0 || self.fade > 0
    }

    /// The furthest back a read reaches.
    fn span(&self) -> u32 {
        if self.fade > 0 {
            self.delay.max(self.from)
        } else {
            self.delay
        }
    }
}

/// Every slot's compensation delay (see the module docs). Allocated once; nothing here
/// allocates afterwards.
pub(super) struct Compensation {
    lanes: Box<[Lane]>,
    /// `lanes.len()` stereo rings, each `[left; RING][right; RING]`.
    ring: Box<[f32]>,
    max: u32,
    /// Frames until every lane is surely settled after the last change (fades done, tails
    /// flushed): until then idle slots are checked for a tail to flush.
    settle: u32,
}

impl Compensation {
    /// Lanes for `slots` slots and the clicks.
    pub fn new(slots: usize) -> Self {
        let lanes = slots + 1;
        let lane = Lane {
            next: u64::MAX,
            heard: u64::MAX,
            ..Lane::default()
        };
        Self {
            lanes: vec![lane; lanes].into_boxed_slice(),
            ring: vec![0f32; lanes * 2 * RING].into_boxed_slice(),
            max: 0,
            settle: 0,
        }
    }

    /// The clicks' lane.
    pub fn click_lane(&self) -> usize {
        self.lanes.len() - 1
    }

    /// The largest slot latency (what every slot is aligned to; the clicks' delay).
    #[cfg(test)]
    pub fn max(&self) -> u32 {
        self.max
    }

    /// Whether any compensation is in effect or still settling (idle slots may hold a tail).
    pub fn engaged(&self) -> bool {
        self.max > 0 || self.settle > 0
    }

    /// Whether `lane`'s output is delayed (or crossfading) now: [`Self::process`] changes it.
    pub fn delays(&self, lane: usize) -> bool {
        self.lanes.get(lane).is_some_and(Lane::needs_ring)
    }

    /// Set slot `slot`'s latency; every lane's delay follows the new maximum.
    pub fn set_latency(&mut self, slot: usize, frames: u32) {
        if slot >= self.click_lane() {
            return;
        }
        let frames = frames.min(MAX_COMPENSATION);
        if self.lanes[slot].own == frames {
            return;
        }
        self.lanes[slot].own = frames;
        self.max = self.lanes.iter().map(|l| l.own).max().unwrap_or(0);
        let max = self.max;
        for lane in self.lanes.iter_mut() {
            let delay = max - lane.own;
            if delay != lane.delay {
                // (a change during a fade restarts it from the newer delay)
                lane.from = lane.delay;
                lane.fade = FADE;
                lane.delay = delay;
            }
        }
        self.settle = FADE + MAX_COMPENSATION + Q as u32;
    }

    /// One quantum has been rendered.
    pub fn end_quantum(&mut self) {
        self.settle = self.settle.saturating_sub(Q as u32);
    }

    /// Delay one quantum of `lane`'s output (starting at frame `q0`) in place. A lane at delay 0
    /// is left untouched (the direct path).
    pub fn process(&mut self, lane: usize, q0: u64, l: &mut [f32; Q], r: &mut [f32; Q]) {
        let Some(st) = self.lanes.get_mut(lane) else {
            return;
        };
        let heard_before = st.heard == q0;
        st.heard = q0 + Q as u64;
        st.tail = 0;
        if !st.needs_ring() {
            return;
        }
        self.run(lane, q0, l, r, heard_before);
    }

    /// Whether idle slot `lane` still has a tail in its ring to play out.
    pub fn holds_tail(&self, lane: usize, q0: u64) -> bool {
        self.lanes
            .get(lane)
            .is_some_and(|st| st.next == q0 && st.needs_ring() && st.tail < st.span())
    }

    /// One quantum of an idle lane's tail into `l` / `r` (overwritten).
    pub fn flush(&mut self, lane: usize, q0: u64, l: &mut [f32; Q], r: &mut [f32; Q]) {
        l.fill(0.0);
        r.fill(0.0);
        let Some(st) = self.lanes.get_mut(lane) else {
            return;
        };
        st.heard = q0 + Q as u64;
        st.tail = st.tail.saturating_add(Q as u32);
        self.run(lane, q0, l, r, true);
    }

    fn run(&mut self, lane: usize, q0: u64, l: &mut [f32; Q], r: &mut [f32; Q], heard: bool) {
        let st = &mut self.lanes[lane];
        let ring = &mut self.ring[lane * 2 * RING..(lane + 1) * 2 * RING];
        let (rl, rr) = ring.split_at_mut(RING);
        if st.next != q0 {
            // The ring is stale: it starts from silence.
            if st.dirty {
                rl.fill(0.0);
                rr.fill(0.0);
            }
            st.pos = 0;
            if heard {
                // The slot was heard direct until now: its delayed signal fades in from where
                // the ring starts.
                st.fresh = 0;
            } else {
                // Nothing was heard from the slot before: no old position to fade from, and its
                // silent past is its true history.
                st.fade = 0;
                st.fresh = u32::MAX;
            }
        }
        st.next = q0 + Q as u64;
        st.dirty = true;
        let (delay, from) = (st.delay as usize, st.from as usize);
        for k in 0..Q {
            let pos = st.pos;
            rl[pos] = l[k];
            rr[pos] = r[k];
            st.fresh = st.fresh.saturating_add(1);
            let at = (pos + RING - delay) & MASK;
            let g_at = onset(st.fresh, delay);
            if st.fade > 0 {
                st.fade -= 1;
                let g = 1.0 - st.fade as f32 / FADE as f32;
                let old = (pos + RING - from) & MASK;
                let g_old = (1.0 - g) * onset(st.fresh, from);
                let g_new = g * g_at;
                l[k] = rl[old] * g_old + rl[at] * g_new;
                r[k] = rr[old] * g_old + rr[at] * g_new;
            } else if g_at < 1.0 {
                l[k] = rl[at] * g_at;
                r[k] = rr[at] * g_at;
            } else {
                l[k] = rl[at];
                r[k] = rr[at];
            }
            st.pos = (pos + 1) & MASK;
        }
    }
}

/// Gain of a read `delay` frames back when the ring holds `fresh` frames of history: 1 with
/// enough history (or none needed), a fade-in over [`FADE`] frames from the first frame of it.
fn onset(fresh: u32, delay: usize) -> f32 {
    if delay == 0 || fresh == u32::MAX {
        return 1.0;
    }
    let avail = fresh as i64 - delay as i64;
    if avail <= 0 {
        0.0
    } else {
        (avail as f32 / FADE as f32).min(1.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn impulse_at(i: usize) -> [f32; Q] {
        let mut b = [0f32; Q];
        b[i] = 1.0;
        b
    }

    #[test]
    fn a_lane_at_delay_zero_leaves_its_signal_untouched() {
        let mut c = Compensation::new(2);
        let (mut l, mut r) = (impulse_at(5), impulse_at(7));
        c.process(0, 0, &mut l, &mut r);
        assert_eq!((l, r), (impulse_at(5), impulse_at(7)));
        assert!(!c.engaged());
    }

    #[test]
    fn every_lane_is_delayed_to_the_largest_latency() {
        let mut c = Compensation::new(3);
        c.set_latency(1, 200);
        c.set_latency(2, 50);
        assert_eq!(c.max(), 200);
        // lane 0 (nothing heard before): straight to 200 frames, no fade
        let mut out = Vec::new();
        for q in 0..4u64 {
            let (mut l, mut r) = if q == 0 {
                (impulse_at(10), impulse_at(10))
            } else {
                ([0f32; Q], [0f32; Q])
            };
            c.process(0, q * Q as u64, &mut l, &mut r);
            out.extend_from_slice(&l);
        }
        let at: Vec<usize> = (0..out.len()).filter(|i| out[*i] != 0.0).collect();
        assert_eq!(at, vec![210]);
        assert_eq!(out[210], 1.0);
    }

    #[test]
    fn a_latency_beyond_the_cap_is_clamped() {
        let mut c = Compensation::new(2);
        c.set_latency(0, 1_000_000);
        assert_eq!(c.max(), MAX_COMPENSATION);
    }

    #[test]
    fn a_delay_change_on_a_heard_lane_crossfades_without_a_jump() {
        let mut c = Compensation::new(2);
        // a steady DC through lane 0, heard direct
        let (mut l, mut r) = ([0.5f32; Q], [0.5f32; Q]);
        c.process(0, 0, &mut l, &mut r);
        c.set_latency(1, 64);
        let mut out = Vec::new();
        for q in 1..5u64 {
            let (mut l, mut r) = ([0.5f32; Q], [0.5f32; Q]);
            c.process(0, q * Q as u64, &mut l, &mut r);
            out.extend_from_slice(&l);
        }
        // fades from the direct signal into (64 frames of silence, then the signal)
        let max_step = out
            .windows(2)
            .map(|w| (w[1] - w[0]).abs())
            .fold(0f32, f32::max);
        assert!(max_step < 0.01, "no click ({max_step})");
        assert!((out[out.len() - 1] - 0.5).abs() < 1e-6);
    }

    #[test]
    fn an_idle_lane_plays_out_its_tail_then_stops() {
        let mut c = Compensation::new(2);
        c.set_latency(1, 300);
        let (mut l, mut r) = (impulse_at(100), impulse_at(100));
        c.process(0, 0, &mut l, &mut r);
        let mut q0 = Q as u64;
        let mut heard = None;
        let mut flushed = 0;
        while c.holds_tail(0, q0) {
            c.flush(0, q0, &mut l, &mut r);
            if let Some(i) = l.iter().position(|x| *x != 0.0) {
                heard = Some(q0 as usize + i);
            }
            q0 += Q as u64;
            flushed += 1;
        }
        assert_eq!(heard, Some(400));
        assert_eq!(flushed, 3, "300 frames of tail: three quanta");
    }
}
