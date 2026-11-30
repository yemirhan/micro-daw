//! Rendering: the block driver (`process`, offline renders) and the per-quantum mix (tracks
//! through their effect chains, gain and mute, delay compensation, meters, the clicks, the
//! master bus, the master limiter and the loudness meter).
//!
//! The slot mix runs in three passes. Pass 1 renders every slot's **dry** signal (retiring
//! instruments, the instrument, the monitored input; the record taps write the dry input) into
//! its row of `Core::dry`. Pass 2 runs every normal (non-return) slot's chain (inserts, strip),
//! output guard, gain / mute, delay compensation, its sends, its dry mute, the bus stage of the
//! compensation, the sum and the meter. Pass 3 does the same for every **return** slot
//! ([`super::Command::SetSlotReturn`]), whose input is the sum of the sends into it this quantum
//! (`Core::ret_in`, `core/sends.rs`). Each slot's own sequence of side effects is the one of the
//! single loop this replaced (garbage hand-offs, guards and record taps in pass 1, the rest in
//! pass 2, both in slot order), and with no sidechain, send or return anywhere the samples are
//! the same bit for bit. What the split buys: a strip whose compressor is keyed by another slot
//! (`fx/track.rs`) reads that slot's dry signal of this same quantum, and a return hears every
//! send of this same quantum, whichever slot index is lower (slots come from a free pool, so
//! their order is arbitrary): a send adds no delay.
//!
//! **Sends and delay compensation.** A send is tapped post-fader *after* the source's own
//! compensation delay (`Core::comp`, `core/pdc.rs`), where every normal slot is aligned to the
//! most latent normal slot (`M`): all sources reach a return in step with each other and with
//! their dry signals. A return's own latent plugins (`L`) would then put the wet signal `L`
//! behind the dry one, so the compensation has a second, **bus** stage (`Core::bus_comp`, the
//! same delay lines): every normal slot's output (after its sends) and the clicks are delayed by
//! `R` = the largest return latency, each return's output by `R − L`. Dry and wet then leave at
//! `M + R` together. Without a latent return `R` = 0 and the bus stage is the direct path; the
//! engine's capture shift is `M + R` (`engine/io.rs`). A slot that goes idle with a tail in its
//! delay line plays it out through both stages, but sends none of it.

use mdaw_dsp::buffer::AudioBuffer;

use super::api::{Garbage, Phase, SlotFx};
use super::ring::Producer;
use super::shared::Shared;
use super::{BlockClock, Core, FADE_QUANTA, Q, SILENT_PEAK};
use crate::plugin::PluginTransport;

/// What a take records while its slot has no input channel.
static SILENCE: [f32; Q] = [0.0; Q];

impl Core {
    /// [`Core::process`] for a device callback: also records the wall-clock anchor (this block's
    /// first frame is requested at `clock.instant` and heard `clock.output_latency` later) and
    /// publishes it with the clock snapshot (`Shared::snapshot`).
    ///
    /// The app's glue for `mdaw-audio-host` (whose render callback receives a `BlockTiming` per
    /// chunk; `tests/host_rates.rs` runs exactly this):
    /// `core.process_timed(l, r, BlockClock { instant: t.chunk_instant(), output_latency:
    /// t.output_latency })`. Offline renders use [`Core::process`] (no anchor).
    pub fn process_timed(&mut self, out_l: &mut [f32], out_r: &mut [f32], clock: BlockClock) {
        let n = out_l.len().min(out_r.len());
        // the latency budget uses the largest block seen: a smaller callback must not shrink it
        // (events mapped against it would then run late)
        self.max_block = self.max_block.max(n.min(u32::MAX as usize) as u32);
        self.anchor = Some((
            self.delivered,
            clock.instant,
            clock.output_latency,
            self.max_block,
        ));
        self.process(out_l, out_r);
        self.publish_state();
    }

