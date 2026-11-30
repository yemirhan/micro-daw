//! WAV export (`ExportService.exportWav`, `ExportService.ts:100-188`).
//!
//! - "Nothing to export" when the end time (without buffer knowledge) is ≤ 0.
//! - The piano samples are decoded first when an unmuted track uses a sampler preset (a failed
//!   decode leaves the FM fallback, like the TS `.catch`); every unmuted drum track's kit is
//!   preloaded; then the length is the end of the last sound
//!   (`getArrangementEndSeconds`: audio region ends, synth note ends, drum notes at their swung
//!   start + audible length — one-shot: the whole slice; gate: `min(slice, note + decay)`;
//!   unknown buffer: the note — plus each track's feedback-delay tail) + 3 s. The render has
//!   `floor(seconds · rate)` frames (the `OfflineAudioContext` length conversion), 2 channels.
//! - A fresh offline [`Core`] at the given rate, BPM fixed, transport started at beat 0 at time
//!   0, no loop (the Song loop is ignored), **solo ignored, only `muted` skips a track**, no
//!   automation. Muted tracks take no slot; more than [`super::MAX_TRACKS`] unmuted tracks is an
//!   explicit error ([`ExportError::TooManyTracks`]). Tracks go through the same track strip
//!   as live playback (`fx/track.rs`: the track's effects as `createTrackAudioNodes` builds them,
//!   panner, volume); drums through `SamplerKit` with swing and gate releases (the core's pattern
//!   path = `playDrumNote`); synth tracks through their [`SynthPlayer`] (the same instrument and
//!   chain as live playback, built at time 0, `triggerAttackRelease` with the length at the fixed
//!   BPM; noise offsets from [`DEFAULT_NOISE_SEED`] per instrument) in `Tone.Offline`'s clock
//!   model ([`SynthPlayer::new_offline`]: Tone clamps the voices' source starts to the next
//!   128-frame block time, so an export note's oscillators start up to one block after the
//!   note, unlike live playback); audio regions through their players.
//! - Sidechains render as in playback: every compressor keyed by another track gets that track's
//!   slot ([`StripOp::Sidechain`]). A muted track that keys an exported track is the one
//!   exception to "muted tracks take no slot": it renders on a muted slot, so its dry signal
//!   still keys (the "ghost kick"); a key whose track is not rendered is silence.
//! - Return tracks and sends render as in playback (`core/render.rs`): an unmuted return gets a
//!   return slot, every rendered track's sends to a rendered return are set at once (no ramp),
//!   and a send to a muted return is dropped with it. A muted track sends nothing (its sends are
//!   post-fader; a muted sidechain source renders on a muted slot). The render length adds the
//!   longest feedback-delay tail of a return that is fed (the end time itself ignores returns:
//!   they have no notes).
//! - The master bus at a 0 dB fader (+2 dB drive, soft clip) shapes the sum, then the master
//!   limiter when the project has it on (`fx/limiter.rs`: switched on instantly before the
//!   first frame, at the project's ceiling; a project without master settings has none, as
//!   before). Its look-ahead delays the whole mix: the render runs that much longer and drops
//!   it from the start like the plugin compensation below, so the file still starts at beat 0
//!   and has the same length. The app measures the result's loudness with
//!   [`crate::fx::loudness::measure`] (reported, never normalised).
//! - Hosted plugins that report a latency are compensated as in playback (`core/pdc.rs`): each
//!   track's slot latency (its offline processors' [`crate::plugin::PluginProcessor::latency`])
//!   goes to the core, and the render runs the total compensation (the largest normal track
//!   latency plus the largest return latency) longer and drops it from the start, so the file
//!   starts at beat 0 with every track aligned (no latent plugin: unchanged).
//! - Encoding: `mdaw_dsp::audio_io::encode_wav` (16-bit PCM, `audioBufferToWav`).
//!
//! `end_seconds` delegates to the shared golden-tested `crate::export::arrangement_end_seconds`.

use std::sync::Arc;

use mdaw_dsp::audio_io::encode_wav;
use mdaw_dsp::buffer::AudioBuffer;
use mdaw_model::arrangement_helpers::DEFAULT_LOOP_SETTINGS;
use mdaw_model::kit::create_factory_kit;
use mdaw_model::{Arrangement, InstrumentType, PadSettings};

use super::AudioSamples;
use super::audio_regions::{AudioPlan, AudioRegions, plan_audio_track};
use crate::buffers::PadBufferCache;
use crate::contract::PPQ;
use crate::core::{Core, CoreConfig, TrackInstrument, TrackSchedule};
use crate::fx::state::FxState;
use crate::fx::track::{SidechainKey, StripOp};
use crate::piano::PianoSlot;
use crate::piano::samples::piano_samples;
use crate::player::SynthPlayer;
use crate::plugin::{Insert, InsertChain, PluginFactory, PluginSynth};
use crate::sampler::SamplerKit;
use crate::sampler::control::KitController;
use crate::synth::DEFAULT_NOISE_SEED;
use crate::synth::presets::{SynthPreset, preset_at, resolve_preset};

