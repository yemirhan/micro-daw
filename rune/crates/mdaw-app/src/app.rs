//! The app state (≙ `App.tsx` + the hooks' state) and its frame loop.

use std::collections::HashMap;
use std::time::Duration;

use mdaw_engine::engine::{EngineEvent, TransportState};
use mdaw_model::beat_helpers::{PadLayout, StepCell, StepGrid};
use mdaw_model::settings::{self as store, SettingsStore};
use mdaw_model::slicer::SliceRange;
use mdaw_model::types::{KitState, NoteRepeatRate, PadSettings};
use rune::{Live, LiveText, TextEdit, Tx, Waker};

use crate::buffers::PadBuffers;
use crate::services::{RunMode, Services};

/// `AppMode`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppMode {
    Daw,
    Samples,
    Packs,
    Settings,
    Dev,
    Tuner,
}

/// `DawView` (kept for compatibility with internal helpers; the unified DAW always shows the
/// timeline unless a bottom drawer tab is maximized).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DawView {
    Beat,
    Song,
}

/// Which contextual panel is open in the unified DAW bottom drawer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DrawerTab {
    Drums,
    PianoRoll,
    Mixer,
    Play,
}

/// The start screen's phases (`StartScreen.tsx`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum StartPhase {
    Idle,
    Starting,
    /// Exit transition running until `until` (UI clock).
    Exiting {
        until: f64,
    },
    Done,
}

/// Which popover / menu / select is open (only one at a time, like Radix's modal popovers).
#[derive(Debug, Clone, PartialEq)]
pub enum Menu {
    DrumTrack,
    Kit,
    Quantize,
    RepeatRate,
    Choke,
    Chop,
    /// The pad context menu at a window point.
    Pad {
        pad: usize,
        x: f32,
        y: f32,
        renaming: bool,
    },
    Routing,
    /// The Beat loop strip's recording options popover (count-in + overdub / replace).
    RecOptions,
    /// The TopBar's project actions menu (Save, Save As, New, Template, Open, Export).
    Project,
    /// The Song view's menus and popovers (phase 8, `crate::song::SongMenu`).
    Song(crate::song::SongMenu),
    /// Phase 9's selects and popovers (`crate::views::P9Menu`).
    P9(crate::views::P9Menu),
}

/// A press held on an on-screen pad (one at a time; released exactly once).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PadHold {
    Pointer(usize),
    Key(usize),
}

/// The open undo group of continuous pad edits (`useBeatActions.editGroupOpen`): closed by
/// `endPadEdit` or after 700 ms idle.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EditGroup {
    pub due: f64,
}

/// The step grid's gesture (`stepGesture`): a pointer drag (explicit end) or a burst of
/// wheel / key velocity nudges (closed after 400 ms idle).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum StepGesture {
    Drag,
    Burst { due: f64 },
}

/// The step grid's pointer drag (`Drag` in StepSequencer.tsx).
#[derive(Debug, Clone, PartialEq)]
pub enum StepDrag {
    Paint {
        mode: mdaw_model::beat_helpers::PaintMode,
        visited: Vec<usize>,
        grouped: bool,
    },
    Velocity {
        pad: usize,
        step: usize,
        start_y: f32,
        start_vel: f64,
        last: f64,
        grouped: bool,
    },
}

/// The pad editor's chop panel (`ChopMode`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ChopUi {
    Transients { sensitivity: f64 },
    Equal { count: usize },
}

/// A knob drag (`dragRef` + `pendingValue` in Knob.tsx).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct KnobDrag {
    pub id: crate::ui::knob::KnobId,
    pub start_value: f64,
    pub pending: f64,
}

/// A row of the sample browser being dragged onto a pad (`application/x-micro-daw-sample`).
#[derive(Debug, Clone, PartialEq)]
pub struct SampleDrag {
    pub path: String,
    pub name: String,
    /// The pad under the pointer (the "Drop to load" highlight).
    pub over: Option<usize>,
    /// Window point of the pointer (drag ghost).
    pub at: [f32; 2],
}

/// Active right-hand pane inside the split Drums bottom drawer (`Steps` is the primary
/// beat-making view; `Sound` opens the full sample trim & sound-shaping editor for the
/// selected pad).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DrumPane {
    #[default]
    Steps,
    Sound,
}

/// The beat view's own UI state (BeatView / PadGrid / PadEditor / StepSequencer locals).
pub struct BeatUi {
    pub layout: PadLayout,
    pub grid: StepGrid,
    pub show_keys: bool,
    /// Right-hand pane in the split Drums bottom drawer (`Steps` vs `Sound`).
    pub pane: DrumPane,
    /// Filter the step grid to pads with active steps (plus the selected pad).
    pub steps_active_only: bool,
    /// Order the step grid A1-first (true) instead of B8-first (false).
    pub steps_a1_first: bool,
    pub chop: ChopUi,
    /// Slices of the open chop panel (recomputed while it's open).
    pub slices: Vec<SliceRange>,
    pub hold: Option<PadHold>,
    /// Active multi-touch pad contacts (finger id → pad index).
    pub touch_pads: HashMap<u64, usize>,
    /// Touch-friendly velocity drag toggle in the step sequencer (acts like holding Alt).
    pub vel_mode: bool,
    pub step_focus: StepCell,
    pub step_kb_focus: bool,
    pub step_drag: Option<StepDrag>,
    /// The live-region text of the focused step cell (empty until used by keyboard).
    pub step_announce: String,
    pub trim_drag: Option<bool>,
    pub knob_drag: Option<KnobDrag>,
    /// The pad editor's open sound-shaping section.
    pub shape_tab: crate::ui::beat::shaping::ShapeTab,
    /// The envelope display's handle being dragged.
    pub env_drag: Option<crate::ui::beat::shaping::EnvHandle>,
    pub bpm_drag: Option<(f32, f64, bool)>,
    pub bpm_edit: Option<TextEdit>,
    /// Where the BPM field's late writes go once its draft is gone.
    pub bpm_scratch: TextEdit,
    pub kit_name: TextEdit,
    pub rename: TextEdit,
    pub drop_over: Option<usize>,
}

