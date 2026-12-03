//! Return tracks and sends (Rust-only).
//!
//! **Return tracks** ([`InstrumentType::Return`]) carry a shared effect (a reverb or a delay
//! that several tracks feed) instead of an instrument. A return has the normal strip — effects,
//! plugins, effect order, automation, volume, pan, mute, solo, colour, name — and nothing that
//! makes sound from notes: no regions (the region edits ignore a return, a loaded return's
//! regions are dropped), no arm, no input, no sends of its own, no group, never a sidechain key
//! (its dry signal would be its send sum; a return's own compressor may be keyed by a normal
//! track). The doc keeps the returns after every other track (a new track is inserted before
//! the first return; a loaded project is reordered once, stably), so every view that lists the
//! tracks in order shows them at the bottom. A new return is named "Return", "Return 2"…, sits
//! at 0 dB and has its reverb on at 100 % wet: a send effect is fully wet, so the first thing a
//! new return gives is a shared reverb.
//!
//! **Sends** ([`Track::sends`], JSON `"sends": [{"target": "<return id>", "level": -12}]`, not
//! written when empty): each non-return track has at most [`MAX_SENDS`] sends, at most one per
//! return, each a gain in dB like the track's volume (a new send starts at [`DEFAULT_SEND_DB`];
//! no send = no signal). Sends are post-fader: the track's output after its effects, pan,
//! volume and mute, scaled by the send gain, goes into the return's input (the engine's third
//! mix pass, `mdaw-engine/src/core/render.rs`). Adding or removing a send is an undo step
//! ('Add Send' / 'Remove Send'); a level change writes no history, like the volume fader.
//! Removing a return removes every send that points at it in the same undo step (undo brings
//! both back); a loaded project drops sends to missing tracks or non-returns, duplicates, sends
//! past the cap and sends on returns.
//!
//! **Solo and mute** ([`mix_gate`]): a track's mute is post-fader, so it silences its sends too.
//! Returns are solo-safe: soloing another track never silences a return, so a soloed track is
//! heard with the reverb it sends to (the other tracks are silent, so the return carries only
//! the soloed track); a return can still be muted itself. Soloing a return plays what feeds it
//! *through it only*: every unmuted track that sends to a soloed return keeps feeding it while
//! its own (dry) output is silent; the returns that are not soloed are silent then. With any
//! solo, a soloed track is heard even when muted (the Electron rule, unchanged).

use serde_json::Map;

use crate::types::{InstrumentType, MAX_SENDS, Track, TrackSend};

use super::{ArrangementDoc, DocEvent};

/// The level of a new send (dB).
pub const DEFAULT_SEND_DB: f64 = -12.0;

/// What solo and mute leave of a track ([`mix_gate`], module docs).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MixGate {
    /// The track's post-fader output runs: its sends feed their returns (and the track is
    /// heard when `dry` too). False: silent everywhere.
    pub output: bool,
    /// The track's own output reaches the mix (a return: it is heard).
    pub dry: bool,
}

/// The solo / mute rule for `track` among `tracks` (module docs).
pub fn mix_gate(tracks: &[Track], track: &Track) -> MixGate {
    let any_solo = tracks.iter().any(|t| t.solo);
    let soloed_return = |id: &str| tracks.iter().any(|t| t.is_return() && t.solo && t.id == id);
    if track.is_return() {
        let return_solo = tracks.iter().any(|t| t.is_return() && t.solo);
        let heard = if return_solo {
            track.solo
        } else {
            !track.muted
        };
        return MixGate {
            output: heard,
            dry: heard,
        };
    }
    let dry = if any_solo { track.solo } else { !track.muted };
    let feeds_solo = !track.muted && track.sends.iter().any(|s| soloed_return(&s.target));
    MixGate {
        output: dry || feeds_solo,
        dry,
    }
}

impl ArrangementDoc {
    /// Add a return track at the bottom (module docs) — undo 'Add Return Track'.
    pub fn add_return_track(&mut self) -> Track {
        self.add_track(InstrumentType::Return, 0)
    }

    /// The return tracks, in order.
    pub fn return_tracks(&self) -> Vec<&Track> {
        self.arrangement
            .tracks
            .iter()
            .filter(|t| t.is_return())
            .collect()
    }

