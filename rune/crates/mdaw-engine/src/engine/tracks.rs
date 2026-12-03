//! Per-track audio (≙ `createTrackAudio` / `disposeTrackAudio` / `scheduleAllTracks` /
//! `refreshPlaybackSchedule` / `updateSoloState` / `syncDrumSink` / `applyKit` and drumEngine's
//! fallback kit).
//!
//! - Every track owns a core slot. Drum tracks play a [`SamplerKit`] built from their kit through
//!   a [`KitController`] (loads on worker threads; `setKit` diffs applied in place). Synth tracks
//!   play a [`SynthPlayer`] (`createSynthFromPreset(resolvePreset(presetIndex, synthOverrides))`:
//!   voices → CharacterChain, or the sampled piano on the engine's shared [`PianoSlot`], which
//!   starts decoding the first time a sampler preset is built); `setTrackInstrument` /
//!   `setTrackSynthOverrides` rebuild it (`TrackAudioRebuilt`, with `withPlaybackRestart`).
//!   Pattern notes play with `triggerAttackRelease`, the length at the tempo at event time.
//!   Audio tracks get an [`AudioRegions`] instrument when playback schedules them (players exist
//!   only while playing, as in the TS).
//! - Each slot runs the track strip (`fx/track.rs`: the track's effects, panner and volume, built
//!   like `createTrackAudioNodes`), then its mute (`track.muted` at build, solo logic on solo
//!   changes). Effect edits apply `applyTrackEffect`; every play start resets the strip
//!   (`resetTrackEffects`) and schedules the track's automation (`scheduleAutomation`) with its
//!   notes.
//! - drumEngine's fallback kit (factory kit at −6 dB, straight to the master) lives in its own
//!   slot after the [`MAX_TRACKS`] track slots, marked live-only (transport Stop does not touch
//!   it); the live synth (`AudioEngine`'s bus, `fx/live.rs`) in the next one.
//! - **Sidechain.** A track whose compressor names another track as its key
//!   (`CompressorFx::sidechain`) gets [`StripOp::Sidechain`] with that track's slot
//!   ([`ArrangementEngine::sync_sidechains`], after every doc change and every rebuild; only
//!   changes are sent). A source with no slot yet keys with silence (`NO_KEY_SLOT`, no ducking);
//!   disposing a track first takes its slot away from every strip keyed by it, so a reused slot
//!   never keys a stranger. A source track is scheduled even while muted or not soloed (its
//!   slot stays muted): a muted "ghost" kick still ducks the bass.
//! - **Returns and sends** (`mdaw-model/src/doc/sends.rs`). A return track's slot is marked a
//!   return slot (`Command::SetSlotReturn`): no instrument, no schedule, its input is the sum
//!   of the sends into it (`core/render.rs`, pass 3). Every track's sends go to its slot as
//!   (return slot, linear gain) pairs ([`ArrangementEngine::sync_sends`], after every doc change
//!   and rebuild; only changes are sent, and a change ramps in the core, `core/sends.rs`). A
//!   send whose return has no slot is left out; disposing a return first takes its slot out of
//!   every source's sends. Mute and solo follow `mix_gate`: a slot is muted when its output is
//!   off (its sends too), dry-muted (`Command::SetSlotDryMute`) when it only feeds a soloed
//!   return. Returns take track slots and count towards [`MAX_TRACKS`].
//! - **Track limit.** The core preallocates [`MAX_TRACKS`] track slots (documented limit; the
//!   Electron app has none, but 256 tracks is far beyond what it can play either). A document
//!   with more tracks makes playback, recording and export refuse with an explicit error
//!   (`check_track_limit`, `EngineEvent::TrackLimitExceeded`) instead of silently dropping
//!   tracks.

use std::sync::Arc;

use mdaw_model::doc::mix_gate;
use mdaw_model::kit::create_factory_kit;
use mdaw_model::{InstrumentType, Track};

use super::ArrangementEngine;
use super::audio_regions::{AudioPlan, AudioRegions, db_gain, plan_audio_track};
use crate::buffers::PadBufferCache;

use crate::core::{CoreHandle, TrackInstrument, TrackSchedule};
use crate::fx::automation::{self, AutoEvent};
use crate::fx::state::FxState;
use crate::fx::track::{SidechainKey, StripOp};
use crate::piano::PianoSlot;
use crate::player::SynthPlayer;
use crate::sampler::SamplerKit;
use crate::sampler::control::KitController;
use crate::synth::DEFAULT_NOISE_SEED;
use crate::synth::presets::{SynthPreset, resolve_preset};