/// The note-repeat service's UI mirror (`useNoteRepeat`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NoteRepeat {
    pub enabled: bool,
    pub rate: NoteRepeatRate,
}

/// Values the frame loop moves without re-running the view.
pub struct LiveValues {
    /// Hit-light opacity per pad.
    pub flash: Vec<Live<f32>>,
    /// Press scale per pad.
    pub scale: Vec<Live<f32>>,
    /// Step-grid playhead: x offset and opacity.
    pub playhead_px: Live<[f32; 2]>,
    pub playhead_on: Live<f32>,
    /// "bar.beat" of the loop position LCD.
    pub loop_pos: LiveText,
    last_step: Option<i64>,
}

/// Everything the view reads (one state, like `App.tsx` + its hooks).
pub struct App {
    pub svc: Services,
    pub start: StartPhase,
    pub start_error: Option<String>,
    pub mode: AppMode,
    pub view: DawView,
    /// The active bottom drawer tab in the unified DAW (None = collapsed to the 36px bar).
    pub drawer: Option<DrawerTab>,
    /// True when the active bottom drawer expands to fill the DAW area above it.
    pub drawer_maximized: bool,
    /// The last non-None drawer tab (reopened when clicking the expand chevron).
    pub last_drawer: DrawerTab,
    /// The last edited MIDI region `(track_id, region_id)` for reopening Piano Roll.
    pub last_edited: Option<(String, String)>,
    /// Tracks external mutations to `song.editing` / `song.show_mixer` / `dock_open` / `view`
    /// so non-owned modules stay in sync with `drawer`.
    drawer_sync: DrawerSync,
    pub browser_open: bool,
    pub sidebar_open: bool,
    pub menu: Option<Menu>,
    pub beat: BeatUi,
    pub repeat: NoteRepeat,
    pub live: LiveValues,
    /// Pad buffers the view loads lazily (interior mutability: views read `&App`).
    pub buffers: std::cell::RefCell<PadBuffers>,
    pub clipboard: Option<PadSettings>,
    pub user_kits: Vec<KitState>,
    pub edit_group: Option<EditGroup>,
    pub step_gesture: Option<StepGesture>,
    pub sample_drag: Option<SampleDrag>,
    pub browser: crate::ui::browser::BrowserState,
    pub dock_open: bool,
    /// The Song view (phase 8): arrangement, piano roll, mixer, dock state.
    pub song: crate::song::SongUi,
    /// Computer-key pads held (key → pad).
    pub held_keys: HashMap<String, usize>,
    /// Musical typing (Ableton's "computer MIDI keyboard"): the letter rows play notes on the
    /// track the keys play, Z / X shift the octave (`keys::piano_key`). Off at launch.
    pub key_piano: bool,
    /// Octaves from middle C for the A key.
    pub key_piano_octave: i32,
    /// Musical-typing notes held (key → MIDI note).
    pub key_notes: HashMap<String, i64>,
    /// The checkmarks the native menu bar shows (`menu::sync`); None before it is first set.
    pub menu_checks: Option<crate::menu::Checks>,
    /// Doc version of the last load / save (`isDirty` = the doc changed since).
    pub clean_version: u64,
    /// `MDAW_SMOKE` scripted run state.
    pub smoke: Option<crate::smoke::Smoke>,
    /// The last pad flash (pad, peak light opacity), for tests.
    pub last_flash: Option<(usize, f32)>,
    /// The live instrument's preset (name, category label) for the top bar.
    pub preset: (String, &'static str),
    /// The step grid's cell width and row height (set by the view, read by the playhead).
    pub steps_geometry: std::cell::Cell<(f32, f32)>,
    /// The trim waveform's width (set by the view, read by the handle drags).
    pub trim_width: std::cell::Cell<f32>,
    /// UI clock (seconds; virtual in headless runs).
    pub now: f64,
    pub waker: Option<Waker>,
    /// Signature of what the view shows from the engine (re-render when it changes).
    seen: Seen,
    /// The focused element's key path at the last frame (blur / focus changes are derived from
    /// it: Rune has no per-element blur event).
    pub focus_seen: Option<String>,
    /// What was on screen at the last frame (leaving runs the TS unmount cleanups).
    shown: Shown,
    /// The on-screen keyboard note under the captured pointer (glissando).
    pub dock_note: Option<i64>,
    /// Active multi-touch keyboard contacts (finger id → MIDI note).
    pub touch_notes: HashMap<u64, i64>,
    font_smoothing_set: bool,
    /// Quit / close cleanups ran.
    pub shut_down: bool,
    /// When an open plugin editor's state is next read into the project (`crate::track_io`).
    pub(crate) plugin_state_due: f64,
    /// The plugin manager's version the view was last built for.
    pub(crate) plugins_seen: u64,
    /// Takes recorded in this session (their names count up).
    pub(crate) take_counter: u32,
    /// Phase 9: Samples / Packs / Settings / Developer pages, dialogs, synth editor, Live FX.
    pub p9: crate::views::Views,
    /// The Tuner page.
    pub tuner: crate::tuner::TunerUi,
    /// Phase 10: the project file (path, recent list, unsaved prompt, load report, title).
    pub project: crate::project::ProjectUi,
    /// Phase 10: the app shell (update check, Electron settings import note).
    pub shell: crate::shell::Shell,
    /// Project and recovery file IO (inline headless, a worker thread in a window run).
    pub io: crate::io::IoWorker,
    /// Where generated / processed timeline samples are copied for recovery (window runs;
    /// None = not copied).
    pub recovery_dir: Option<std::path::PathBuf>,
    /// Their recovery copies by sample id.
    pub recovery_assets: crate::recovery::Assets,
}

#[derive(Debug, Clone, PartialEq)]
struct DrawerSync {
    editing: Option<(String, String)>,
    show_mixer: bool,
    dock_open: bool,
    view: DawView,
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct Shown {
    beat: bool,
    browser: bool,
    dock_keys: bool,
}

#[derive(Debug, Clone, Default, PartialEq)]
struct Seen {
    doc: u64,
    kit: u64,
    packs: u64,
    count_in: u32,
    state: Option<TransportState>,
    recording: bool,
    can_undo: bool,
    can_redo: bool,
    devices: usize,
    active_notes: Vec<i64>,
    buffers: u64,
}

pub const EDIT_IDLE: f64 = 0.7;
pub const STEP_BURST_IDLE: f64 = 0.4;

fn read_layout(s: &SettingsStore) -> PadLayout {
    PadLayout::from_label(store::read_beat_pad_layout(s)).unwrap_or(PadLayout::FourByFour)
}

fn read_grid(s: &SettingsStore) -> StepGrid {
    StepGrid::from_label(store::read_beat_step_grid(s)).unwrap_or(StepGrid::S16)
}

impl App {
    /// The app over `settings` (persisted preferences are read from it).
    pub fn with_settings(mode: RunMode, settings: SettingsStore) -> Self {
        let layout = read_layout(&settings);
        let grid = read_grid(&settings);
        let show_keys = store::read_beat_key_hints(&settings);
        let browser_open = if cfg!(target_os = "ios") {
            false
        } else {
            store::read_browser_open(&settings)
        };
        let user_kits = store::read_kits(&settings, crate::actions::normalize_stored_kit);
        let browser = crate::ui::browser::BrowserState::new(&settings);
        let song = crate::song::SongUi::new(
            store::read_dock_pad_bank(&settings) == store::PadBank::B,
            crate::piano::PianoUi::new(store::read_piano_roll_prefs(&settings)),
        );
        let project = crate::project::ProjectUi::new(&settings);
        let tuner = crate::tuner::TunerUi::new(&settings);
        let mut svc = Services::new(mode, settings);
        let preset = preset_label(&mut svc);
        let p9 = crate::views::Views::new(&mut svc, mode == RunMode::Headless);
        let clean_version = svc.engine.doc().state_version();
        let selected = svc.engine.doc().get_selected_pad();
        let mut app = Self {
            svc,
            start: StartPhase::Idle,
            start_error: None,
            mode: AppMode::Daw,
            view: DawView::Song,
            drawer: Some(DrawerTab::Drums),
            drawer_maximized: false,
            last_drawer: DrawerTab::Drums,
            last_edited: None,
            drawer_sync: DrawerSync {
                editing: None,
                show_mixer: false,
                dock_open: false,
                view: DawView::Song,
            },
            browser_open,
            sidebar_open: false,
            menu: None,
            beat: BeatUi {
                layout,
                grid,
                show_keys,
                pane: DrumPane::Steps,
                steps_active_only: false,
                steps_a1_first: true,
                chop: ChopUi::Transients { sensitivity: 0.5 },
                slices: Vec::new(),
                hold: None,
                touch_pads: HashMap::new(),
                vel_mode: false,
                step_focus: StepCell {
                    pad: selected,
                    step: 0,
                },
                step_kb_focus: false,
                step_drag: None,
                step_announce: String::new(),
                trim_drag: None,
                knob_drag: None,
                shape_tab: Default::default(),
                env_drag: None,
                bpm_drag: None,
                bpm_edit: None,
                bpm_scratch: TextEdit::new(""),
                kit_name: TextEdit::new(""),
                rename: TextEdit::new(""),
                drop_over: None,
            },
            repeat: NoteRepeat {
                enabled: false,
                rate: NoteRepeatRate::R16,
            },
            live: LiveValues {
                flash: (0..16).map(|_| Live::new(0.0f32)).collect(),
                scale: (0..16).map(|_| Live::new(1.0f32)).collect(),
                playhead_px: Live::new([0.0, 0.0]),
                playhead_on: Live::new(0.0),
                loop_pos: LiveText::new("1.1"),
                last_step: None,
            },
            buffers: std::cell::RefCell::new(PadBuffers::new(mode == RunMode::Headless)),
            clipboard: None,
            user_kits,
            edit_group: None,
            step_gesture: None,
            sample_drag: None,
            browser,
            dock_open: false,
            song,
            held_keys: HashMap::new(),
            menu_checks: None,
            key_piano: false,
            key_piano_octave: 0,
            key_notes: HashMap::new(),
            preset,
            clean_version,
            last_flash: None,
            smoke: (mode == RunMode::Window && crate::smoke::enabled()).then(Default::default),
            steps_geometry: std::cell::Cell::new((18.0, 14.0)),
            trim_width: std::cell::Cell::new(1.0),
            now: 0.0,
            waker: None,
            seen: Seen::default(),
            focus_seen: None,
            shown: Shown::default(),
            dock_note: None,
            touch_notes: HashMap::new(),
            font_smoothing_set: false,
            shut_down: false,
            plugin_state_due: 0.0,
            plugins_seen: 0,
            take_counter: 0,
            p9,
            tuner,
            project,
            shell: crate::shell::Shell::default(),
            io: crate::io::IoWorker::new(true),
            recovery_dir: None,
            recovery_assets: Default::default(),
        };
        if mode == RunMode::Window {
            // Desktop launch lands directly in the ready-to-play DAW instead of a click gate;
            // headless runs stay in StartPhase::Idle so `--scene start` and start tests work.
            app.start_session();
            app.start = StartPhase::Done;
        }
        app
    }