/// Seconds rendered after the last audible sound.
pub const EXPORT_TAIL_SECONDS: f64 = 3.0;
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExportError {
    /// "Nothing to export".
    NothingToExport,
    /// More unmuted tracks than the engine renders ([`super::MAX_TRACKS`]).
    TooManyTracks { tracks: usize, max: usize },
}

impl std::fmt::Display for ExportError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NothingToExport => f.write_str("Nothing to export"),
            Self::TooManyTracks { tracks, max } => write!(
                f,
                "{tracks} unmuted tracks: at most {max} tracks can be exported"
            ),
        }
    }
}

impl std::error::Error for ExportError {}

/// `getArrangementEndSeconds(arrangement, padDuration)`: the shared, golden-tested port in
/// `crate::export` (byte-for-byte and value-for-value against the TS, see export/tests.rs).
fn end_seconds(arr: &Arrangement, pad_duration: &dyn Fn(&PadSettings) -> Option<f64>) -> f64 {
    crate::export::arrangement_end_seconds(arr, pad_duration)
}

/// The export render (before encoding): 2 channels at `sample_rate`. `cache` should run at that
/// rate (the app's context rate); `samples` gives the audio regions' buffers.
pub fn render_export(
    arr: &Arrangement,
    sample_rate: u32,
    cache: &PadBufferCache,
    samples: &dyn AudioSamples,
) -> Result<AudioBuffer, ExportError> {
    render_export_with(
        arr,
        sample_rate,
        cache,
        samples,
        &mut crate::plugin::NoPlugins,
    )
}

