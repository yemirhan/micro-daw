//! Linear (Song) recording (`startRecordingToTrack` / `stopRecordingToTrack` /
//! `captureNoteOn/Off` / `getLiveRegion`, `AE:386-426, 833-1055`).
//!
//! Kept from the TS: the track falls back to the armed one (no tracks at all: a synth track is
//! created and armed); only from 'stopped'; punch mode when the Song loop is on with markers (the
//! transport loops the markers, recording starts at the marker start, positions are stored as
//! `(beat − loopStart) % loopLen`; 50 ms before each loop end the notes still open are closed with
//! `max(0.125, loopLen − start)`); otherwise from beat 0. Only the global metronome toggle
//! clicks. Quirk kept: the other tracks are NOT scheduled while recording (`startRecordingToTrack`
//! never calls `scheduleAllTracks`). Drum notes get 0.25 beat; synth notes are open until their
//! note-off (`max(0.125, off − on)`). Stop pushes 'Record' (even when nothing was captured) and
//! adds the region (punch: the marker range, replacing overlapping regions; else from the start,
//! `max(1, ceil(endBeat))` long); punch appends the notes of every pass (quirk kept).
//!
//! Pad hits are read from the core's captures (frame-exact, transport beat from ticks). Live
//! synth notes from the MIDI path are captured by the core too
//! ([`crate::core::Command::CaptureSynthNote`] → `CoreEvent::SynthCapture`, same guarantees);
//! [`ArrangementEngine::capture_note_on`] / `capture_note_off` remain for UI-thread callers
//! (with an optional context time).
//!
//! **Delay compensation.** With a latent plugin in the project the player hears everything
//! [`ArrangementEngine::compensation_frames`] late, so every capture's time and beat are moved
//! that much earlier (`shift_capture`) before the start clamp, the punch wrap and the punch
//! close apply (note lengths are unchanged: on and off move together). Punch: a note moved
//! before a loop-close callback that was already handled is closed at the loop end like the
//! notes that were open then. Without compensation nothing changes.

use mdaw_model::{LoopMarkers, Region, RegionNote, pad_to_note};

use super::{ArrangementEngine, TransportState};
use crate::contract::PPQ;
use crate::core::{CaptureKind, PadCapture};

/// Id of the synthetic region `getLiveRegion` returns.
pub const LIVE_REGION_ID: &str = "__live__";
/// The punch loop-close callback runs this long before the loop end (transport time).
const PUNCH_CLOSE_SEC: f64 = 0.05;

#[derive(Debug, Clone)]
struct Open {
    note: f64,
    start_beat: f64,
    velocity: f64,
    is_drum: bool,
    on_time: f64,
}

/// `recordingTrackId`, `recordingStartBeat`, `recordingOpenNotes`, `capturedNotes`, `punchRecording`.
#[derive(Debug, Clone, Default)]
pub(super) struct SongRec {
    pub track_id: Option<String>,
    start_beat: f64,
    punch: bool,
    /// Only audio takes are recorded (no armed synth / drum track).
    audio_only: bool,
    generation: u64,
    /// Insertion-ordered like a JS Map.
    open: Vec<Open>,
    /// Punch: the context time of the last loop-close callback (see `song_on_punch_close`).
    last_close: Option<f64>,
    captured: Vec<RegionNote>,
}

impl ArrangementEngine {
    pub fn get_recording_track_id(&self) -> Option<&str> {
        self.song.track_id.as_deref()
    }

    pub fn is_punch_recording_active(&self) -> bool {
        self.song.punch
    }

    /// The transport generation of the running (or last) Song recording.
    pub(super) fn song_generation(&self) -> u64 {
        self.song.generation
    }

    /// The beat the running Song recording started at.
    pub(super) fn song_start_beat(&self) -> f64 {
        self.song.start_beat
    }