    /// Whether `track_id` may get a (new) send to `target_id`: a non-return track to a return,
    /// not already sending there, below [`MAX_SENDS`].
    pub fn can_add_send(&self, track_id: &str, target_id: &str) -> bool {
        let (Some(t), Some(r)) = (self.find_track(track_id), self.find_track(target_id)) else {
            return false;
        };
        !t.is_return()
            && r.is_return()
            && t.sends.len() < MAX_SENDS
            && !t.sends.iter().any(|s| s.target == target_id)
    }

    /// Send `track_id` to return `target_id` at [`DEFAULT_SEND_DB`] — undo 'Add Send'. False
    /// (nothing changes) when [`Self::can_add_send`] says no.
    pub fn add_track_send(&mut self, track_id: &str, target_id: &str) -> bool {
        if !self.can_add_send(track_id, target_id) {
            return false;
        }
        let Some(i) = self.track_index(track_id) else {
            return false;
        };
        self.push_undo_snapshot("Add Send");
        self.arrangement.tracks[i].sends.push(TrackSend {
            target: target_id.to_owned(),
            level: DEFAULT_SEND_DB,
            extra: Map::new(),
        });
        self.emit(DocEvent::TrackSendsChanged(track_id.to_owned()));
        self.emit_state_change();
        true
    }

    /// Remove `track_id`'s send to `target_id` — undo 'Remove Send' (nothing when there is none).
    pub fn remove_track_send(&mut self, track_id: &str, target_id: &str) {
        let Some(i) = self.track_index(track_id) else {
            return;
        };
        if !self.arrangement.tracks[i]
            .sends
            .iter()
            .any(|s| s.target == target_id)
        {
            return;
        }
        self.push_undo_snapshot("Remove Send");
        self.arrangement.tracks[i]
            .sends
            .retain(|s| s.target != target_id);
        self.emit(DocEvent::TrackSendsChanged(track_id.to_owned()));
        self.emit_state_change();
    }

    /// The level (dB) of `track_id`'s send to `target_id` (no history, like the volume). A
    /// non-finite level or a missing send: nothing.
    pub fn set_track_send_level(&mut self, track_id: &str, target_id: &str, db: f64) {
        if !db.is_finite() {
            return;
        }
        let Some(i) = self.track_index(track_id) else {
            return;
        };
        let Some(send) = self.arrangement.tracks[i]
            .sends
            .iter_mut()
            .find(|s| s.target == target_id)
        else {
            return;
        };
        if send.level == db {
            return;
        }
        send.level = db;
        self.emit(DocEvent::TrackSendsChanged(track_id.to_owned()));
        self.emit_state_change();
    }

    /// The tracks that send to `return_id`.
    pub fn send_sources(&self, return_id: &str) -> Vec<&Track> {
        self.arrangement
            .tracks
            .iter()
            .filter(|t| t.sends.iter().any(|s| s.target == return_id))
            .collect()
    }

    /// The solo / mute rule for one track ([`mix_gate`]); None for an unknown track.
    pub fn track_mix_gate(&self, track_id: &str) -> Option<MixGate> {
        self.find_track(track_id)
            .map(|t| mix_gate(&self.arrangement.tracks, t))
    }

    /// Drop every send to a missing track or a non-return, duplicates, sends past the cap and
    /// sends on returns (no history; the callers snapshot first). Each track whose sends changed
    /// gets `TrackSendsChanged`.
    pub(crate) fn sanitize_sends(&mut self) {
        let returns: Vec<String> = self
            .arrangement
            .tracks
            .iter()
            .filter(|t| t.is_return())
            .map(|t| t.id.clone())
            .collect();
        let mut changed = Vec::new();
        for t in &mut self.arrangement.tracks {
            if t.sends.is_empty() {
                continue;
            }
            let before = t.sends.len();
            if t.is_return() {
                t.sends.clear();
            } else {
                let mut seen: Vec<String> = Vec::new();
                t.sends.retain(|s| {
                    let keep = returns.contains(&s.target) && !seen.contains(&s.target);
                    if keep {
                        seen.push(s.target.clone());
                    }
                    keep
                });
                t.sends.truncate(MAX_SENDS);
            }
            if t.sends.len() != before {
                changed.push(t.id.clone());
            }
        }
        for id in changed {
            self.emit(DocEvent::TrackSendsChanged(id));
        }
    }

