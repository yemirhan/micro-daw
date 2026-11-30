//! A slot's sends to return slots (audio thread side; the doc's rules are in
//! `mdaw-model/src/doc/sends.rs`).
//!
//! Each slot holds [`LANES`] = 2 × [`MAX_SLOT_SENDS`] send lanes, preallocated: a lane is a
//! target slot and a linear gain with a ramp. [`SendLanes::apply`] matches a new
//! [`SendSet`] to the lanes by target: a target that stays ramps from its current gain to the
//! new one, a new target takes a free lane and ramps up from 0, a target that went ramps down to
//! 0 and frees its lane at the end of the ramp. Every ramp is linear over the core's
//! [`super::SEND_RAMP_SECONDS`] (no click on a knob move, a new send or a removed one), unless
//! the set says `instant` (a fresh slot, the export). The doubled lane count leaves room for the
//! sends ramping out next to a full set ramping in; only when edits come faster than the ramp so
//! that no lane is free is the quietest leaving lane cut at once.
//!
//! [`SendLanes::mix`] adds one quantum of the slot's post-fader output × each lane's gain into
//! the target's accumulator (`Core::ret_in`), when that target is a return slot (any other
//! target is skipped; ramps advance either way). Nothing here allocates.

use super::{MAX_SLOT_SENDS, NO_SEND, Q, SendSet};

/// Lanes per slot (see the module docs).
pub(super) const LANES: usize = 2 * MAX_SLOT_SENDS;

#[derive(Debug, Clone, Copy)]
struct Lane {
    target: usize,
    gain: f32,
    /// The ramp's end value and per-frame step; `left` frames to go (0: steady at `gain`).
    to: f32,
    step: f32,
    left: u32,
    /// Ramping out: the lane frees itself when the ramp ends.
    leaving: bool,
}

const FREE: Lane = Lane {
    target: NO_SEND,
    gain: 0.0,
    to: 0.0,
    step: 0.0,
    left: 0,
    leaving: false,
};

impl Lane {
    fn ramp(&mut self, to: f32, frames: u32) {
        if frames == 0 {
            self.gain = to;
            self.left = 0;
        } else {
            self.step = (to - self.gain) / frames as f32;
            self.left = frames;
        }
        self.to = to;
    }

    /// The ramp's end: a leaving lane is free.
    fn settle(&mut self) {
        if self.left == 0 && self.leaving {
            *self = FREE;
        }
    }
}

/// One slot's send lanes.
#[derive(Debug, Clone, Copy)]
pub(super) struct SendLanes {
    lanes: [Lane; LANES],
}

impl SendLanes {
    pub fn new() -> Self {
        Self {
            lanes: [FREE; LANES],
        }
    }

    /// Whether any lane sends (or ramps out).
    pub fn active(&self) -> bool {
        self.lanes.iter().any(|l| l.target != NO_SEND)
    }

    /// Take a new set of sends (module docs). `ramp`: the ramp length in frames.
    pub fn apply(&mut self, set: &SendSet, ramp: u32) {
        let frames = if set.instant { 0 } else { ramp };
        let wanted = |t: usize| t != NO_SEND && set.sends.iter().any(|(x, _)| *x == t);
        // targets that went ramp out
        for l in self.lanes.iter_mut() {
            if l.target != NO_SEND && !wanted(l.target) {
                l.leaving = true;
                l.ramp(0.0, frames);
                l.settle();
            }
        }
        for (i, &(target, gain)) in set.sends.iter().enumerate() {
            if target == NO_SEND || set.sends[..i].iter().any(|(x, _)| *x == target) {
                continue;
            }
            let gain = if gain.is_finite() { gain.max(0.0) } else { 0.0 };
            let idx = match self.lanes.iter().position(|l| l.target == target) {
                Some(i) => Some(i),
                None => {
                    let free = self.lanes.iter().position(|l| l.target == NO_SEND);
                    // no free lane: the quietest one ramping out is cut
                    let idx = free.or_else(|| {
                        self.lanes
                            .iter()
                            .enumerate()
                            .filter(|(_, l)| l.leaving)
                            .min_by(|a, b| a.1.gain.total_cmp(&b.1.gain))
                            .map(|(i, _)| i)
                    });
                    if let Some(i) = idx {
                        self.lanes[i] = Lane { target, ..FREE };
                    }
                    idx
                }
            };
            if let Some(i) = idx {
                let l = &mut self.lanes[i];
                l.leaving = false;
                l.ramp(gain, frames);
            }
        }
    }