    /// The window app: settings from the data folder (phase 10: [`App::window_with`]).
    pub fn window() -> Self {
        Self::window_with(None)
    }

    /// A headless app (snapshots, tests): in-memory settings, offline engine.
    pub fn headless() -> Self {
        Self::with_settings(RunMode::Headless, SettingsStore::in_memory())
    }

    pub fn started(&self) -> bool {
        !matches!(self.start, StartPhase::Idle | StartPhase::Starting)
    }

    pub fn transport(&self) -> TransportState {
        self.svc.engine.get_state()
    }

    /// `transportState !== 'stopped'`.
    pub fn playing(&self) -> bool {
        self.transport() != TransportState::Stopped
    }

    pub fn count_in(&self) -> u32 {
        self.svc.engine.get_count_in_remaining()
    }

    pub fn loop_recording(&self) -> bool {
        self.svc.engine.doc().is_loop_recording()
    }

    // --- start screen ----------------------------------------------------------------------

    /// `StartScreen.start` + `handleStart`.
    pub fn start_session(&mut self) {
        if self.start != StartPhase::Idle {
            return;
        }
        self.start = StartPhase::Starting;
        self.start_error = None;
        // MIDI failing to enable does not fail the start (webmidi's enable is caught in the TS).
        let _ = self.svc.start_session();
        self.start = StartPhase::Exiting {
            until: self.now + 0.38,
        };
    }