/// drumEngine's `Volume(-6)` on the fallback kit.
pub const FALLBACK_GAIN_DB: f64 = -6.0;

/// The key slot of a source that has no slot (a silent key; the core reads no slot there).
const NO_KEY_SLOT: usize = usize::MAX;

/// Most document tracks the engine plays (live and export); see the module docs.
pub const MAX_TRACKS: usize = crate::core::MAX_SLOTS - 4;

pub(super) struct TrackAudio {
    pub slot: usize,
    pub kind: InstrumentType,
    pub kit: Option<KitController>,
    /// Audio tracks while scheduled: (region id, sample id) per region index of the instrument.
    pub regions: Vec<(String, String)>,
    /// The automation scheduled at the last play start (a running schedule rebuilt by
    /// `refreshPlaybackSchedule` keeps it: the TS only touches the Part).
    pub automation: Vec<AutoEvent>,
    /// The doc's [`regions_revision`](mdaw_model::doc::ArrangementDoc::regions_revision) of
    /// the track when the running schedule (or the audio players) was built; None while nothing
    /// is scheduled. An edit during playback that changes it reschedules the track
    /// ([`ArrangementEngine::resync_playing_schedules`]).
    pub scheduled_rev: Option<u64>,
    /// Whether the running schedule was built with the track playing (solo / mute / Beat
    /// isolation at that time); None when nothing is scheduled.
    pub scheduled_playing: Option<bool>,
    /// The live input last sent to the slot (an armed audio track's; `engine/io.rs`).
    pub input: Option<crate::core::SlotInput>,
    /// The plugin instrument running in the slot and its latency (frames): (plugin slot id,
    /// frames). See `engine/io.rs`.
    pub instrument_latency: Option<(String, u32)>,
    /// The same for every active (not bypassed) insert in the slot's chain.
    pub insert_latency: Vec<(String, u32)>,
    /// The slot latency last sent to the core.
    pub latency: u32,
    /// The compressor key last sent to the slot's strip (None: its own signal).
    pub key: Option<SidechainKey>,
    /// The sends last sent to the core: (return slot, linear gain) each.
    pub sends: Vec<(usize, f32)>,
    /// Built in the doc flush now running: its first sends apply at once (the slot has not
    /// sounded yet), later ones ramp.
    pub fresh: bool,
    /// The dry mute last sent (a source of a soloed return).
    pub dry_muted: bool,
    /// Debug builds: the regions themselves, to assert that the revision never misses a change.
    #[cfg(debug_assertions)]
    pub scheduled_regions: Option<Vec<mdaw_model::Region>>,
}

/// A track's strip settings.
pub(super) fn fx_of(track: &Track) -> FxState {
    FxState::from(&automation::track_effects(track))
}

/// The track whose signal keys `track`'s compressor (its `sidechain`).
pub(super) fn keyed_by(track: &Track) -> Option<&str> {
    track
        .effects
        .as_ref()
        .and_then(|e| e.compressor.sidechain.as_deref())
}

/// drumEngine's fallback `SamplerKit(createFactoryKit())`.
pub(super) struct Fallback {
    pub slot: usize,
    pub kit: KitController,
}

/// A SamplerKit for `kit`, with the buffers already cached handed over (`new SamplerKit(kit)`).
fn build_kit(
    h: &CoreHandle,
    kit: &mdaw_model::KitState,
    sr: u32,
    cache: &PadBufferCache,
) -> (KitController, SamplerKit) {
    let (ctrl, cmds) = KitController::new(kit, cache.clone(), None);
    let mut sk = SamplerKit::new(sr, ctrl.pad_params(), h.shared().frames());
    for c in cmds {
        sk.apply(c);
    }
    (ctrl, sk)
}

impl Fallback {
    pub fn new(h: &mut CoreHandle, slot: usize, sr: u32, cache: &PadBufferCache) -> Self {
        let (kit, sk) = build_kit(h, &create_factory_kit(), sr, cache);
        h.set_instrument(slot, Some(TrackInstrument::Drum(Box::new(sk))));
        h.set_track_gain(slot, db_gain(FALLBACK_GAIN_DB));
        h.set_live_only(slot, true);
        Self { slot, kit }
    }
}