/// [`render_export`] with the tracks' hosted plugins (Rust-only): each insert chain and plugin
/// instrument is rendered by a fresh offline processor from `plugins`
/// ([`PluginFactory::offline_processor`]); a plugin it cannot give is skipped (a plugin
/// instrument then falls back to the track's built-in preset), as in live playback.
pub fn render_export_with(
    arr: &Arrangement,
    sample_rate: u32,
    cache: &PadBufferCache,
    samples: &dyn AudioSamples,
    plugins: &mut dyn PluginFactory,
) -> Result<AudioBuffer, ExportError> {
    if end_seconds(arr, &|_| None) <= 0.0 {
        return Err(ExportError::NothingToExport);
    }
    // The tracks that render: the unmuted ones, plus a muted one that keys an unmuted one's
    // compressor (module docs).
    let keys_audible = |id: &str| {
        arr.tracks
            .iter()
            .any(|t| !t.muted && t.id != id && super::tracks::keyed_by(t) == Some(id))
    };
    let rendered: Vec<_> = arr
        .tracks
        .iter()
        .filter(|t| !t.muted || keys_audible(&t.id))
        .collect();
    let kits: Vec<_> = rendered
        .iter()
        .filter(|t| t.instrument.kind == InstrumentType::Drums)
        .map(|t| t.instrument.kit.clone().unwrap_or_else(create_factory_kit))
        .collect();
    for k in &kits {
        // Missing files are logged by the TS and stay silent.
        let _ = cache.preload_kit_buffers(k);
    }
    // `loadPianoSamples()` if any unmuted sampler preset is used.
    let needs_piano = rendered.iter().any(|t| {
        t.instrument.kind == InstrumentType::Synth
            && matches!(
                preset_at(t.instrument.preset_index as f64),
                SynthPreset::Sampler(_)
            )
    });
    let piano = match needs_piano.then(|| piano_samples(sample_rate)) {
        Some(Ok(s)) => PianoSlot::ready(s),
        Some(Err(e)) => {
            eprintln!("[export] piano samples failed to load, using synthesized piano: {e}");
            PianoSlot::empty()
        }
        None => PianoSlot::empty(),
    };
    // A fed return's echoes ring out after the last note too (module docs).
    let return_tail = rendered
        .iter()
        .filter(|r| {
            r.is_return()
                && rendered
                    .iter()
                    .any(|t| !t.muted && t.sends.iter().any(|s| s.target == r.id))
        })
        .map(|r| crate::export::effects_tail_seconds(r))
        .fold(0.0, f64::max);
    let duration = end_seconds(arr, &|p| {
        p.sample
            .as_ref()
            .and_then(|s| cache.get_cached(&s.source))
            .map(|b| b.duration())
    }) + return_tail
        + EXPORT_TAIL_SECONDS;
    let frames = (duration * sample_rate as f64).floor().max(0.0) as usize;

    // Muted tracks are skipped BEFORE slots are assigned: only the rendered ones count.
    let audible = rendered;
    if audible.len() > super::MAX_TRACKS {
        return Err(ExportError::TooManyTracks {
            tracks: audible.len(),
            max: super::MAX_TRACKS,
        });
    }
    let slot_of = |id: &str| audible.iter().position(|t| t.id == id);
    let keys: Vec<(usize, SidechainKey)> = audible
        .iter()
        .enumerate()
        .filter_map(|(slot, t)| {
            let src = super::tracks::keyed_by(t).filter(|s| *s != t.id)?;
            let low_pass = t
                .effects
                .as_ref()
                .is_some_and(|e| e.compressor.sidechain_low_pass);
            Some((
                slot,
                SidechainKey {
                    slot: slot_of(src).unwrap_or(usize::MAX),
                    low_pass,
                },
            ))
        })
        .collect();
    // Each rendered track's sends to rendered returns: (return slot, gain).
    let sends: Vec<Vec<(usize, f32)>> = audible
        .iter()
        .map(|t| {
            if t.is_return() {
                return Vec::new();
            }
            t.sends
                .iter()
                .filter_map(|s| {
                    let i = slot_of(&s.target)?;
                    audible[i].is_return().then(|| (i, super::db_gain(s.level)))
                })
                .collect()
        })
        .collect();
    let mut config = CoreConfig::new(sample_rate);
    config.max_tracks = audible.len().max(1);
    // Every setup command fits in the ring at once (the core is not running yet).
    config.command_capacity = config.command_capacity.max(16 * audible.len() + 16);
    let (mut core, mut h, _live) = Core::new(config);
    h.set_bpm(arr.bpm);
    h.set_master_bus(Some(0.0));
    let limiter = arr
        .master
        .map(mdaw_model::MasterSettings::sanitized)
        .filter(|m| m.limiter);
    if let Some(m) = limiter {
        h.set_limiter(true, m.ceiling_db, true);
    }
    let limiter_latency = limiter.map_or(0, |_| crate::fx::limiter::lookahead_frames(sample_rate));
    let lp = arr
        .beat
        .as_ref()
        .map_or(DEFAULT_LOOP_SETTINGS, |b| b.r#loop);
    let spb = 60.0 / arr.bpm;
    // The largest normal slot latency and the largest return latency: the render runs their sum
    // longer and drops it from its start.
    let (mut compensation, mut return_compensation) = (0u32, 0u32);
    for (slot, track) in audible.into_iter().enumerate() {
        let fx = FxState::from(&track.effects.clone().unwrap_or_default());
        let strip = h.new_track_strip(&fx, track.pan, track.volume);
        h.set_track_strip(slot, Some(strip));
        if track.is_return() {
            h.set_slot_return(slot, true);
        }
        if !sends[slot].is_empty() {
            h.set_sends(slot, &sends[slot], true);
        }
        if track.muted {
            // a muted sidechain source: heard by the keyed compressor only
            h.set_track_mute(slot, true);
        }
        if super::track_is_stereo(track) {
            h.strip_op(slot, StripOp::Stereo(true));
        }
        // The export runs the chain in the track's order, as playback does.
        h.strip_op(slot, StripOp::Order(super::io::chain_order(track)));
        if let Some((_, key)) = keys.iter().find(|(s, _)| *s == slot) {
            h.strip_op(slot, StripOp::Sidechain(Some(*key)));
        }
        let inserts: Vec<Insert> = track
            .plugins
            .iter()
            .enumerate()
            .filter(|(_, p)| !p.bypassed)
            .filter_map(|(i, p)| {
                plugins
                    .offline_processor(p, sample_rate)
                    .map(|processor| Insert {
                        processor,
                        bypassed: false,
                        tag: i.min(255) as u8,
                    })
            })
            .collect();
        let mut latency = inserts
            .iter()
            .fold(0u32, |sum, i| sum.saturating_add(i.processor.latency()));
        if !inserts.is_empty() {
            h.set_inserts(slot, Some(InsertChain::new(inserts)));
        }
        let plugin_synth = (track.instrument.kind == InstrumentType::Synth)
            .then_some(track.instrument.plugin.as_ref())
            .flatten()
            .and_then(|p| plugins.offline_processor(p, sample_rate));
        if let Some(p) = &plugin_synth {
            latency = latency.saturating_add(p.latency());
        }
        if latency > 0 {
            h.set_slot_latency(slot, latency);
            let stage = if track.is_return() {
                &mut return_compensation
            } else {
                &mut compensation
            };
            *stage = (*stage).max(latency.min(crate::core::MAX_COMPENSATION));
        }
        if let Some(processor) = plugin_synth {
            let synth = PluginSynth::new(processor, sample_rate);
            h.set_instrument(slot, Some(TrackInstrument::Synth(Box::new(synth))));
            h.set_schedule(slot, TrackSchedule::from_track(track, &lp).map(Arc::new));
            continue;
        }
        match track.instrument.kind {
            InstrumentType::Drums => {
                let kit = track
                    .instrument
                    .kit
                    .clone()
                    .unwrap_or_else(create_factory_kit);
                let (mut ctrl, cmds) = KitController::new(&kit, cache.clone(), None);
                let mut sk = SamplerKit::new(sample_rate, ctrl.pad_params(), 0);
                for c in cmds.into_iter().chain(ctrl.wait_ready()) {
                    sk.apply(c);
                }
                h.set_instrument(slot, Some(TrackInstrument::Drum(Box::new(sk))));
                h.set_schedule(slot, TrackSchedule::from_track(track, &lp).map(Arc::new));
            }
            InstrumentType::Synth => {
                let overrides = track
                    .instrument
                    .synth_overrides
                    .clone()
                    .map(serde_json::Value::Object);
                let preset =
                    resolve_preset(track.instrument.preset_index as f64, overrides.as_ref());
                let mut synth =
                    SynthPlayer::new_offline(&preset, sample_rate, &piano, DEFAULT_NOISE_SEED);
                let schedule = TrackSchedule::from_track(track, &lp);
                if let Some(s) = &schedule {
                    let notes: Vec<_> = s
                        .events()
                        .iter()
                        .map(|e| {
                            let time = e.tick * spb / PPQ as f64;
                            (
                                e.note.round() as i32,
                                e.duration_beats * spb,
                                time,
                                e.velocity,
                            )
                        })
                        .collect();
                    let dispatch: Vec<_> = s
                        .events()
                        .iter()
                        .filter_map(|e| {
                            let fired = tone_fired_tick(e.tick, arr.bpm);
                            (fired < e.tick)
                                .then(|| (e.tick * spb / PPQ as f64, fired * spb / PPQ as f64))
                        })
                        .collect();
                    synth.prepare_offline(&notes, &dispatch);
                }
                h.set_instrument(slot, Some(TrackInstrument::Synth(Box::new(synth))));
                h.set_schedule(slot, schedule.map(Arc::new));
            }
            InstrumentType::Audio => {
                let AudioPlan { plays, events, .. } =
                    plan_audio_track(track, spb, |id| samples.buffer(id));
                h.set_instrument(
                    slot,
                    Some(TrackInstrument::Audio(Box::new(AudioRegions::new(
                        sample_rate,
                        plays,
                    )))),
                );
                h.set_schedule(slot, Some(Arc::new(TrackSchedule::new(false, events))));
            }
            // fed by the sends: no instrument, no schedule
            InstrumentType::Return => {}
        }
    }
    h.start(Some(0.0), 0.0);
    // Every track comes out `compensation` late (plugin delay compensation, `core/pdc.rs`), and
    // the whole mix the limiter's look-ahead later: render that much more and drop it, so beat
    // 0 is the file's first frame.
    let pre = (compensation + return_compensation + limiter_latency) as usize;
    let mut l = vec![0f32; frames + pre];
    let mut r = vec![0f32; frames + pre];
    core.process(&mut l, &mut r);
    l.drain(..pre);
    r.drain(..pre);
    drop(core);
    h.collect_garbage();
    Ok(AudioBuffer {
        sample_rate,
        channels: vec![l, r],
    })
}

/// The transport tick that fires a Part event at integer tick `tick` in Tone: `ToneEvent`
/// schedules `Ticks(tick)`, which `Transport.schedule` converts to seconds and back
/// (`TransportTime.toTicks()`, f64) and stores as `floor` + remainder. A round trip landing a
/// hair below the tick (tick 1440 at 112 BPM → 1439.9999999999998) fires it a tick early.
fn tone_fired_tick(tick: f64, bpm: f64) -> f64 {
    let ppq = PPQ as f64;
    let seconds = (tick / ppq) * (60.0 / bpm);
    (seconds / (60.0 / bpm) * ppq).floor()
}

/// `exportWav(arrangement)`: the WAV file bytes.
pub fn export_wav(
    arr: &Arrangement,
    sample_rate: u32,
    cache: &PadBufferCache,
    samples: &dyn AudioSamples,
) -> Result<Vec<u8>, ExportError> {
    render_export(arr, sample_rate, cache, samples).map(|b| encode_wav(&b))
}

#[cfg(test)]
pub(super) fn end_seconds_for_tests(
    arr: &Arrangement,
    pad_duration: &dyn Fn(&PadSettings) -> Option<f64>,
) -> f64 {
    end_seconds(arr, pad_duration)
}

#[cfg(test)]
pub(super) fn effects_tail_for_tests(track: &mdaw_model::Track) -> f64 {
    crate::export::effects_tail_seconds(track)
}