    /// Fill `out_l` / `out_r` (any length; the shorter one wins). Renders whole quanta and
    /// carries the rest of the last one to the next call.
    pub fn process(&mut self, out_l: &mut [f32], out_r: &mut [f32]) {
        let n = out_l.len().min(out_r.len());
        let mut done = 0;
        while done < n {
            if self.carry == Q {
                self.render_quantum();
                self.carry = 0;
            }
            let take = (Q - self.carry).min(n - done);
            out_l[done..done + take].copy_from_slice(&self.q_l[self.carry..self.carry + take]);
            out_r[done..done + take].copy_from_slice(&self.q_r[self.carry..self.carry + take]);
            self.carry += take;
            done += take;
        }
        self.delivered += n as u64;
    }

    /// Render `seconds` of audio offline (export, tests) through the same code path.
    pub fn render_offline(&mut self, seconds: f64) -> AudioBuffer {
        let frames = (seconds * self.sr).round().max(0.0) as usize;
        let mut l = vec![0f32; frames];
        let mut r = vec![0f32; frames];
        self.process(&mut l, &mut r);
        AudioBuffer {
            sample_rate: self.sr as u32,
            channels: vec![l, r],
        }
    }

    // --- Rendering ------------------------------------------------------------------------

    pub(super) fn render(&mut self, q0: u64) {
        self.q_l = [0.0; Q];
        self.q_r = [0.0; Q];
        let q_end = (q0 + Q as u64) as f64 / self.sr;
        // The device input of this quantum (silence without a source).
        self.in_channels = match self.input.as_mut() {
            Some(src) => {
                src.read_quantum(&mut self.in_bufs);
                src.channels().min(self.in_bufs.len())
            }
            None => 0,
        };
        let transport = PluginTransport {
            bpm: self.tr.bpm,
            beat: self.tr.beat_at(q0 as f64 / self.sr),
            playing: self.tr.phase == Phase::Started,
        };
        // Pass 1: every slot's dry signal (see the module docs).
        for (i, slot) in self.tracks.iter_mut().enumerate() {
            if slot.idle() {
                self.dry_live[i] = false;
                continue;
            }
            self.s_l = [0.0; Q];
            self.s_r = [0.0; Q];
            let q_start = q0 as f64 / self.sr;
            for r in &mut slot.retiring {
                let Some(ret) = r.as_mut() else { continue };
                self.i_l = [0.0; Q];
                self.i_r = [0.0; Q];
                let inst = ret.inst.as_instrument();
                inst.process(q0, &mut self.i_l, &mut self.i_r);
                if guard(&mut self.i_l, &mut self.i_r) {
                    inst.clear_non_finite();
                    self.shared.count_non_finite();
                }
                let mut done = ret.until <= q_end;
                if let Some(k) = ret.fade.as_mut() {
                    // evicted: linear fade to 0 over FADE_QUANTA quanta, then out
                    let span = (FADE_QUANTA as usize * Q) as f32;
                    for i in 0..Q {
                        let g = 1.0 - ((*k as usize * Q + i + 1) as f32 / span);
                        self.i_l[i] *= g.max(0.0);
                        self.i_r[i] *= g.max(0.0);
                    }
                    *k += 1;
                    done |= *k >= FADE_QUANTA;
                }
                let peak = self
                    .i_l
                    .iter()
                    .chain(self.i_r.iter())
                    .fold(0f32, |m, x| m.max(x.abs()));
                if q_start >= ret.release_at && peak < SILENT_PEAK {
                    ret.quiet = ret.quiet.saturating_add(1);
                } else {
                    ret.quiet = 0;
                }
                for k in 0..Q {
                    self.s_l[k] += self.i_l[k];
                    self.s_r[k] += self.i_r[k];
                }
                if done && let Some(old) = r.take() {
                    trash_to(
                        &mut self.garbage,
                        &mut self.overflow,
                        &self.shared,
                        Garbage::Instrument(old.inst),
                    );
                }
            }
            if let Some(inst) = slot.instrument.as_mut() {
                let inst = inst.as_instrument();
                self.i_l = [0.0; Q];
                self.i_r = [0.0; Q];
                inst.set_transport(&transport);
                inst.process(q0, &mut self.i_l, &mut self.i_r);
                if guard(&mut self.i_l, &mut self.i_r) {
                    inst.clear_non_finite();
                    self.shared.count_non_finite();
                }
                for k in 0..Q {
                    self.s_l[k] += self.i_l[k];
                    self.s_r[k] += self.i_r[k];
                }
                inst.take_garbage(&mut |b| {
                    trash_to(
                        &mut self.garbage,
                        &mut self.overflow,
                        &self.shared,
                        Garbage::Buffer(b),
                    )
                });
                self.shared.count_leaks(inst.take_leaks());
            }
            // Live input: recorded dry, heard through the slot when monitored.
            if slot.input.is_some() || slot.record.is_some() {
                let channels = self.in_channels;
                let (left, right, monitor) = match slot.input {
                    Some(inp) if inp.left < channels => (
                        Some(&self.in_bufs[inp.left]),
                        inp.right
                            .filter(|r| *r < channels)
                            .map(|r| &self.in_bufs[r]),
                        inp.monitor,
                    ),
                    _ => (None, None, false),
                };
                if let Some(tap) = slot.record.as_mut() {
                    // A take stays on the clock: a missing input records silence.
                    tap.write(q0, left.unwrap_or(&SILENCE), right);
                }
                if let (Some(left), true) = (left, monitor) {
                    let right = right.unwrap_or(left);
                    for k in 0..Q {
                        self.s_l[k] += left[k];
                        self.s_r[k] += right[k];
                    }
                }
            }
            self.dry[i] = [self.s_l, self.s_r];
            self.dry_live[i] = true;
        }
        // Pass 2: every normal slot's chain, fader, mute, delay compensation, sends and meter,
        // in slot order (the module docs).
        for (i, acc) in self.ret_in.iter_mut().enumerate() {
            if self.returns[i] {
                *acc = [[0.0; Q]; 2];
            }
        }
        for (i, slot) in self.tracks.iter_mut().enumerate() {
            if slot.idle() || self.returns[i] {
                continue;
            }
            [self.s_l, self.s_r] = self.dry[i];
            let (dry, dry_live) = (&*self.dry, &*self.dry_live);
            run_chain(
                slot,
                q0,
                &transport,
                &mut self.s_l,
                &mut self.s_r,
                dry,
                dry_live,
                &self.shared,
            );
            // Backstop: an effect chain that produced non-finite samples never reaches the mix.
            if guard(&mut self.s_l, &mut self.s_r) {
                self.shared.count_non_finite();
            }
            let gain = if slot.muted { 0.0 } else { slot.gain };
            for k in 0..Q {
                self.s_l[k] *= gain;
                self.s_r[k] *= gain;
            }
            // Delay compensation (a no-op at delay 0: no latent plugin anywhere).
            self.comp.process(i, q0, &mut self.s_l, &mut self.s_r);
            // Post-fader sends, aligned with every other normal slot.
            if slot.sends.active() {
                slot.sends
                    .mix(&self.s_l, &self.s_r, &mut self.ret_in, &self.returns);
            }
            if slot.dry_muted {
                self.s_l = [0.0; Q];
                self.s_r = [0.0; Q];
            }
            // The bus stage (a no-op without a latent return).
            self.bus_comp.process(i, q0, &mut self.s_l, &mut self.s_r);
            for k in 0..Q {
                self.q_l[k] += self.s_l[k];
                self.q_r[k] += self.s_r[k];
            }
            slot.meter.push(&self.s_l, &self.s_r);
            self.shared.publish_level(i, slot.meter.mean_square());
        }
        // Pass 3: the return slots, each fed by the sends of this quantum.
        for (i, slot) in self.tracks.iter_mut().enumerate() {
            if slot.idle() || !self.returns[i] {
                continue;
            }
            [self.s_l, self.s_r] = self.ret_in[i];
            let (dry, dry_live) = (&*self.dry, &*self.dry_live);
            run_chain(
                slot,
                q0,
                &transport,
                &mut self.s_l,
                &mut self.s_r,
                dry,
                dry_live,
                &self.shared,
            );
            if guard(&mut self.s_l, &mut self.s_r) {
                self.shared.count_non_finite();
            }
            let gain = if slot.muted || slot.dry_muted {
                0.0
            } else {
                slot.gain
            };
            for k in 0..Q {
                self.s_l[k] *= gain;
                self.s_r[k] *= gain;
            }
            self.bus_comp.process(i, q0, &mut self.s_l, &mut self.s_r);
            for k in 0..Q {
                self.q_l[k] += self.s_l[k];
                self.q_r[k] += self.s_r[k];
            }
            slot.meter.push(&self.s_l, &self.s_r);
            self.shared.publish_level(i, slot.meter.mean_square());
        }
        if self.comp.engaged() || self.bus_comp.engaged() {
            // Slots that went idle while a delay line still holds audio play it out (through
            // the bus stage too; a tail is not sent).
            for (i, slot) in self.tracks.iter().enumerate() {
                if !slot.idle() {
                    continue;
                }
                let own = !self.returns[i] && self.comp.holds_tail(i, q0);
                let bus = self.bus_comp.holds_tail(i, q0);
                if !own && !bus {
                    continue;
                }
                if own {
                    self.comp.flush(i, q0, &mut self.s_l, &mut self.s_r);
                    self.bus_comp.process(i, q0, &mut self.s_l, &mut self.s_r);
                } else {
                    self.bus_comp.flush(i, q0, &mut self.s_l, &mut self.s_r);
                }
                for k in 0..Q {
                    self.q_l[k] += self.s_l[k];
                    self.q_r[k] += self.s_r[k];
                }
            }
        }
        // The clicks line up with the compensated tracks.
        let clicks = self.comp.click_lane();
        let bus_clicks = self.bus_comp.click_lane();
        if self.comp.delays(clicks) || self.bus_comp.delays(bus_clicks) {
            self.i_l = [0.0; Q];
            self.i_r = [0.0; Q];
            self.metro.render(q0, &mut self.i_l, &mut self.i_r);
            self.count_in.render(q0, &mut self.i_l, &mut self.i_r);
            self.comp.process(clicks, q0, &mut self.i_l, &mut self.i_r);
            self.bus_comp
                .process(bus_clicks, q0, &mut self.i_l, &mut self.i_r);
            for k in 0..Q {
                self.q_l[k] += self.i_l[k];
                self.q_r[k] += self.i_r[k];
            }
        } else {
            self.comp.process(clicks, q0, &mut self.i_l, &mut self.i_r);
            self.bus_comp
                .process(bus_clicks, q0, &mut self.i_l, &mut self.i_r);
            self.metro.render(q0, &mut self.q_l, &mut self.q_r);
            self.count_in.render(q0, &mut self.q_l, &mut self.q_r);
        }
        self.comp.end_quantum();
        self.bus_comp.end_quantum();
        if let Some(m) = self.master.as_mut() {
            m.render(q0, self.sr, &mut self.master_gain);
            let curve = self.clip_curve;
            for k in 0..Q {
                let g = self.master_gain[k];
                self.q_l[k] = mdaw_dsp::shaping::master_bus_sample(curve, self.q_l[k] * g);
                self.q_r[k] = mdaw_dsp::shaping::master_bus_sample(curve, self.q_r[k] * g);
            }
        }
        // The master limiter (the direct path while off, `fx/limiter.rs`).
        let gain = self.limiter.process(&mut self.q_l, &mut self.q_r);
        self.shared.publish_limiter_gain(gain);
        self.master_meter.push(&self.q_l, &self.q_r);
        self.shared
            .publish_master_level(self.master_meter.mean_square());
        // Loudness of what leaves the master.
        self.loudness.process(&self.q_l, &self.q_r);
        self.publish_loudness();
    }
}