    // --- frame loop ------------------------------------------------------------------------

    /// `poll`: engine, MIDI and packs work of one frame, timers, live values. True when the
    /// view must re-run.
    pub fn poll(&mut self, now: f64, tx: &mut Tx) -> bool {
        self.now = now;
        let mut changed = false;
        if !self.font_smoothing_set {
            // `-webkit-font-smoothing: antialiased` on <body>: Chromium on macOS draws the
            // app's text without CoreText's smoothing dilation (Rune's macOS default is On).
            tx.set_font_smoothing(rune::FontSmoothing::Off);
            self.font_smoothing_set = true;
        }
        changed |= self.track_focus(tx.focused().map(str::to_owned));
        changed |= self.sync_drawer();
        changed |= self.track_shown();
        changed |= self.settle_song_gestures();
        if let StartPhase::Exiting { until } = self.start
            && now >= until
        {
            self.start = StartPhase::Done;
            changed = true;
        }
        self.svc.advance(now);
        for e in self.svc.engine.take_ui_events() {
            if let EngineEvent::PadHit { pad, velocity, .. } = e {
                self.flash(pad, velocity);
            }
        }
        changed |= self.svc.pump_midi();
        changed |= self.tuner_poll(now);
        changed |= self.svc.pump_audio_io();
        changed |= self.collect_takes();
        changed |= self.plugins_poll(now);
        changed |= self.svc.pump_packs();
        changed |= self.buffers.get_mut().poll();
        changed |= self.browser.poll();
        changed |= self.timers(now);
        if self.mode == AppMode::Daw {
            changed |= self.song_poll();
        }
        changed |= self.p9_poll(now);
        changed |= self.shell_poll(tx);
        changed |= self.autosave_tick(now);
        self.update_live();
        let seen = self.seen_now();
        if seen != self.seen {
            if seen.doc != self.seen.doc {
                // An undo, a removed track or another project took plugins away.
                self.retain_plugins();
            }
            self.seen = seen;
            changed = true;
            self.request_catalog_while_missing();
        }
        // Keep frames coming while something moves on its own.
        let busy = self.playing()
            || self.count_in() > 0
            || self.svc.packs.busy()
            || self.buffers.borrow().loading()
            || self.browser.loading
            || matches!(self.start, StartPhase::Exiting { .. })
            || self.edit_group.is_some()
            || matches!(self.step_gesture, Some(StepGesture::Burst { .. }))
            || (self.mode == AppMode::Daw
                && (self.drawer == Some(DrawerTab::Mixer)
                    || self.song.show_mixer
                    || (self.song.editing.is_some() && !self.song.piano.did_fit)))
            || self.shell.updater.busy()
            || self.io.inflight > 0
            || self.svc.audio_io.is_listening()
            || self.p9_busy();
        if busy {
            tx.wake_after(Duration::from_millis(16));
        } else {
            tx.wake_after(Duration::from_millis(100));
        }
        changed
    }