impl ArrangementEngine {
    /// `createTrackAudio(track)`.
    pub(super) fn create_track_audio(&mut self, track: &Track) {
        if self.tracks.contains_key(&track.id) {
            self.dispose_track_audio(&track.id);
        }
        let Some(slot) = self.free_slots.pop() else {
            return;
        };
        let mut instrument_latency = None;
        let kit = if track.instrument.kind == InstrumentType::Drums {
            let kit = track
                .instrument
                .kit
                .clone()
                .unwrap_or_else(create_factory_kit);
            let (ctrl, sk) = build_kit(&self.h, &kit, self.sr, &self.cache);
            self.h
                .set_instrument(slot, Some(TrackInstrument::Drum(Box::new(sk))));
            Some(ctrl)
        } else if track.instrument.kind == InstrumentType::Synth {
            // A hosted plugin instrument, else (none, or not installed) the built-in preset.
            let sr = self.sr;
            let plugin = track
                .instrument
                .plugin
                .as_ref()
                .and_then(|p| Some((p.id.clone(), self.plugins.processor(p, sr)?)));
            let synth: Box<dyn crate::core::SynthInstrument> = match plugin {
                Some((id, p)) => {
                    instrument_latency = Some((id, p.latency()));
                    Box::new(crate::plugin::PluginSynth::new(p, sr))
                }
                None => Box::new(self.build_track_synth(track)),
            };
            self.h
                .set_instrument(slot, Some(TrackInstrument::Synth(synth)));
            None
        } else {
            // Audio players: built when scheduled.
            self.h.set_instrument(slot, None);
            None
        };
        self.h.set_schedule(slot, None);
        let strip = self
            .h
            .new_track_strip(&fx_of(track), track.pan, track.volume);
        self.h.set_track_strip(slot, Some(strip));
        self.h.set_track_gain(slot, 1.0);
        if track.is_return() {
            self.h.set_slot_return(slot, true);
        }
        // The solo rule from the start: a track added or rebuilt while another is soloed is
        // silent (a track not in the doc, the fallback kit's, keeps its own mute); a source of
        // a soloed return only feeds it.
        let gate = mix_gate(self.doc.get_tracks(), track);
        self.h.set_track_mute(slot, !gate.output);
        let dry_muted = gate.output && !gate.dry;
        if dry_muted {
            self.h.set_slot_dry_mute(slot, true);
        }
        self.h.set_live_only(slot, false);
        self.tracks.insert(
            track.id.clone(),
            TrackAudio {
                slot,
                kind: track.instrument.kind,
                kit,
                regions: Vec::new(),
                automation: Vec::new(),
                scheduled_rev: None,
                scheduled_playing: None,
                input: None,
                instrument_latency,
                insert_latency: Vec::new(),
                latency: 0,
                key: None,
                sends: Vec::new(),
                fresh: true,
                dry_muted,
                #[cfg(debug_assertions)]
                scheduled_regions: None,
            },
        );
        self.sync_inserts(track);
    }

    /// The engine's shared piano samples (`loadPianoSamples()`: decoding starts on a worker
    /// thread the first time they are asked for).
    pub(super) fn piano_slot(&mut self) -> PianoSlot {
        let sr = self.sr;
        self.piano
            .get_or_insert_with(|| PianoSlot::load(sr))
            .clone()
    }

    /// A synth track's instrument at the core's current time.
    fn build_track_synth(&mut self, track: &Track) -> SynthPlayer {
        let overrides = track
            .instrument
            .synth_overrides
            .clone()
            .map(serde_json::Value::Object);
        let preset = resolve_preset(track.instrument.preset_index as f64, overrides.as_ref());
        let piano = if matches!(preset, SynthPreset::Sampler(_)) {
            self.piano_slot()
        } else {
            PianoSlot::empty()
        };
        SynthPlayer::new(&preset, self.sr, self.h.now(), &piano, DEFAULT_NOISE_SEED)
    }