    /// A project being installed: returns go after the other tracks (stable), lose their
    /// regions and group memberships, then [`Self::sanitize_sends`]. A project without returns
    /// is left exactly as it is.
    pub(crate) fn sanitize_returns(&mut self) {
        let tracks = &mut self.arrangement.tracks;
        if tracks.iter().any(Track::is_return) {
            let first = tracks.iter().position(Track::is_return).unwrap_or(0);
            if tracks[first..].iter().any(|t| !t.is_return()) {
                let (mut normal, returns): (Vec<Track>, Vec<Track>) = std::mem::take(tracks)
                    .into_iter()
                    .partition(|t| !t.is_return());
                normal.extend(returns);
                *tracks = normal;
            }
            for t in tracks.iter_mut().filter(|t| t.is_return()) {
                t.regions.clear();
            }
            let ids: Vec<String> = tracks
                .iter()
                .filter(|t| t.is_return())
                .map(|t| t.id.clone())
                .collect();
            if let Some(groups) = &mut self.arrangement.groups {
                for g in groups.iter_mut() {
                    g.track_ids.retain(|id| !ids.contains(id));
                }
                groups.retain(|g| !g.track_ids.is_empty());
            }
        }
        self.sanitize_sends();
    }

    /// The index of a track that can hold regions (None: unknown, or a return).
    pub(crate) fn region_track_index(&self, track_id: &str) -> Option<usize> {
        self.track_index(track_id)
            .filter(|&i| !self.arrangement.tracks[i].is_return())
    }