/// One slot's effect chain in place on `l` / `r`: a track strip runs its plugins and built-in
/// effects in the order it holds, then pan and volume (a plugin's non-finite output is silenced
/// before it reaches the next stage: a filter would hold it for good); a slot without a track
/// strip runs its inserts, then the live synth bus if it has one. A sidechain reads its source
/// slot's dry signal of this quantum (silence when that slot rendered nothing).
#[allow(clippy::too_many_arguments)]
fn run_chain(
    slot: &mut super::Slot,
    q0: u64,
    transport: &PluginTransport,
    l: &mut [f32; Q],
    r: &mut [f32; Q],
    dry: &[[[f32; Q]; 2]],
    dry_live: &[bool],
    shared: &Shared,
) {
    // The effect chain keeps running without an instrument (tails, automation).
    match slot.strip.as_mut() {
        Some(SlotFx::Track(s)) => {
            let order = s.order();
            let mut done = 0u64;
            let mut bad = false;
            for stage in order.stages() {
                match stage {
                    crate::fx::track::Stage::Effect(e) => {
                        let key = s.key_slot().map(|k| match dry.get(k) {
                            Some([kl, kr]) if dry_live[k] => (kl, kr),
                            _ => (&SILENCE, &SILENCE),
                        });
                        s.process_effect_keyed(e, q0, l, r, key)
                    }
                    crate::fx::track::Stage::Plugin(tag) => {
                        done |= 1 << tag;
                        if let Some(chain) = slot.inserts.as_mut()
                            && chain.process_tag(tag, transport, l, r)
                        {
                            bad |= guard(l, r);
                        }
                    }
                }
            }
            if let Some(chain) = slot.inserts.as_mut() {
                if chain.process_rest(done, transport, l, r) {
                    bad |= guard(l, r);
                }
                if bad {
                    chain.reset();
                    shared.count_non_finite();
                }
            }
            s.finish(q0, l, r);
        }
        other => {
            if let Some(chain) = slot.inserts.as_mut() {
                chain.process(transport, l, r);
                if guard(l, r) {
                    chain.reset();
                    shared.count_non_finite();
                }
            }
            if let Some(SlotFx::Live(lf)) = other {
                lf.process(q0, l, r);
            }
        }
    }
}