    /// `startRecordingToTrack(trackId?)`.
    pub fn start_recording_to_track(&mut self, track_id: Option<&str>) {
        self.pump();
        let armed = self.doc.get_armed_track_id().map(str::to_owned);
        let resolved = track_id.map(str::to_owned).or(armed);
        // Armed audio tracks record their input; without a note track they are the recording.
        let audio = self.armed_audio_tracks();
        if resolved.is_none() && audio.is_empty() && self.doc.get_tracks().is_empty() {
            let id = self.edit(|d| {
                let t = d.add_track(mdaw_model::InstrumentType::Synth, 0);
                d.arm_track_for_recording(Some(&t.id));
                t.id
            });
            return self.start_recording_to_track(Some(&id));
        }
        if resolved.is_none() && audio.is_empty() {
            return;
        }
        if resolved
            .as_ref()
            .is_some_and(|id| !self.doc.get_tracks().iter().any(|t| t.id == *id))
            || self.state != TransportState::Stopped
            || self.check_track_limit().is_err()
        {
            return;
        }
        self.recording_incomplete = false;
        self.song = SongRec {
            track_id: resolved,
            audio_only: false,
            ..SongRec::default()
        };
        self.song.audio_only = self.song.track_id.is_none();
        self.state = TransportState::Recording;
        self.h.set_bpm(self.doc.get_bpm());
        // The rest of the song plays while recording (an overdub is played against it). The TS
        // recorded in silence (`startRecordingToTrack` never called `scheduleAllTracks`).
        self.schedule_all_tracks();
        let markers = self.doc.get_loop_markers();
        match markers.filter(|_| self.doc.is_loop_enabled()) {
            Some(m) => {
                self.song.punch = true;
                self.song.start_beat = m.start_beat;
                self.h.set_loop(Some((m.start_beat, m.end_beat)));
                // `transport.schedule(close, max(0, loopEndSec − 0.05))`: Tone converts the
                // seconds to ticks at the tempo of now (`toTicks` rounds).
                let bpm = self.doc.get_bpm();
                let sec = (m.end_beat * 60.0 / bpm - PUNCH_CLOSE_SEC).max(0.0);
                let tick = crate::core::js_round(sec * bpm / 60.0 * PPQ as f64) as i64;
                self.h.set_punch_close(Some(tick));
            }
            None => {
                // From the cue (0 unless one was set), like Play.
                self.song.punch = false;
                self.song.start_beat = self.get_cue();
            }
        }
        if self.metronome_enabled {
            self.h.set_metronome(true);
        }
        let start = self.song.start_beat;
        self.begin_audio_takes(audio);
        self.song.generation = self.start_transport_at(start);
        self.doc.notify_state_change();
    }

    fn punch_markers(&self) -> Option<LoopMarkers> {
        self.doc.get_loop_markers().filter(|_| self.song.punch)
    }

    /// Recording-relative position of a transport beat. Under delay compensation a punch beat
    /// moved before the marker start (played just before the loop end, captured after the
    /// wrap) wraps to the end of the loop.
    fn relative_beat(&self, beat: f64) -> f64 {
        match self.punch_markers() {
            Some(m) => {
                let len = m.end_beat - m.start_beat;
                let rel = (beat - m.start_beat) % len;
                if rel < 0.0 && self.capture_shift() > 0.0 {
                    rel + len
                } else {
                    rel
                }
            }
            None => beat - self.song.start_beat,
        }
    }

    fn song_note_on(&mut self, note: f64, velocity: f64, is_drum: bool, beat: f64, time: f64) {
        let rel = self.relative_beat(beat);
        if is_drum {
            self.song.captured.push(RegionNote {
                note,
                velocity,
                start_beat: rel,
                duration_beats: 0.25,
                is_drum: true,
            });
            return;
        }
        // Compensated, a note can start before a punch close that was already handled (it was
        // captured after it): it is closed at the loop end like the notes open at that close.
        if let (Some(close), Some(m)) = (self.song.last_close, self.punch_markers())
            && time < close
            && self.capture_shift() > 0.0
        {
            self.song.captured.push(RegionNote {
                note,
                velocity,
                start_beat: rel,
                duration_beats: (m.end_beat - m.start_beat - rel).max(0.125),
                is_drum: false,
            });
            return;
        }
        let open = Open {
            note,
            start_beat: rel,
            velocity,
            is_drum: false,
            on_time: time,
        };
        match self.song.open.iter_mut().find(|o| o.note == note) {
            Some(o) => *o = open,
            None => self.song.open.push(open),
        }
    }