    /// `disposeTrackAudio(id)`.
    pub(super) fn dispose_track_audio(&mut self, track_id: &str) {
        let Some(t) = self.tracks.remove(track_id) else {
            return;
        };
        // Strips keyed by this slot go silent before the slot can be reused.
        let keyed: Vec<(usize, SidechainKey)> = self
            .tracks
            .values_mut()
            .filter_map(|ta| {
                let k = ta.key.filter(|k| k.slot == t.slot)?;
                let silent = SidechainKey {
                    slot: NO_KEY_SLOT,
                    ..k
                };
                ta.key = Some(silent);
                Some((ta.slot, silent))
            })
            .collect();
        for (slot, k) in keyed {
            self.h.strip_op(slot, StripOp::Sidechain(Some(k)));
        }
        // Sends into this slot go (ramping out) before the slot can be reused.
        if t.kind == InstrumentType::Return {
            let feeding: Vec<(usize, Vec<(usize, f32)>)> = self
                .tracks
                .values_mut()
                .filter(|ta| ta.sends.iter().any(|(s, _)| *s == t.slot))
                .map(|ta| {
                    ta.sends.retain(|(s, _)| *s != t.slot);
                    (ta.slot, ta.sends.clone())
                })
                .collect();
            for (slot, sends) in feeding {
                self.h.set_sends(slot, &sends, false);
            }
            self.h.set_slot_return(t.slot, false);
        }
        if !t.sends.is_empty() {
            self.h.set_sends(t.slot, &[], false);
        }
        if t.dry_muted {
            self.h.set_slot_dry_mute(t.slot, false);
        }
        self.h.set_instrument(t.slot, None);
        self.h.set_schedule(t.slot, None);
        self.h.set_inserts(t.slot, None);
        if t.latency != 0 {
            self.h.set_slot_latency(t.slot, 0);
        }
        self.h.set_slot_input(t.slot, None);
        self.h.set_slot_record(t.slot, None);
        self.h.set_track_strip(t.slot, None);
        self.h.set_track_gain(t.slot, 1.0);
        self.h.set_track_mute(t.slot, false);
        self.free_slots.push(t.slot);
    }

    /// Dispose every track's audio and build it again from the arrangement.
    pub(super) fn rebuild_all_audio(&mut self) {
        let ids: Vec<String> = self.tracks.keys().cloned().collect();
        for id in ids {
            self.dispose_track_audio(&id);
        }
        self.plugins.begin_session(self.doc.get_session_id());
        let tracks = self.doc.get_tracks().to_vec();
        for t in &tracks {
            self.create_track_audio(t);
        }
        self.sync_arm();
        self.sync_sidechains();
        self.sync_sends();
    }

    /// Send every track's sends (module docs) when they differ from the last ones sent: the
    /// return's slot and the level as a linear gain, per send whose return has a slot. A track
    /// built in this flush gets its first sends at once, every later change ramps
    /// (`core/sends.rs`).
    pub(super) fn sync_sends(&mut self) {
        let mut out = Vec::new();
        for t in self.doc.get_tracks() {
            let Some(ta) = self.tracks.get(&t.id) else {
                continue;
            };
            let want: Vec<(usize, f32)> = if t.is_return() {
                Vec::new()
            } else {
                t.sends
                    .iter()
                    .filter_map(|s| {
                        let r = self.tracks.get(&s.target)?;
                        (r.kind == InstrumentType::Return).then(|| (r.slot, db_gain(s.level)))
                    })
                    .take(crate::core::MAX_SLOT_SENDS)
                    .collect()
            };
            if want != ta.sends {
                out.push((t.id.clone(), ta.slot, want, ta.fresh));
            }
        }
        for (id, slot, sends, instant) in out {
            self.h.set_sends(slot, &sends, instant);
            if let Some(ta) = self.tracks.get_mut(&id) {
                ta.sends = sends;
            }
        }
        for ta in self.tracks.values_mut() {
            ta.fresh = false;
        }
    }

    /// Send every track strip the compressor key its track names (module docs): the source
    /// track's slot, a silent key while the source has none, None without a source. Only keys
    /// that differ from the last one sent go out.
    pub(super) fn sync_sidechains(&mut self) {
        let mut out = Vec::new();
        for t in self.doc.get_tracks() {
            let Some(ta) = self.tracks.get(&t.id) else {
                continue;
            };
            let low_pass = t
                .effects
                .as_ref()
                .is_some_and(|e| e.compressor.sidechain_low_pass);
            let want = keyed_by(t)
                .filter(|src| *src != t.id)
                .map(|src| SidechainKey {
                    slot: self.tracks.get(src).map_or(NO_KEY_SLOT, |s| s.slot),
                    low_pass,
                });
            if want != ta.key {
                out.push((t.id.clone(), ta.slot, want));
            }
        }
        let changed = !out.is_empty();
        for (id, slot, key) in out {
            self.h.strip_op(slot, StripOp::Sidechain(key));
            if let Some(ta) = self.tracks.get_mut(&id) {
                ta.key = key;
            }
        }
        if changed {
            // a source that just started (or stopped) keying plays (or not) from now on
            self.reschedule_changed();
        }
    }