/// The output guard: replace a quantum holding a non-finite sample with silence. True when it
/// did.
fn guard(l: &mut [f32; Q], r: &mut [f32; Q]) -> bool {
    if l.iter().chain(r.iter()).all(|x| x.is_finite()) {
        return false;
    }
    l.fill(0.0);
    r.fill(0.0);
    true
}

/// JS `Math.round` (half up).
pub(crate) fn js_round(x: f64) -> f64 {
    (x + 0.5).floor()
}

/// Send `g` to the control side (overflow list when the ring is full; leak when both are).
pub(super) fn trash_to(
    garbage: &mut Producer<Garbage>,
    overflow: &mut Vec<Garbage>,
    shared: &Shared,
    g: Garbage,
) {
    if let Err(g) = garbage.push(g) {
        if overflow.len() < overflow.capacity() {
            overflow.push(g);
        } else {
            // Never free on the audio thread: leak (counted) rather than drop.
            std::mem::forget(g);
            shared.count_leaks(1);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU32, Ordering};

    use crate::contract::Instrument;
    use crate::core::{Core, CoreConfig, SynthInstrument, TrackInstrument};

    /// Emits NaN until its state is cleared.
    struct Unstable(Arc<AtomicU32>, bool);

    impl Instrument for Unstable {
        fn process(&mut self, _: u64, l: &mut [f32], r: &mut [f32]) {
            let v = if self.1 { f32::NAN } else { 0.25 };
            l.iter_mut().chain(r.iter_mut()).for_each(|x| *x += v);
        }
        fn clear_non_finite(&mut self) {
            self.0.fetch_add(1, Ordering::Relaxed);
            self.1 = false;
        }
    }

    impl SynthInstrument for Unstable {
        fn note_on(&mut self, _: f64, _: f64, _: f64) {}
        fn note_off(&mut self, _: f64, _: f64) {}
        fn release_all(&mut self, _: f64) {}
    }

    #[test]
    fn a_non_finite_instrument_output_is_silenced_and_its_state_cleared() {
        let (mut core, mut h, _) = Core::new(CoreConfig::new(48000));
        let cleared = Arc::new(AtomicU32::new(0));
        h.set_instrument(
            0,
            Some(TrackInstrument::Synth(Box::new(Unstable(
                cleared.clone(),
                true,
            )))),
        );
        h.set_instrument(
            1,
            Some(TrackInstrument::Synth(Box::new(Unstable(
                Arc::default(),
                false,
            )))),
        );
        h.set_master_bus(Some(0.0));
        let out = core.render_offline(0.1);
        assert!(out.channels.iter().flatten().all(|x| x.is_finite()));
        assert_eq!(
            cleared.load(Ordering::Relaxed),
            1,
            "cleared once, then finite"
        );
        assert_eq!(h.shared().non_finite_outputs(), 1);
        // the healthy track and, after the clear, the unstable one are heard
        assert!(out.channels[0][4000] > 0.1);
    }

    fn dc() -> Option<TrackInstrument> {
        Some(TrackInstrument::Synth(Box::new(Unstable(
            Arc::default(),
            false,
        ))))
    }

    /// Slot 0 (DC 0.25 through a compressor keyed by `key`), slot 1 (DC 0.25 at gain 0, the
    /// key of the ducking case): slot 0's steady level at 0.75 s.
    fn keyed_level(key: Option<usize>) -> f32 {
        use crate::fx::state::FxState;
        use crate::fx::track::{SidechainKey, StripOp};
        let (mut core, mut h, _) = Core::new(CoreConfig::new(48000));
        let fx = FxState {
            comp_on: true,
            comp_threshold: -40.0,
            ..FxState::default()
        };
        h.set_instrument(0, dc());
        h.set_track_strip(0, Some(h.new_track_strip(&fx, 0.0, 0.0)));
        h.set_instrument(1, dc());
        h.set_track_gain(1, 0.0);
        if let Some(slot) = key {
            h.strip_op(
                0,
                StripOp::Sidechain(Some(SidechainKey {
                    slot,
                    low_pass: true,
                })),
            );
        }
        let out = core.render_offline(0.8);
        out.channels[0][36000]
    }

    /// The master limiter off (never switched, or switched on and off again) leaves the master
    /// bus output as it was, bit for bit: the summed DC through `master_bus_sample` alone. On,
    /// it holds the ceiling.
    #[test]
    fn the_master_limiter_is_out_of_the_path_while_off() {
        let render = |toggle: bool| {
            let (mut core, mut h, _) = Core::new(CoreConfig::new(48000));
            h.set_instrument(0, dc());
            h.set_instrument(1, dc());
            h.set_master_bus(Some(0.0));
            if toggle {
                h.set_limiter(true, -6.0, false);
                core.render_offline(0.05);
                h.set_limiter(false, -6.0, false);
                core.render_offline(0.05);
            }
            core.render_offline(0.1)
        };
        let curve = mdaw_dsp::shaping::master_clip_curve_shared();
        let want = mdaw_dsp::shaping::master_bus_sample(curve, 0.25 + 0.25).to_bits();
        for toggle in [false, true] {
            let out = render(toggle);
            assert!(
                out.channels.iter().flatten().all(|x| x.to_bits() == want),
                "toggled: {toggle}"
            );
        }
        let (mut core, mut h, _) = Core::new(CoreConfig::new(48000));
        h.set_instrument(0, dc());
        h.set_master_bus(Some(0.0));
        h.set_limiter(true, -12.0, true);
        let out = core.render_offline(0.2);
        let c = 10f32.powf(-12.0 / 20.0);
        assert!(out.channels.iter().flatten().all(|x| x.abs() <= c));
        assert!(h.shared().limiter_reduction_db() > 1.0);
    }

    /// A key whose slot renders nothing (idle, or no slot at all) is silence: the signal passes
    /// at unity (a keyed compressor has no makeup) and nothing breaks; a sounding key ducks.
    #[test]
    fn a_key_on_an_idle_or_missing_slot_is_silence() {
        let unity = 0.25 * std::f32::consts::FRAC_1_SQRT_2;
        for slot in [7, usize::MAX] {
            let v = keyed_level(Some(slot));
            assert!((v - unity).abs() < 1e-3, "slot {slot}: {v} vs {unity}");
        }
        let ducked = keyed_level(Some(1));
        assert!(ducked < 0.5 * unity, "{ducked}");
        let own = keyed_level(None);
        assert!(own > unity, "unkeyed: its own signal, with makeup ({own})");
    }
}