    fn song_note_off(&mut self, note: f64, beat: f64) {
        let Some(i) = self.song.open.iter().position(|o| o.note == note) else {
            return;
        };
        let rel = self.relative_beat(beat);
        let o = self.song.open.remove(i);
        self.song.captured.push(RegionNote {
            note,
            velocity: o.velocity,
            start_beat: o.start_beat,
            duration_beats: (rel - o.start_beat).max(0.125),
            is_drum: false,
        });
    }

    /// `captureNoteOn(note, velocity, false, time?)`: a synth note (pads are captured by the
    /// core). The loop recorder ignores synth notes.
    pub fn capture_note_on(&mut self, note: f64, velocity: f64, time: Option<f64>) {
        self.pump();
        if self.doc.is_loop_recording() || self.state != TransportState::Recording {
            return;
        }
        let at = time.unwrap_or_else(|| self.h.now());
        let at = at - self.capture_shift();
        let beat = self.transport_beat_at(Some(at));
        self.song_note_on(note, velocity, false, beat, at);
    }

    /// `captureNoteOff(note, time?)`.
    pub fn capture_note_off(&mut self, note: f64, time: Option<f64>) {
        self.pump();
        if self.doc.is_loop_recording() || self.state != TransportState::Recording {
            return;
        }
        let shift = self.capture_shift();
        let beat = if shift > 0.0 {
            let at = time.unwrap_or_else(|| self.h.now()) - shift;
            self.transport_beat_at(Some(at))
        } else {
            self.transport_beat_at(time)
        };
        self.song_note_off(note, beat);
    }

    /// A pad capture while Song recording (drum notes; pad releases close nothing).
    pub(super) fn song_capture(&mut self, c: &PadCapture) {
        if self.song.track_id.is_none() || c.generation < self.song.generation {
            return;
        }
        // what the player heard when they hit it (delay compensation)
        let (time, beat) = self.shift_capture(self.capture_shift(), c.time, c.beat);
        let beat = match self.transport_start {
            Some((t, b)) if time < t => b,
            _ => beat,
        };
        let note = f64::from(pad_to_note(c.pad));
        match c.kind {
            CaptureKind::Hit | CaptureKind::RepeatHit => {
                self.song_note_on(note, c.velocity, true, beat, time)
            }
            CaptureKind::Release => self.song_note_off(note, beat),
        }
    }

    /// A live synth note captured by the core ([`crate::core::Command::CaptureSynthNote`]: the
    /// MIDI path). Stamped at the note's frame with the transport beat and generation there, so
    /// a note played before the recording started (older generation) is dropped, a late UI
    /// frame never moves it, and it is applied in order with the punch closes.
    pub(super) fn song_synth_capture(
        &mut self,
        note: f64,
        velocity: f64,
        on: bool,
        time: f64,
        beat: f64,
        generation: u64,
    ) {
        if self.doc.is_loop_recording()
            || self.state != TransportState::Recording
            || self.song.track_id.is_none()
            || generation < self.song.generation
        {
            return;
        }
        let (time, beat) = self.shift_capture(self.capture_shift(), time, beat);
        let beat = match self.transport_start {
            Some((t, b)) if time < t => b,
            _ => beat,
        };
        if on {
            self.song_note_on(note, velocity, false, beat, time);
        } else {
            self.song_note_off(note, beat);
        }
    }