    /// `applyKit` → `sampler.setKit(kit)`.
    pub(super) fn apply_kit(&mut self, track_id: &str) {
        let Some(kit) = self.doc.kit(track_id).cloned() else {
            return;
        };
        let Some(slot) = self.slot_of(track_id) else {
            return;
        };
        if let Some(ctrl) = self.kit_controller(track_id) {
            let cmd = ctrl.set_kit(&kit);
            self.h.kit_command(slot, cmd);
        }
    }

    /// Hand finished pad loads (and pack reloads) to the kits.
    pub(super) fn poll_kits(&mut self) {
        let mut out = Vec::new();
        for t in self.tracks.values_mut() {
            if let Some(k) = t.kit.as_mut() {
                for c in k.poll() {
                    out.push((t.slot, c));
                }
            }
        }
        for c in self.fallback.kit.poll() {
            out.push((self.fallback.slot, c));
        }
        for (slot, c) in out {
            self.h.kit_command(slot, c);
        }
    }

    /// `await kit.ready` for every kit: blocks until the loads in flight settled.
    pub fn wait_kits_ready(&mut self) {
        let mut out = Vec::new();
        for t in self.tracks.values_mut() {
            if let Some(k) = t.kit.as_mut() {
                for c in k.wait_ready() {
                    out.push((t.slot, c));
                }
            }
        }
        for c in self.fallback.kit.wait_ready() {
            out.push((self.fallback.slot, c));
        }
        for (slot, c) in out {
            self.h.kit_command(slot, c);
        }
    }

    /// `syncDrumSink()`: live pads play the active drum track's kit, else the fallback kit.
    /// A change stops the fallback kit's voices (`drumEngine.setSink` → `kit.stopAll()`); the
    /// core releases the pads still held on the old sink (R2-3).
    pub(super) fn sync_drum_sink(&mut self) {
        let target = self
            .doc
            .get_active_drum_track_id()
            .and_then(|id| self.tracks.get(&id))
            .filter(|t| t.kit.is_some())
            .map_or(self.fallback.slot, |t| t.slot);
        if self.sink_slot == Some(target) {
            return;
        }
        if self.sink_slot.is_some() {
            self.h.stop_voices(self.fallback.slot);
        }
        self.sink_slot = Some(target);
        self.h.set_live_sink(Some(target));
    }

    /// The live sink's slot (the active drum track's, or the fallback kit's).
    pub fn live_sink_slot(&self) -> Option<usize> {
        self.sink_slot
    }

    /// The fallback kit's slot.
    pub fn fallback_slot(&self) -> usize {
        self.fallback.slot
    }

    /// `updateSoloState()`: with any solo, every non-solo track is muted; else each track's own
    /// mute applies. Return tracks are solo-safe, and a source of a soloed return keeps feeding
    /// it with its own output out of the mix (`mix_gate`, `doc/sends.rs`).
    pub(super) fn update_solo_state(&mut self) {
        let tracks = self.doc.get_tracks();
        let mutes: Vec<(String, usize, bool, bool)> = tracks
            .iter()
            .filter_map(|t| {
                let slot = self.tracks.get(&t.id)?.slot;
                let gate = mix_gate(tracks, t);
                Some((t.id.clone(), slot, !gate.output, gate.output && !gate.dry))
            })
            .collect();
        for (id, slot, muted, dry_muted) in mutes {
            self.h.set_track_mute(slot, muted);
            if let Some(ta) = self.tracks.get_mut(&id)
                && ta.dry_muted != dry_muted
            {
                ta.dry_muted = dry_muted;
                self.h.set_slot_dry_mute(slot, dry_muted);
            }
        }
    }

    /// Beat Play and loop recording play the beat alone: only the active drum track is
    /// scheduled (user decision 2026-11-26; the Song's other tracks stay silent, live input and
    /// the pads still sound). Otherwise the solo rule: any solo → the soloed tracks, else the
    /// unmuted ones.
    fn should_play(&self, track: &Track) -> bool {
        if self.pattern_playback || self.doc.is_loop_recording() {
            return self.doc.get_active_drum_track_id().as_deref() == Some(track.id.as_str());
        }
        // (a track feeding a soloed return plays too: it is heard through the return)
        let audible = mix_gate(self.doc.get_tracks(), track).output;
        // A sidechain source plays even when muted or not soloed: its slot's mute keeps it
        // silent, its dry signal still keys (the "ghost kick").
        audible || self.keys_a_compressor(&track.id)
    }