    /// Cut every lane that targets `slot` at once (the slot stopped being a return: nothing may
    /// leak into a slot reused by another track).
    pub fn cut(&mut self, slot: usize) {
        for l in self.lanes.iter_mut().filter(|l| l.target == slot) {
            *l = FREE;
        }
    }

    /// Add `l` / `r` × each lane's gain into its target's row of `acc` when `returns` says the
    /// target is a return slot (module docs); every ramp advances one quantum.
    pub fn mix(&mut self, l: &[f32; Q], r: &[f32; Q], acc: &mut [[[f32; Q]; 2]], returns: &[bool]) {
        for lane in self.lanes.iter_mut().filter(|x| x.target != NO_SEND) {
            let into = match (acc.get_mut(lane.target), returns.get(lane.target)) {
                (Some(a), Some(true)) => Some(a),
                _ => None,
            };
            match into {
                Some([al, ar]) => {
                    if lane.left == 0 {
                        let g = lane.gain;
                        if g != 0.0 {
                            for k in 0..Q {
                                al[k] += l[k] * g;
                                ar[k] += r[k] * g;
                            }
                        }
                    } else {
                        for k in 0..Q {
                            if lane.left > 0 {
                                lane.left -= 1;
                                lane.gain = if lane.left == 0 {
                                    lane.to
                                } else {
                                    lane.gain + lane.step
                                };
                            }
                            al[k] += l[k] * lane.gain;
                            ar[k] += r[k] * lane.gain;
                        }
                    }
                }
                None => {
                    // not a return (yet): nothing is sent, the ramp still runs
                    let n = lane.left.min(Q as u32);
                    lane.left -= n;
                    lane.gain = if lane.left == 0 {
                        lane.to
                    } else {
                        lane.gain + lane.step * n as f32
                    };
                }
            }
            lane.settle();
        }
    }

    /// (target, current gain) of every lane in use (tests).
    #[cfg(test)]
    pub fn snapshot(&self) -> Vec<(usize, f32)> {
        self.lanes
            .iter()
            .filter(|l| l.target != NO_SEND)
            .map(|l| (l.target, l.gain))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn returns(n: usize) -> Vec<bool> {
        vec![true; n]
    }

    #[test]
    fn a_new_send_ramps_up_and_a_removed_one_ramps_out_then_frees_its_lane() {
        let mut s = SendLanes::new();
        s.apply(&SendSet::new(&[(1, 0.5)], false), 256);
        let mut acc = vec![[[0f32; Q]; 2]; 2];
        let ones = [1f32; Q];
        s.mix(&ones, &ones, &mut acc, &returns(2));
        // the first quantum climbs from 0 towards 0.5 without a jump
        assert!(acc[1][0][0] > 0.0 && acc[1][0][0] < 0.01);
        assert!((acc[1][0][Q - 1] - 0.25).abs() < 0.01);
        s.mix(&ones, &ones, &mut acc, &returns(2));
        assert_eq!(s.snapshot(), [(1, 0.5)]);
        s.apply(&SendSet::new(&[], false), 256);
        for _ in 0..2 {
            s.mix(&ones, &ones, &mut acc, &returns(2));
        }
        assert!(!s.active(), "ramped out and freed");
    }

    #[test]
    fn an_instant_set_jumps_and_a_target_that_is_no_return_gets_nothing() {
        let mut s = SendLanes::new();
        s.apply(&SendSet::new(&[(0, 0.25), (1, 1.0)], true), 256);
        let mut acc = vec![[[0f32; Q]; 2]; 2];
        let ones = [1f32; Q];
        s.mix(&ones, &ones, &mut acc, &[false, true]);
        assert_eq!(acc[0][0], [0.0; Q]);
        assert_eq!(acc[1][1], [1.0; Q]);
    }

    #[test]
    fn edits_faster_than_the_ramp_never_run_out_of_lanes() {
        let mut s = SendLanes::new();
        let set = |base: usize| {
            let v: Vec<(usize, f32)> = (0..MAX_SLOT_SENDS).map(|i| (base + i, 1.0)).collect();
            SendSet::new(&v, false)
        };
        s.apply(&set(0), 256);
        s.apply(&set(100), 256);
        s.apply(&set(200), 256);
        let t = s.snapshot();
        assert_eq!(t.len(), LANES);
        for i in 0..MAX_SLOT_SENDS {
            assert!(
                t.iter().any(|(x, _)| *x == 200 + i),
                "every new send has a lane"
            );
        }
    }
}
