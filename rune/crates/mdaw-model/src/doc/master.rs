//! The master bus settings (Rust-only): the master limiter's on/off and ceiling
//! ([`MasterSettings`], JSON `"master": {"limiter": true, "ceilingDb": -1}` on the arrangement).
//!
//! They change how the song renders, so they live in the project (saved, undoable, part of the
//! snapshots) rather than in the app settings. A project without the key (every project saved
//! before the limiter existed) reads as [`MasterSettings::OFF`] and renders exactly as before;
//! the key is written only once the project has one. A new project gets
//! [`MasterSettings::NEW_PROJECT`] (limiter on at −1 dBFS) from the app
//! ([`ArrangementDoc::init_new_project_master`]): the TS-parity default arrangement, the
//! starter and the templates keep their exact shape (the golden sessions replay them).
//!
//! The engine follows the document after every edit (`ArrangementEngine::flush_doc`), so an
//! undo, a load or a template applies the settings with no event of their own.

use crate::types::MasterSettings;

use super::ArrangementDoc;

impl ArrangementDoc {
    /// The master settings in effect ([`MasterSettings::OFF`] when the project has none).
    pub fn get_master(&self) -> MasterSettings {
        self.arrangement
            .master
            .map_or(MasterSettings::OFF, MasterSettings::sanitized)
    }

    /// Whether the master limiter is on.
    pub fn is_master_limiter_on(&self) -> bool {
        self.get_master().limiter
    }

    /// Turn the master limiter on or off (one undo step, 'Master Limiter'). No-op when it is
    /// already so.
    pub fn set_master_limiter(&mut self, on: bool) {
        let m = self.get_master();
        if m.limiter == on {
            return;
        }
        self.push_undo_snapshot("Master Limiter");
        self.arrangement.master = Some(MasterSettings { limiter: on, ..m });
        self.emit_state_change();
    }

    /// Set the limiter's ceiling (dBFS, clamped to −12..0; one undo step 'Limiter Ceiling', or
    /// part of the open undo group: a knob drag is one step). No-op for the same value.
    pub fn set_master_ceiling(&mut self, db: f64) {
        let m = self.get_master();
        let db = MasterSettings::clamp_ceiling(db);
        if m.ceiling_db == db {
            return;
        }
        self.push_undo_snapshot("Limiter Ceiling");
        self.arrangement.master = Some(MasterSettings {
            ceiling_db: db,
            ..m
        });
        self.emit_state_change();
    }

    /// A new project's master ([`MasterSettings::NEW_PROJECT`]), without history: the app
    /// calls it right after New / New from Template / the first-run starter.
    pub fn init_new_project_master(&mut self) {
        self.arrangement.master = Some(MasterSettings::NEW_PROJECT);
        self.emit_state_change();
    }
}

#[cfg(test)]
mod tests {
    use crate::doc::ArrangementDoc;
    use crate::types::{Arrangement, MasterSettings};

    fn doc() -> ArrangementDoc {
        let mut n = 0;
        ArrangementDoc::with_id_generator(Box::new(move || {
            n += 1;
            format!("id{n}")
        }))
    }

    #[test]
    fn a_project_without_master_settings_has_the_limiter_off_and_saves_none() {
        let mut d = doc();
        d.reset_to_starter();
        assert_eq!(d.get_master(), MasterSettings::OFF);
        let json = d.save_to_local_storage();
        assert!(!json.contains("\"master\""), "{json}");
    }

    #[test]
    fn toggling_and_the_ceiling_are_undoable_and_saved() {
        let mut d = doc();
        d.reset_to_starter();
        d.init_new_project_master();
        d.clear_history();
        assert!(d.is_master_limiter_on());
        d.set_master_limiter(false);
        assert_eq!(d.undo_manager().undo_label(), Some("Master Limiter"));
        d.set_master_ceiling(-3.5);
        d.set_master_ceiling(-40.0);
        assert_eq!(d.get_master().ceiling_db, -12.0, "clamped");
        let json = d.save_to_local_storage();
        assert!(
            json.contains("\"master\":{\"limiter\":false,\"ceilingDb\":-12.0}"),
            "{json}"
        );
        d.perform_undo();
        assert_eq!(d.get_master().ceiling_db, -3.5);
        d.perform_undo();
        assert_eq!(d.get_master().ceiling_db, -1.0);
        d.perform_undo();
        assert!(d.is_master_limiter_on());
        assert!(!d.undo_manager().can_undo());
    }

    #[test]
    fn a_ceiling_drag_in_an_undo_group_is_one_step() {
        let mut d = doc();
        d.init_new_project_master();
        d.begin_undo_group("Limiter Ceiling");
        for i in 1..=10 {
            d.set_master_ceiling(-1.0 - 0.5 * i as f64);
        }
        d.end_undo_group();
        assert_eq!(d.get_master().ceiling_db, -6.0);
        d.perform_undo();
        assert_eq!(d.get_master().ceiling_db, -1.0);
        assert!(!d.undo_manager().can_undo());
    }

    #[test]
    fn the_settings_round_trip_through_json() {
        let mut d = doc();
        d.init_new_project_master();
        d.set_master_ceiling(-0.3);
        let a: Arrangement = serde_json::from_str(&d.save_to_local_storage()).unwrap();
        assert_eq!(
            a.master,
            Some(MasterSettings {
                limiter: true,
                ceiling_db: -0.3
            })
        );
    }
}