    /// Whether another track's compressor is keyed by `track_id`.
    fn keys_a_compressor(&self, track_id: &str) -> bool {
        self.doc
            .get_tracks()
            .iter()
            .any(|t| t.id != track_id && keyed_by(t) == Some(track_id))
    }

    /// `scheduleAllTracks()`: every track's strip is reset to its settings
    /// (`resetTrackEffects`); then a schedule per playing MIDI / drum track, region players per
    /// playing audio track, each with the track's automation (`scheduleAutomation`); tracks that
    /// should not play (solo / mute) get nothing.
    pub(super) fn schedule_all_tracks(&mut self) {
        let tracks = self.doc.get_tracks().to_vec();
        for t in &tracks {
            if self.slot_of(&t.id).is_none() {
                continue;
            }
            self.reset_track_effects(t);
            self.schedule_track_with_automation(t);
        }
    }

    /// One track's automation (when it plays) and its schedule.
    fn schedule_track_with_automation(&mut self, t: &Track) {
        let Some(slot) = self.slot_of(&t.id) else {
            return;
        };
        let auto = if self.should_play(t) {
            for op in automation::pre_ops(t) {
                self.h.strip_op(slot, op);
            }
            automation::events(t, self.doc.get_bpm())
        } else {
            Vec::new()
        };
        if let Some(ta) = self.tracks.get_mut(&t.id) {
            ta.automation = auto;
        }
        self.schedule_track(t);
    }

    /// A mute or solo change: the strips' gates follow the solo rule, and while the transport
    /// rolls every track whose "plays" changed gets its schedule now (before: a track unmuted or
    /// soloed during playback stayed silent until the next Play, and a plain mute change ignored
    /// a solo elsewhere).
    pub(super) fn mix_changed(&mut self) {
        self.update_solo_state();
        self.reschedule_changed();
    }

    /// While the transport rolls: every track whose "plays" differs from the one its schedule
    /// was built with is scheduled again (mute / solo, or the active drum track under Beat Play).
    pub(super) fn reschedule_changed(&mut self) {
        if self.state == super::TransportState::Stopped {
            return;
        }
        let stale: Vec<Track> = self
            .doc
            .get_tracks()
            .iter()
            .filter(|t| {
                self.tracks
                    .get(&t.id)
                    .and_then(|ta| ta.scheduled_playing)
                    .is_some_and(|was| was != self.should_play(t))
            })
            .cloned()
            .collect();
        for t in &stale {
            self.schedule_track_with_automation(t);
        }
    }

    /// `resetTrackEffects(track, audio)`.
    pub(super) fn reset_track_effects(&mut self, track: &Track) {
        if let Some(slot) = self.slot_of(&track.id) {
            let op = StripOp::Reset {
                fx: fx_of(track),
                pan: track.pan,
                volume_db: track.volume,
            };
            self.h.strip_op(slot, op);
        }
    }

    fn schedule_track(&mut self, track: &Track) {
        let Some(slot) = self.slot_of(&track.id) else {
            return;
        };
        let playing = self.should_play(track);
        if let Some(ta) = self.tracks.get_mut(&track.id) {
            ta.scheduled_rev = Some(self.doc.regions_revision(&track.id));
            ta.scheduled_playing = Some(playing);
            #[cfg(debug_assertions)]
            {
                ta.scheduled_regions = Some(track.regions.clone());
            }
        }
        let auto = self
            .tracks
            .get(&track.id)
            .map(|t| t.automation.clone())
            .unwrap_or_default();
        if track.instrument.kind == InstrumentType::Audio {
            self.schedule_audio_track(slot, track, playing, auto);
            return;
        }
        let schedule = playing
            .then(|| TrackSchedule::from_track(track, &self.doc.get_loop_settings()))
            .flatten()
            .map(|s| Arc::new(s.with_automation(auto)));
        self.h.set_schedule(slot, schedule);
    }

