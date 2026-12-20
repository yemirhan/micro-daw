//! The Song view's keys (phase 8): the piano roll editor's keys (`PianoRollEditor`
//! `handleKeyDown`, NoteGrid's capture-phase Escape), the arrangement's window keys
//! (`ArrangementView`: ⌘A, Delete / Backspace, Escape, V / C) and the Song shortcuts of
//! `App.tsx` (Escape closes the editor, ⇧M, ] / [, Space, R, M, L, X, Home; ⌘G is in `keys.rs`).

use rune::{Key, KeyEvent, Tx};

use crate::app::{App, AppMode, DrawerTab, Menu};
use crate::keys::is_char;
use crate::song::{ArrTool, SongMenu};

/// The Song view's text fields (typing targets).
pub fn text_field(leaf: &str) -> bool {
    matches!(leaf, "group-rename" | "marker-rename" | "instrument-search")
}

fn song_open(s: &App) -> bool {
    s.mode == AppMode::Daw
}

/// Keys handled before the app's shortcuts: the piano roll (when open) and the
/// arrangement's window listener.
pub fn before_app(s: &mut App, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if !song_open(s) {
        return false;
    }
    if s.drawer == Some(DrawerTab::PianoRoll) && s.song.editing.is_some() {
        if matches!(ev.key, Key::Escape) && s.pr_cancel_gesture() {
            return true;
        }
        if s.menu.is_some() {
            return false;
        }
        if tx.key_repeat() && matches!(&ev.key, Key::Text(t) if t == " ") {
            return true;
        }
        return s.pr_key(ev);
    }
    // ArrangementView's window keys (only when the timeline is visible).
    if s.drawer_maximized && s.drawer.is_some() {
        return false;
    }
    let m = &ev.mods;
    let a = match &ev.key {
        Key::Command(c) => c.eq_ignore_ascii_case(&'a'),
        Key::Text(t) => t.eq_ignore_ascii_case("a"),
        _ => false,
    };
    // `(e.metaKey || e.ctrlKey) && e.key === 'a'`.
    if crate::piano::primary(m) && a {
        s.select_all_regions();
        return true;
    }
    if m.cmd || m.ctrl || m.alt {
        return false;
    }
    match &ev.key {
        Key::Delete | Key::Backspace => {
            // Shift+Backspace clears the drum pattern when the Drums drawer is open.
            if m.shift && s.drawer == Some(DrawerTab::Drums) {
                return false;
            }
            let ctx_menu = matches!(s.menu, Some(Menu::Song(SongMenu::Region { .. })));
            if !s.song.selection.is_empty() || ctx_menu {
                s.delete_selected_regions();
                return true;
            }
            false
        }
        Key::Escape if s.menu.is_none() => {
            if !s.song.selection.is_empty() {
                s.clear_selection();
                return true;
            }
            false
        }
        _ if s.menu.is_some() => false,
        // V / C are pad keys while the Drum Rack is open; otherwise they pick timeline tools.
        _ if s.drawer != Some(DrawerTab::Drums) && is_char(ev, "v") => {
            s.song.tool = ArrTool::Pointer;
            true
        }
        _ if s.drawer != Some(DrawerTab::Drums) && is_char(ev, "c") => {
            s.song.tool = ArrTool::Cut;
            true
        }
        _ => false,
    }
}

/// Unified DAW shortcuts (after Tab / B / N).
pub fn daw_keys(s: &mut App, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if s.mode != AppMode::Daw {
        return false;
    }
    let m = &ev.mods;
    if m.cmd || m.ctrl || m.alt {
        return false;
    }
    if matches!(ev.key, Key::Escape) {
        if s.song.editing.is_some() {
            s.close_piano_roll();
            s.sync_drawer();
            return true;
        }
        if s.drawer_maximized {
            s.drawer_maximized = false;
            s.sync_drawer();
            return true;
        }
    }
    if m.shift && is_char(ev, "m") {
        s.add_marker_at_playhead();
        return true;
    }
    if is_char(ev, "]") {
        s.seek_next_marker();
        return true;
    }
    if is_char(ev, "[") {
        s.seek_previous_marker();
        return true;
    }
    if m.shift {
        return false;
    }
    if is_char(ev, " ") {
        if !tx.key_repeat() {
            s.global_toggle_play();
        }
        return true;
    }
    if is_char(ev, "r") {
        s.global_record_toggle();
        return true;
    }
    if is_char(ev, "m") {
        s.toggle_global_metronome();
        return true;
    }
    if is_char(ev, "l") {
        s.toggle_song_loop();
        return true;
    }
    if is_char(ev, "x") && s.drawer != Some(DrawerTab::Drums) {
        s.toggle_drawer(DrawerTab::Mixer);
        return true;
    }
    if matches!(ev.key, Key::Home) {
        // Return to start (phase-8 review #14, both apps).
        s.song_home();
        return true;
    }
    false
}