    /// Punch: the transport callback 50 ms before the loop end (`CoreEvent::PunchClose`,
    /// emitted by the core at that tick on every pass, in order with the pad captures) closes the
    /// notes open by then with `max(0.125, loopLen − start)`. A note-off read after it (even one
    /// before the loop end) finds its note already closed, as in the TS.
    pub(super) fn song_on_punch_close(&mut self, close_at: f64, generation: u64) {
        if self.state != TransportState::Recording
            || !self.song.punch
            || generation < self.song.generation
        {
            return;
        }
        let Some(m) = self.punch_markers() else {
            return;
        };
        self.song.last_close = Some(close_at);
        let len = m.end_beat - m.start_beat;
        let (closing, keep): (Vec<Open>, Vec<Open>) = std::mem::take(&mut self.song.open)
            .into_iter()
            .partition(|o| o.on_time <= close_at);
        self.song.open = keep;
        for o in closing {
            self.song.captured.push(RegionNote {
                note: o.note,
                velocity: o.velocity,
                start_beat: o.start_beat,
                duration_beats: (len - o.start_beat).max(0.125),
                is_drum: o.is_drum,
            });
        }
    }

    /// `stopRecordingToTrack()`: the new region (None when nothing was captured).
    pub fn stop_recording_to_track(&mut self) -> Option<Region> {
        self.pump();
        if self.state != TransportState::Recording {
            return None;
        }
        let start = self.song.start_beat;
        self.finish_audio_takes(start);
        let Some(track_id) = self.song.track_id.clone() else {
            // Audio takes only: nothing to commit here (the app adds their regions).
            self.song = SongRec::default();
            self.stop_transport();
            self.doc.notify_state_change();
            return None;
        };
        let end_beat = self.transport_beat_at(None);
        let punch = self.punch_markers();
        let open = std::mem::take(&mut self.song.open);
        for o in open {
            let dur = match punch {
                Some(m) => (m.end_beat - m.start_beat - o.start_beat).max(0.125),
                None => ((end_beat - self.song.start_beat) - o.start_beat).max(0.125),
            };
            self.song.captured.push(RegionNote {
                note: o.note,
                velocity: o.velocity,
                start_beat: o.start_beat,
                duration_beats: dur,
                is_drum: o.is_drum,
            });
        }
        let captured = std::mem::take(&mut self.song.captured);
        let start = self.song.start_beat;
        self.song = SongRec::default();
        self.stop_transport();
        let region =
            self.edit(|d| d.commit_song_recording(&track_id, captured, punch, start, end_beat));
        self.doc.notify_state_change();
        region
    }

    /// `getLiveRegion()`: the captured + held notes so far, as a synthetic region.
    pub fn get_live_region(&self) -> Option<Region> {
        if self.state != TransportState::Recording {
            return None;
        }
        let track_id = self.song.track_id.as_ref()?;
        let beat = self.transport_beat_at(None);
        let punch = self.punch_markers();
        let (start, length) = match punch {
            Some(m) => (m.start_beat, m.end_beat - m.start_beat),
            None => (
                self.song.start_beat,
                (beat - self.song.start_beat).max(0.25),
            ),
        };
        let mut notes = self.song.captured.clone();
        for o in &self.song.open {
            let elapsed = match punch {
                Some(m) => {
                    ((beat - m.start_beat) % (m.end_beat - m.start_beat) - o.start_beat).max(0.125)
                }
                None => ((beat - self.song.start_beat) - o.start_beat).max(0.125),
            };
            notes.push(RegionNote {
                note: o.note,
                velocity: o.velocity,
                start_beat: o.start_beat,
                duration_beats: elapsed,
                is_drum: o.is_drum,
            });
        }
        let color = self
            .doc
            .get_tracks()
            .iter()
            .find(|t| &t.id == track_id)
            .map(|t| t.color.clone());
        Some(Region {
            id: LIVE_REGION_ID.to_owned(),
            start_beat: start,
            length_beats: length,
            notes,
            color,
            name: None,
            audio: None,
            extra: Default::default(),
        })
    }
}