    /// An audio track's region players and schedule, swapped in together
    /// ([`crate::core::Command::SetAudioTrack`]): during playback the new players take over the
    /// sounding playbacks, so an edit never cuts a clip that is still there.
    fn schedule_audio_track(
        &mut self,
        slot: usize,
        track: &Track,
        playing: bool,
        auto: Vec<AutoEvent>,
    ) {
        let AudioPlan { plays, events, ids } = if playing {
            let samples = &self.samples;
            plan_audio_track(track, 60.0 / self.doc.get_bpm(), |id| samples.buffer(id))
        } else {
            AudioPlan {
                plays: Vec::new(),
                events: Vec::new(),
                ids: Vec::new(),
            }
        };
        let instrument = TrackInstrument::Audio(Box::new(AudioRegions::new(self.sr, plays)));
        let schedule = Arc::new(TrackSchedule::new(false, events).with_automation(auto));
        self.h
            .set_audio_track(slot, Some(instrument), Some(schedule));
        if let Some(t) = self.tracks.get_mut(&track.id) {
            t.regions = ids;
        }
    }

    /// Stop: every schedule goes, audio players are disposed.
    pub(super) fn clear_schedules(&mut self) {
        let slots: Vec<(usize, bool)> = self
            .tracks
            .values()
            .map(|t| (t.slot, t.kind == InstrumentType::Audio))
            .collect();
        for (slot, audio) in slots {
            self.h.set_schedule(slot, None);
            if audio {
                self.h.set_instrument(slot, None);
            }
        }
        for t in self.tracks.values_mut() {
            t.regions.clear();
            t.automation.clear();
            t.scheduled_rev = None;
            t.scheduled_playing = None;
            #[cfg(debug_assertions)]
            {
                t.scheduled_regions = None;
            }
        }
    }

    /// `refreshPlaybackSchedule(trackId)`: rebuild one track's schedule while playing or loop
    /// recording (the TS adds a plain new loop hit to the running Part instead; swapping an
    /// immutable schedule is the same thing here, R2-13).
    pub(super) fn refresh_playback_schedule(&mut self, track_id: &str) {
        if self.state != super::TransportState::Playing && !self.doc.is_loop_recording() {
            return;
        }
        let Some(track) = self
            .doc
            .get_tracks()
            .iter()
            .find(|t| t.id == track_id)
            .cloned()
        else {
            return;
        };
        if track.instrument.kind == InstrumentType::Audio {
            return;
        }
        self.schedule_track(&track);
    }

    /// After any doc edit while playing or loop recording: every track whose regions differ
    /// from the ones its running schedule was built from gets a new schedule at once (deleting,
    /// moving, trimming, splitting, pasting or quantizing clips, editing notes, undo...: the
    /// TS only refreshed the Part for note edits, so a deleted clip kept playing). The core
    /// releases the notes of the old schedule that are sounding and no longer scheduled.
    pub(super) fn resync_playing_schedules(&mut self) {
        if self.state != super::TransportState::Playing
            && self.state != super::TransportState::Recording
            && !self.doc.is_loop_recording()
        {
            return;
        }
        // A counter compare per track (pad-knob drags call `edit` on every move).
        let stale: Vec<Track> = self
            .doc
            .get_tracks()
            .iter()
            .filter(|t| {
                self.tracks.get(&t.id).is_some_and(|ta| {
                    let changed = ta
                        .scheduled_rev
                        .is_some_and(|r| r != self.doc.regions_revision(&t.id));
                    #[cfg(debug_assertions)]
                    if !changed && let Some(r) = &ta.scheduled_regions {
                        debug_assert!(
                            *r == t.regions,
                            "track {}: regions changed without a regions_revision bump",
                            t.id
                        );
                    }
                    changed
                })
            })
            .cloned()
            .collect();
        for t in &stale {
            self.schedule_track(t);
        }
    }

    /// B3 (`refreshAudioPlayers`): samples reloaded in place reach the scheduled region players
    /// (their next start plays the new audio). Stopped: nothing to do, the next play reads them.
    pub fn refresh_audio_players(&mut self, sample_ids: &[String]) {
        let mut out = Vec::new();
        for t in self.tracks.values() {
            for (i, (_, sid)) in t.regions.iter().enumerate() {
                if sample_ids.iter().any(|s| s == sid)
                    && let Some(b) = self.samples.buffer(sid)
                {
                    out.push((t.slot, i, b));
                }
            }
        }
        for (slot, i, b) in out {
            self.h.set_region_buffer(slot, i, Some(b));
        }
    }
}