    /// Whether `track_id` is a return track.
    pub fn is_return_track(&self, track_id: &str) -> bool {
        self.find_track(track_id).is_some_and(Track::is_return)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn doc_with(kinds: &[InstrumentType]) -> (ArrangementDoc, Vec<String>) {
        let mut doc = ArrangementDoc::new();
        let ids = kinds.iter().map(|k| doc.add_track(*k, 0).id).collect();
        (doc, ids)
    }

    fn sends(doc: &ArrangementDoc, id: &str) -> Vec<(String, f64)> {
        doc.find_track(id)
            .unwrap()
            .sends
            .iter()
            .map(|s| (s.target.clone(), s.level))
            .collect()
    }

    #[test]
    fn a_new_return_is_a_fully_wet_reverb_at_the_bottom() {
        let (mut doc, ids) = doc_with(&[InstrumentType::Synth]);
        let r = doc.add_return_track();
        assert!(r.is_return());
        assert_eq!(r.name, "Return");
        assert_eq!(r.volume, 0.0);
        let fx = r.effects.as_ref().unwrap();
        assert!(fx.reverb.enabled && fx.reverb.wet == 1.0);
        assert_eq!(doc.undo_manager().undo_label(), Some("Add Return Track"));
        // a track added later goes above the returns
        let d = doc.add_track(InstrumentType::Drums, 0).id;
        let order: Vec<&str> = doc.get_tracks().iter().map(|t| t.id.as_str()).collect();
        assert_eq!(order, [ids[0].as_str(), d.as_str(), r.id.as_str()]);
        assert_eq!(doc.add_return_track().name, "Return 2");
        // the JSON says "return"
        let json = serde_json::to_value(doc.find_track(&r.id).unwrap()).unwrap();
        assert_eq!(json["instrument"]["type"], "return");
        assert!(json.get("sends").is_none());
    }

    #[test]
    fn sends_go_from_tracks_to_returns_once_each_up_to_the_cap() {
        let (mut doc, ids) = doc_with(&[InstrumentType::Synth, InstrumentType::Drums]);
        let r = doc.add_return_track().id;
        assert!(doc.add_track_send(&ids[0], &r));
        assert_eq!(doc.undo_manager().undo_label(), Some("Add Send"));
        assert_eq!(sends(&doc, &ids[0]), [(r.clone(), DEFAULT_SEND_DB)]);
        // not twice, not to a normal track, not from a return
        assert!(!doc.add_track_send(&ids[0], &r));
        assert!(!doc.add_track_send(&ids[0], &ids[1]));
        let r2 = doc.add_return_track().id;
        assert!(!doc.add_track_send(&r2, &r));
        // the level: dB, no history
        let label = doc.undo_manager().undo_label().map(str::to_owned);
        doc.set_track_send_level(&ids[0], &r, -3.0);
        assert_eq!(sends(&doc, &ids[0]), [(r.clone(), -3.0)]);
        assert_eq!(doc.undo_manager().undo_label().map(str::to_owned), label);
        doc.set_track_send_level(&ids[0], &r, f64::NAN);
        assert_eq!(sends(&doc, &ids[0])[0].1, -3.0);
        // saved and loaded back
        let json = serde_json::to_value(doc.find_track(&ids[0]).unwrap()).unwrap();
        assert_eq!(
            json["sends"],
            serde_json::json!([{"target": r, "level": -3.0}])
        );
        // the cap
        let more: Vec<String> = (0..MAX_SENDS).map(|_| doc.add_return_track().id).collect();
        for m in &more {
            doc.add_track_send(&ids[1], m);
        }
        assert_eq!(doc.find_track(&ids[1]).unwrap().sends.len(), MAX_SENDS);
        assert!(!doc.can_add_send(&ids[1], &r));
        doc.remove_track_send(&ids[0], &r);
        assert!(sends(&doc, &ids[0]).is_empty());
        assert_eq!(doc.undo_manager().undo_label(), Some("Remove Send"));
    }

    #[test]
    fn removing_a_return_removes_its_sends_in_one_undo_step() {
        let (mut doc, ids) = doc_with(&[InstrumentType::Synth, InstrumentType::Drums]);
        let r = doc.add_return_track().id;
        let keep = doc.add_return_track().id;
        doc.add_track_send(&ids[0], &r);
        doc.add_track_send(&ids[1], &r);
        doc.add_track_send(&ids[1], &keep);
        doc.drain_events();
        doc.remove_track(&r);
        assert!(sends(&doc, &ids[0]).is_empty());
        assert_eq!(sends(&doc, &ids[1]), [(keep.clone(), DEFAULT_SEND_DB)]);
        let ev = doc.drain_events();
        assert!(ev.contains(&DocEvent::TrackSendsChanged(ids[0].clone())));
        assert_eq!(doc.undo_manager().undo_label(), Some("Remove Track"));
        doc.perform_undo();
        assert!(doc.is_return_track(&r));
        assert_eq!(sends(&doc, &ids[0]), [(r.clone(), DEFAULT_SEND_DB)]);
        assert_eq!(sends(&doc, &ids[1]).len(), 2);
    }

    #[test]
    fn a_return_holds_no_regions_arm_group_or_sidechain_key() {
        let (mut doc, ids) = doc_with(&[InstrumentType::Synth, InstrumentType::Synth]);
        let r = doc.add_return_track().id;
        let region: crate::types::Region = serde_json::from_value(serde_json::json!({
            "id": "x", "startBeat": 0, "lengthBeats": 4, "notes": []
        }))
        .unwrap();
        doc.add_region(&r, region.clone());
        doc.paste_region(&r, 0.0);
        assert!(doc.find_track(&r).unwrap().regions.is_empty());
        doc.add_region(&ids[0], region);
        doc.move_region_to_track(&ids[0], &r, "x");
        assert_eq!(doc.find_track(&ids[0]).unwrap().regions.len(), 1);
        doc.set_track_armed(&r, true);
        doc.arm_track_for_recording(Some(&r));
        assert!(!doc.is_track_armed(&r));
        let g = doc.create_group("G", &[ids[0].clone(), r.clone()]);
        assert_eq!(g.track_ids, [ids[0].clone()]);
        doc.add_track_to_group(&g.id, &r);
        assert_eq!(doc.get_groups()[0].track_ids, [ids[0].clone()]);
        doc.set_track_sidechain(&ids[1], Some(&r));
        let key = doc.find_track(&ids[1]).unwrap().effects.as_ref().unwrap();
        assert_eq!(key.compressor.sidechain, None);
        // a return's own compressor may be keyed by a track
        doc.set_track_sidechain(&r, Some(&ids[0]));
        let fx = doc.find_track(&r).unwrap().effects.clone().unwrap();
        assert_eq!(fx.compressor.sidechain.as_deref(), Some(ids[0].as_str()));
        // the instrument of a return does not change, nor does a track become a return
        let inst = doc.find_track(&ids[0]).unwrap().instrument.clone();
        doc.set_track_instrument(&r, &inst);
        assert!(doc.is_return_track(&r));
        let mut ret = inst.clone();
        ret.kind = InstrumentType::Return;
        doc.set_track_instrument(&ids[0], &ret);
        assert!(!doc.is_return_track(&ids[0]));
    }

    #[test]
    fn a_loaded_project_puts_returns_last_and_drops_bad_sends() {
        let (mut doc, ids) = doc_with(&[InstrumentType::Synth, InstrumentType::Drums]);
        let r = doc.add_return_track().id;
        let mut arr = doc.get_arrangement().clone();
        // the return first, with a region and a send; bad sends on a track
        let ret = arr.tracks.pop().unwrap();
        arr.tracks.insert(0, ret);
        let send = |target: &str| TrackSend {
            target: target.to_owned(),
            level: -6.0,
            extra: Map::new(),
        };
        arr.tracks[0].sends.push(send(&ids[0]));
        arr.tracks[0].regions = arr.tracks[1].regions.clone();
        arr.tracks[1].sends = vec![send(&r), send(&r), send("gone"), send(&ids[1])];
        doc.load_project(&arr);
        let order: Vec<&str> = doc.get_tracks().iter().map(|t| t.id.as_str()).collect();
        assert_eq!(order, [ids[0].as_str(), ids[1].as_str(), r.as_str()]);
        assert_eq!(sends(&doc, &ids[0]), [(r.clone(), -6.0)]);
        assert!(doc.find_track(&r).unwrap().sends.is_empty());
        // a project without returns: its tracks load untouched
        let (mut plain, _) = doc_with(&[InstrumentType::Synth, InstrumentType::Audio]);
        let before = plain.get_arrangement().clone();
        plain.load_project(&before);
        assert_eq!(plain.get_arrangement().tracks, before.tracks);
    }

    #[test]
    fn solo_keeps_returns_audible_and_a_soloed_return_plays_only_what_feeds_it() {
        let (mut doc, ids) = doc_with(&[InstrumentType::Synth, InstrumentType::Synth]);
        let (a, b) = (ids[0].clone(), ids[1].clone());
        let r = doc.add_return_track().id;
        let r2 = doc.add_return_track().id;
        doc.add_track_send(&a, &r);
        doc.add_track_send(&a, &r2);
        let gate = |d: &ArrangementDoc, id: &str| {
            let g = d.track_mix_gate(id).unwrap();
            (g.output, g.dry)
        };
        // nothing soloed: everything as its mute says
        assert_eq!(gate(&doc, &a), (true, true));
        assert_eq!(gate(&doc, &r), (true, true));
        doc.set_track_mute(&a, true);
        assert_eq!(
            gate(&doc, &a),
            (false, false),
            "a mute silences the sends too"
        );
        doc.set_track_mute(&a, false);
        // a track soloed: the others are silent, the returns stay (solo-safe)
        doc.set_track_solo(&a, true);
        assert_eq!(gate(&doc, &a), (true, true));
        assert_eq!(gate(&doc, &b), (false, false));
        assert_eq!(gate(&doc, &r), (true, true));
        doc.set_track_mute(&r, true);
        assert_eq!(
            gate(&doc, &r),
            (false, false),
            "a return can still be muted"
        );
        doc.set_track_mute(&r, false);
        doc.set_track_solo(&a, false);
        // a return soloed: its sources feed it, their dry signal is silent; other returns too
        doc.set_track_solo(&r, true);
        assert_eq!(gate(&doc, &a), (true, false));
        assert_eq!(gate(&doc, &b), (false, false));
        assert_eq!(gate(&doc, &r), (true, true));
        assert_eq!(gate(&doc, &r2), (false, false));
        doc.set_track_mute(&a, true);
        assert_eq!(
            gate(&doc, &a),
            (false, false),
            "a muted source does not feed it"
        );
    }
}