    fn seen_now(&self) -> Seen {
        let doc = self.svc.engine.doc();
        let um = doc.undo_manager();
        Seen {
            doc: doc.state_version(),
            kit: doc.kit_version(),
            packs: self.svc.packs.version(),
            count_in: self.count_in(),
            state: Some(self.transport()),
            recording: doc.is_loop_recording(),
            can_undo: um.can_undo(),
            can_redo: um.can_redo(),
            devices: self.svc.midi.host.devices().len(),
            active_notes: self.active_notes(),
            buffers: self.buffers.borrow().version(),
        }
    }

    /// Held notes for the live readouts (TopBar, dock).
    pub fn active_notes(&self) -> Vec<i64> {
        let mut notes: Vec<i64> = self
            .svc
            .midi
            .host
            .shared()
            .lock()
            .router
            .active_notes()
            .iter()
            .map(|n| n.note)
            .collect();
        notes.sort_unstable();
        notes.dedup();
        notes
    }

    /// Undo-group idle timers (`setTimeout` in the hooks).
    fn timers(&mut self, now: f64) -> bool {
        let mut changed = false;
        if let Some(g) = self.edit_group
            && now >= g.due
        {
            self.end_pad_edit();
            changed = true;
        }
        if let Some(StepGesture::Burst { due }) = self.step_gesture
            && now >= due
        {
            self.end_step_gesture();
            changed = true;
        }
        changed
    }

    /// The pad flash (PadGrid's `flash`): light `0.35 + 0.6 v` → 0 over 260 ms, scale
    /// 0.965 → 1 over 140 ms.
    pub fn flash(&mut self, pad: usize, velocity: f64) {
        let v = if velocity > 1.0 {
            velocity / 127.0
        } else {
            velocity
        }
        .clamp(0.25, 1.0) as f32;
        self.last_flash = Some((pad, 0.35 + 0.6 * v));
        if let Some(l) = self.live.flash.get(pad) {
            l.snap(0.35 + 0.6 * v);
            l.set(0.0);
        }
        if let Some(s) = self.live.scale.get(pad) {
            s.snap(0.965);
            s.set(1.0);
        }
    }

    /// Playhead + loop position, from the engine position (no view re-run).
    fn update_live(&mut self) {
        let doc = self.svc.engine.doc();
        let bars = doc.get_loop_settings().bars as f64;
        let start = self.pattern_start();
        let playing = self.playing();
        let pos = self.svc.engine.get_position();
        if playing {
            let len = bars * 4.0;
            let rel = ((pos - start) % len + len) % len;
            self.live.loop_pos.set(format!(
                "{}.{}",
                (rel / 4.0).floor() as i64 + 1,
                (rel % 4.0).floor() as i64 + 1
            ));
        } else {
            self.live.loop_pos.set("1.1");
        }
        let sb = mdaw_model::beat_helpers::step_beats_for(self.beat.grid);
        let step = if playing {
            mdaw_model::beat_helpers::playhead_step(pos, start, bars * 4.0, sb)
                .map(|s| s.floor() as i64)
        } else {
            None
        };
        if step != self.live.last_step {
            self.live.last_step = step;
            match step {
                Some(s) => {
                    self.live.playhead_on.snap(1.0);
                    let (cell_w, _) = self.steps_geometry.get();
                    self.live.playhead_px.snap([s as f32 * cell_w, 0.0]);
                }
                None => {
                    self.live.playhead_on.snap(0.0);
                }
            }
        }
    }

    /// The current playhead step (None = hidden), for tests.
    pub fn playhead(&self) -> Option<i64> {
        self.live.last_step
    }

    /// `patternStartBeat = loopMarkers.start ?? patternRegion.start ?? 0`.
    pub fn pattern_start(&self) -> f64 {
        let doc = self.svc.engine.doc();
        if let Some(m) = doc.get_loop_markers() {
            return m.start_beat;
        }
        doc.get_active_drum_track_id()
            .and_then(|id| doc.get_pattern_region(&id).map(|r| r.start_beat))
            .unwrap_or(0.0)
    }

    /// Writes a preference (errors ignored, like the TS `writePref`).
    pub fn with_settings_mut(&mut self, f: impl FnOnce(&mut SettingsStore)) {
        f(&mut self.svc.settings.borrow_mut());
    }
}

/// The live preset's name and category label (`PRESET_CATEGORIES`).
pub fn preset_label(svc: &mut Services) -> (String, &'static str) {
    use mdaw_engine::synth::presets::PRESET_CATEGORIES;
    let p = svc.engine.live().current_preset();
    let m = p.meta();
    let cat = PRESET_CATEGORIES
        .iter()
        .find(|c| c.0 == m.category)
        .map_or("Sound", |c| c.1);
    (m.name.clone(), cat)
}

impl App {
    /// `project.isDirty`.
    /// Unsaved changes: the doc changed since the last save, or the Sound Designer's draft has
    /// edits (they go into the project when it is saved; review finding 2).
    pub fn dirty(&self) -> bool {
        self.svc.engine.doc().state_version() != self.clean_version
            || self.p9.designer.draft_dirty()
    }

