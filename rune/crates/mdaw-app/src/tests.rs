//! Element-tree / `Runtime` tests (phase 7): every interaction of
//! `docs/rune-port/inventory/beat-ui.md`, driven through the real view with pointer, wheel and
//! key events, asserting the engine / doc state the TS asserts (the table in
//! `docs/rune-port/phase-7-beat-ui.md` maps each checklist line to a test).

mod harness;
mod t_a11y;
mod t_browser;
mod t_editor;
mod t_keys_menu;
mod t_lifecycle;
mod t_master;
mod t_menus;
mod t_p10_project;
mod t_p10_review;
mod t_p10_shell;
mod t_p9_designer;
mod t_p9_dialogs;
mod t_p9_packs;
mod t_p9_pages;
mod t_p9_review;
mod t_p9_samples;
mod t_pads;
mod t_perf;
mod t_piano;
mod t_shaping;
mod t_shell;
mod t_song_arr;
mod t_song_mix;
mod t_song_review;
mod t_song_sends;
mod t_song_timeline;
mod t_song_tracks;
mod t_steps;
mod t_track_io;
mod t_transport;