    pub fn toggle_menu(&mut self, m: Menu) {
        if self.menu.as_ref() == Some(&m) {
            self.close_menu();
        } else {
            self.menu = Some(m);
        }
    }

    pub fn close_menu(&mut self) {
        if self.menu == Some(Menu::Chop) {
            self.beat.slices.clear();
        }
        self.menu = None;
    }

    /// `switchMode`: `allNotesOff()` on every change.
    pub fn switch_mode(&mut self, mode: AppMode) {
        if mode == self.mode {
            return;
        }
        self.svc.with_router(|r, out| r.all_notes_off(out));
        self.mode = mode;
        self.menu = None;
    }

    /// `useAudioInput.toggleMute`.
    pub fn toggle_mute(&mut self) {
        self.svc.with_router(|r, out| {
            let m = r.muted();
            r.set_muted(!m, out);
        });
    }

    /// Commits the typed BPM (`parseFloat`, clamp + round; invalid → discarded).
    pub fn commit_bpm(&mut self) {
        let Some(edit) = self.beat.bpm_edit.take() else {
            return;
        };
        if let Ok(v) = edit.text.trim().parse::<f64>()
            && v.is_finite()
        {
            self.set_bpm(crate::ui::beat::transport::clamp_bpm(v));
        }
    }

    /// Per-frame focus comparison (the DOM's `blur` / `focusout`): the BPM draft commits when
    /// its field loses focus (`onBlur={commit}`), the step grid's keyboard ring hides when the
    /// grid does (`:focus-visible`), and a pad held with Enter / Space is released when focus
    /// leaves it (the TS releases on `blur`). True when the view must re-run.
    pub fn track_focus(&mut self, focused: Option<String>) -> bool {
        if focused == self.focus_seen {
            return false;
        }
        let prev = std::mem::replace(&mut self.focus_seen, focused);
        let leaf = |k: &Option<String>| {
            k.as_deref()
                .map(|k| k.rsplit('/').next().unwrap_or(k).to_owned())
                .unwrap_or_default()
        };
        let (was, now) = (leaf(&prev), leaf(&self.focus_seen));
        let mut changed = false;
        if was == "bpm-input" && now != "bpm-input" && self.beat.bpm_edit.is_some() {
            self.commit_bpm();
            changed = true;
        }
        // The group rename commits on blur (trimmed, non-empty; Escape already dropped it).
        if was == "group-rename" && now != "group-rename" && self.song.group_rename.is_some() {
            self.commit_group_rename();
            changed = true;
        }
        // Phase 9 fields: the sample name commits, Start / End show the applied trim.
        changed |= self.p9_blur(&was, &now);
        if self.beat.step_kb_focus && now != "step-grid" {
            self.beat.step_kb_focus = false;
            changed = true;
        }
        if let Some(PadHold::Key(p)) = self.beat.hold
            && now != format!("pad-{p}")
        {
            self.release_pad_hold();
            changed = true;
        }
        changed
    }

    /// What is on screen now (the components the TS mounts).
    fn shown_now(&self) -> Shown {
        let daw = self.started() && self.mode == AppMode::Daw;
        let beat = daw && self.drawer == Some(DrawerTab::Drums);
        Shown {
            beat,
            browser: daw && self.browser_open,
            dock_keys: daw && self.drawer == Some(DrawerTab::Play) && self.song.dock.show_keys,
        }
    }

    /// Runs the unmount cleanups of what left the screen since the last frame: the Beat view
    /// releases its held pads (pointer, Enter / Space, computer keys), the browser stops its
    /// preview (pending decode included: `stop_preview` drops its token), the dock keyboard
    /// releases its note.
    pub fn track_shown(&mut self) -> bool {
        let now = self.shown_now();
        let was = std::mem::replace(&mut self.shown, now);
        let mut changed = false;
        if was.beat && !now.beat {
            self.release_pad_hold();
            self.release_held_keys();
            changed = true;
        }
        if was.browser && !now.browser {
            self.svc.packs.stop_preview(&mut self.svc.engine);
            self.browser.preview = None;
            changed = true;
        }
        if was.dock_keys && !now.dock_keys {
            self.release_dock_note();
            changed = true;
        }
        changed
    }

    /// `useCatalogWhile(missing.length > 0)`: the catalog (pack names, availability) loads as
    /// soon as the active kit references a pack that is not installed.
    fn request_catalog_while_missing(&mut self) {
        let snap = self.svc.packs.snapshot();
        if snap.store.catalog.is_some() || snap.store.installed_stamps.is_none() {
            return;
        }
        let kit = self.kit();
        if !crate::ui::beat::packs::missing_packs(self, &kit.pads).is_empty() {
            self.svc.packs.load_catalog(false);
        }
    }

    /// Releases the on-screen keyboard's notes (pointer up / left the keys / unmount / blur).
    pub fn release_dock_note(&mut self) {
        if let Some(n) = self.dock_note.take() {
            self.svc.with_router(|r, out| r.note_off(n, out));
        }
        let mut held: Vec<i64> = self.touch_notes.drain().map(|(_, n)| n).collect();
        held.sort_unstable();
        held.dedup();
        for n in held {
            self.svc.with_router(|r, out| r.note_off(n, out));
        }
    }

    /// App quit (Electron's `before-quit` / `will-quit`; also the macOS window close that
    /// follows a quit): the typed BPM commits, held notes are released, the transport stops,
    /// a project write in flight finishes (at most 5 s), the recovery checkpoint is written and
    /// waited for, a running export finishes or is cancelled (`App::finish_export_for_quit`),
    /// and running pack installs pause (staging kept). Runs once, with or without a window.
    pub fn shutdown(&mut self) {
        if self.shut_down {
            return;
        }
        self.shut_down = true;
        for d in self.io.drain(Duration::from_secs(5)) {
            d(self);
        }
        self.stop_for_close();
        self.svc.plugins.0.borrow_mut().close_editors();
        self.finish_export_for_quit(Duration::from_secs(10));
        let _ = self.svc.packs.pause_for_quit();
        self.shell.quit_paused = true;
        self.svc.settings.borrow().wait_idle(Duration::from_secs(5));
    }

    /// Releases any held on-screen pad presses (pointer, keyboard, or multi-touch), once each.
    pub fn release_pad_hold(&mut self) {
        if let Some(h) = self.beat.hold.take() {
            let pad = match h {
                PadHold::Pointer(p) | PadHold::Key(p) => p,
            };
            self.svc.drum_release(pad);
        }
        let mut held: Vec<usize> = self.beat.touch_pads.drain().map(|(_, p)| p).collect();
        held.sort_unstable();
        held.dedup();
        for pad in held {
            self.svc.drum_release(pad);
        }
    }

    /// Opens the OS file picker for audio samples and loads the chosen file onto `pad`.
    pub fn pick_pad_sample(&mut self, pad: usize, tx: &mut Tx) {
        let options = rune::FileDialogOptions {
            title: format!(
                "Load Sample onto Pad {}",
                mdaw_model::beat_helpers::pad_label(pad)
            ),
            directory: None,
            file_name: None,
            filters: vec![(
                "Audio".into(),
                ["wav", "mp3", "flac", "ogg", "m4a", "aiff", "aif", "aac"]
                    .iter()
                    .map(|s| (*s).to_owned())
                    .collect(),
            )],
            ..Default::default()
        };
        tx.open_file(
            options,
            move |s: &mut App, r: rune::FileDialogResult, _tx: &mut Tx| {
                if let Ok(Some(p)) = r {
                    let path = p.to_string_lossy().into_owned();
                    let name = mdaw_model::paths::display_name(
                        &p.file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_default(),
                    );
                    s.assign_file(pad, &path, &name);
                    s.select_pad(pad);
                }
            },
        );
    }

    // --- unified bottom drawer ---------------------------------------------------------------

    fn is_editable_midi_region(&self, track: &str, region: &str) -> bool {
        self.find_track(track)
            .and_then(|t| t.regions.iter().find(|r| r.id == region))
            .is_some_and(|r| r.audio.is_none())
    }

    /// The MIDI region to open when clicking the Piano Roll tab: currently editing, selected
    /// MIDI region, last edited region, or the first MIDI region in the project.
    pub fn pick_piano_region(&self) -> Option<(String, String)> {
        if let Some((t, r)) = &self.song.editing
            && self.is_editable_midi_region(t, r)
        {
            return Some((t.clone(), r.clone()));
        }
        for (r, t) in &self.song.selection {
            if self.is_editable_midi_region(t, r) {
                return Some((t.clone(), r.clone()));
            }
        }
        if let Some((t, r)) = &self.last_edited
            && self.is_editable_midi_region(t, r)
        {
            return Some((t.clone(), r.clone()));
        }
        for t in self.tracks() {
            if let Some(r) = t.regions.iter().find(|r| r.audio.is_none()) {
                return Some((t.id.clone(), r.id.clone()));
            }
        }
        None
    }

    /// True when the Piano Roll drawer tab can open a MIDI region (or already has one open).
    pub fn can_open_piano_drawer(&self) -> bool {
        self.pick_piano_region().is_some()
    }

    fn sync_drawer_mirrors(&mut self) {
        if let Some(tab) = self.drawer {
            self.last_drawer = tab;
        } else {
            self.drawer_maximized = false;
        }
        self.song.show_mixer = self.drawer == Some(DrawerTab::Mixer);
        self.dock_open = self.drawer == Some(DrawerTab::Play);
        if self.drawer != Some(DrawerTab::PianoRoll) {
            if let Some(ed) = self.song.editing.take() {
                self.last_edited = Some(ed);
            }
        } else if let Some(ed) = &self.song.editing {
            self.last_edited = Some(ed.clone());
        }
        self.view = if self.drawer_maximized && self.drawer == Some(DrawerTab::Drums) {
            DawView::Beat
        } else {
            DawView::Song
        };
        self.drawer_sync = DrawerSync {
            editing: self.song.editing.clone(),
            show_mixer: self.song.show_mixer,
            dock_open: self.dock_open,
            view: self.view,
        };
    }

    /// Reconciles direct writes to `song.editing`, `song.show_mixer`, `dock_open`, or `view`
    /// (from non-owned modules or tests) with `drawer` and `drawer_maximized`.
    pub fn sync_drawer(&mut self) -> bool {
        let mut changed = false;
        if self.song.editing != self.drawer_sync.editing {
            if let Some(ed) = self.song.editing.clone() {
                self.last_edited = Some(ed);
                self.drawer = Some(DrawerTab::PianoRoll);
            } else if self.drawer == Some(DrawerTab::PianoRoll) {
                self.drawer = None;
                self.drawer_maximized = false;
            }
            self.sync_drawer_mirrors();
            changed = true;
        } else if self.song.show_mixer != self.drawer_sync.show_mixer {
            if self.song.show_mixer {
                self.drawer = Some(DrawerTab::Mixer);
            } else if self.drawer == Some(DrawerTab::Mixer) {
                self.drawer = None;
                self.drawer_maximized = false;
            }
            self.sync_drawer_mirrors();
            changed = true;
        } else if self.dock_open != self.drawer_sync.dock_open {
            if self.dock_open {
                self.drawer = Some(DrawerTab::Play);
            } else if self.drawer == Some(DrawerTab::Play) {
                self.drawer = None;
                self.drawer_maximized = false;
            }
            self.sync_drawer_mirrors();
            changed = true;
        } else if self.view != self.drawer_sync.view {
            if self.view == DawView::Beat {
                self.drawer = Some(DrawerTab::Drums);
                self.drawer_maximized = true;
            } else {
                self.drawer_maximized = false;
            }
            self.sync_drawer_mirrors();
            changed = true;
        }
        changed
    }

    pub fn set_drawer(&mut self, tab: Option<DrawerTab>) {
        self.drawer = tab;
        if tab.is_none() {
            self.drawer_maximized = false;
        }
        self.sync_drawer_mirrors();
    }

    pub fn open_drums_drawer(&mut self) {
        self.set_drawer(Some(DrawerTab::Drums));
    }

    pub fn open_mixer_drawer(&mut self) {
        self.set_drawer(Some(DrawerTab::Mixer));
    }

    pub fn open_play_drawer(&mut self) {
        self.set_drawer(Some(DrawerTab::Play));
    }

    pub fn open_piano_drawer(&mut self) {
        if self.song.editing.is_none()
            && let Some((t, r)) = self.pick_piano_region()
        {
            self.open_piano_roll(&t, &r);
        }
        if self.song.editing.is_some() {
            self.set_drawer(Some(DrawerTab::PianoRoll));
        }
    }

    pub fn toggle_drawer(&mut self, tab: DrawerTab) {
        if self.drawer == Some(tab) {
            self.set_drawer(None);
        } else if tab == DrawerTab::PianoRoll {
            self.open_piano_drawer();
        } else {
            self.set_drawer(Some(tab));
        }
    }

    pub fn toggle_drawer_collapse(&mut self) {
        if self.drawer.is_some() {
            self.set_drawer(None);
        } else {
            let target = self.last_drawer;
            if target == DrawerTab::PianoRoll {
                self.open_piano_drawer();
                if self.drawer.is_none() {
                    self.open_drums_drawer();
                }
            } else {
                self.set_drawer(Some(target));
            }
        }
    }

    pub fn toggle_drawer_maximized(&mut self) {
        if self.drawer.is_none() {
            self.open_drums_drawer();
            self.drawer_maximized = true;
        } else {
            self.drawer_maximized = !self.drawer_maximized;
        }
        self.sync_drawer_mirrors();
    }

    // --- unified global transport ------------------------------------------------------------

    /// True when the Drum Rack drawer is active and no arrangement track is armed: Play loops
    /// the drum pattern, Record runs drum loop recording, and Metronome controls the loop click.
    /// As soon as any track is armed or the Drum Rack drawer is closed, global transport plays
    /// and records the arrangement timeline.
    pub fn drums_loop_mode(&self) -> bool {
        self.drawer == Some(DrawerTab::Drums) && self.svc.engine.doc().armed_track_ids().is_empty()
    }

    pub fn is_any_recording(&self) -> bool {
        self.song_state() == TransportState::Recording
            || self.loop_recording()
            || self.count_in() > 0
    }

    pub fn global_play(&mut self) {
        if self.is_any_recording() {
            return;
        }
        if self.drums_loop_mode() {
            self.svc.engine.play_pattern();
        } else {
            self.song_play();
        }
    }

    pub fn global_stop(&mut self) {
        if self.loop_recording() || self.count_in() > 0 {
            self.svc.engine.stop_loop_recording();
        }
        self.song_stop();
    }

    pub fn global_toggle_play(&mut self) {
        if !self.playing() && !self.loop_recording() && self.count_in() == 0 {
            self.global_play();
        } else {
            self.global_stop();
        }
    }

    pub fn global_record_toggle(&mut self) {
        if self.loop_recording() || self.count_in() > 0 {
            self.svc.engine.stop_loop_recording();
        } else if self.song_state() == TransportState::Recording {
            self.svc.engine.stop_recording_to_track();
        } else if self.drums_loop_mode() {
            self.toggle_record();
        } else {
            self.song_r_key();
        }
    }

    pub fn metronome_on(&self) -> bool {
        if self.drums_loop_mode() {
            self.svc.engine.doc().get_loop_settings().metronome
        } else {
            self.svc.engine.is_metronome_enabled()
        }
    }

    pub fn toggle_global_metronome(&mut self) {
        if self.drums_loop_mode() {
            self.toggle_loop_metronome();
        } else {
            self.toggle_song_metronome();
        }
    }
}
