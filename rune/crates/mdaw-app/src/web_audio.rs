//! Web spike (wasm32 only): audio in the browser.
//!
//! There are two builds. With shared memory (`build.sh --threads`: `target_feature =
//! "atomics"`) the engine core runs on the browser's audio thread: see `audio_thread`, and
//! "On the audio thread" below. Without it the core stays on the main thread:
//!
//! **Output.** The web build runs the headless services, whose [`Driver::Offline`] renders the
//! engine core on the UI thread and used to discard the output. Here each rendered quantum is
//! collected and handed, once per poll, to a sink the page installs (`mdaw-web` posts the blocks
//! to an AudioWorklet that plays them from a FIFO). The worklet reports its queue every few
//! milliseconds ([`output_report`]), which wakes Rune; the next poll renders just what brings
//! the queue back to its target ([`quanta_wanted`]; the target follows Settings → Buffer size). So the audio clock paces the engine
//! (not the UI clock, as in a headless run) and the queue cannot grow: the output latency is
//! the target, whatever the main thread did before.
//!
//! **Devices.** The page enumerates the browser's audio devices
//! (`navigator.mediaDevices.enumerateDevices`) and reports them with [`set_devices_json`]; the
//! Settings page and the track input menus list them like cpal's. The chosen output device and
//! channel pair go back to the page ([`PageHooks::set_output`]: `AudioContext.setSinkId`, the
//! worklet writes the mix to that pair).
//!
//! **Input.** While an audio track is armed the page opens the chosen input
//! ([`PageHooks::set_input`]: `getUserMedia` → an input worklet), reports it with
//! [`input_opened`] and streams interleaved blocks through [`input_push`] into the engine's
//! input queue ([`mdaw_engine::io::input_pair`]), as the cpal input callback does natively.
//!
//! Rendering on the main thread glitches whenever the page is busy, and its queues cost about
//! 50 ms from input to output.
//!
//! **On the audio thread.** Once the page's audio runs it asks for the core
//! (`request_engine`); the next poll takes it out of [`Driver::Offline`] for good and gives it
//! to the audio thread (`give_core`, then `PageHooks::start_engine`: the page builds the
//! worklet node that renders it). Until then the core follows the UI clock, as in a headless
//! run. The page connects the input to that same node, so the input queue has no cushion and
//! the output has no queue at all: what is left is the devices' and the browser's own latency.
//! [`set_sink`], [`output_report`] and [`input_push`] are not used then.
//!
//! [`Driver::Offline`]: crate::services::Driver::Offline
//! [`Services::advance`]: crate::services::Services::advance

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use mdaw_audio_host::{BufferRequest, DeviceInfo, InputDeviceInfo, InputInfo};
use mdaw_engine::io::{InputFeed, InputStats, input_pair};

#[cfg(target_feature = "atomics")]
pub mod audio_thread;

use crate::services::{OFFLINE_RATE, Services};

type Sink = Box<dyn Fn(&[f32], &[f32])>;
type SetOutput = Box<dyn Fn(Option<&str>, u32)>;
type SetInput = Box<dyn Fn(Option<Option<&str>>)>;

/// What the page does for the app.
pub struct PageHooks {
    /// Enumerate the devices again (answered by [`set_devices_json`]).
    pub refresh_devices: Box<dyn Fn()>,
    /// Play on this output device (None: the browser's default) from this channel offset.
    pub set_output: SetOutput,
    /// Open this input device (`Some(None)`: the default input), or close the input (`None`).
    pub set_input: SetInput,
    /// Settings → Audio → Buffer size changed (frames).
    pub set_buffer: Box<dyn Fn(u32)>,
    /// The core is on the audio thread ([`audio_thread`]): build the worklet node that renders
    /// it.
    #[cfg(target_feature = "atomics")]
    pub start_engine: Box<dyn Fn()>,
}

/// The output the page plays on (`set_output_info`).
#[derive(Debug, Clone, PartialEq)]
pub struct OutputInfo {
    pub device: String,
    pub rate: u32,
    pub channels: u16,
}

enum InputMsg {
    /// The input's description, the devices' round-trip latency, the frames per block.
    Opened(InputInfo, f64, usize),
    Failed(String),
}

/// Frames between two reports of the output worklet (`REPORT_EVERY` in `worklet.js`).
const REPORT_FRAMES: f64 = 256.0;

/// Settings → Audio → Buffer size until the settings arrive.
const DEFAULT_BUFFER: u32 = 256;

/// Frames the output worklet's queue is kept at for a buffer size setting: six buffers (256 →
/// 1536 frames, 32 ms). It is what the main thread may stall for before the output runs dry:
/// the price of rendering there. Measured on a MiniFuse 4 in Chrome: 1536 holds while the
/// transport plays, 1024 underruns several times a second.
fn target_for(buffer: u32) -> u32 {
    (buffer * 6).clamp(768, 8192)
}

/// The input queue's block hint ([`InputFeed::hint_block`]) for a buffer size setting: one and
/// a half buffers (256 → 384 frames). The engine reads the input in bursts (one per poll), so
/// the cushion must cover a burst, not one input block.
fn cushion_for(buffer: u32) -> u32 {
    (buffer * 3 / 2).clamp(192, 2048)
}

#[derive(Default)]
struct State {
    l: Vec<f32>,
    r: Vec<f32>,
    sink: Option<Sink>,
    waker: Option<rune::Waker>,
    /// Frames handed to the sink, and the output worklet's last report: the frames it had
    /// received and the frames it had queued.
    sent: u64,
    out_received: u64,
    out_queued: u32,
    /// A queue target / input cushion set from the page (0: from the buffer size setting).
    target: u32,
    cushion: u32,
    /// Settings: the buffer size (0: [`DEFAULT_BUFFER`]).
    buffer: u32,
    hooks: Option<Rc<PageHooks>>,
    outputs: Vec<DeviceInfo>,
    inputs: Vec<InputDeviceInfo>,
    devices_version: u64,
    devices_taken: u64,
    output: Option<OutputInfo>,
    /// Settings: output device, its channel offset, input device.
    out_device: Option<String>,
    out_channel: u32,
    in_device: Option<String>,
    /// The input the page was asked to open (None: closed).
    input_open: Option<Option<String>>,
    feed: Option<InputFeed>,
    /// The open input's counters and channel count (on either thread).
    input_stats: Option<(Arc<InputStats>, usize)>,
    /// The page asked for the core on its audio thread ([`request_engine`]).
    #[cfg(target_feature = "atomics")]
    engine_wanted: bool,
    /// The devices' round-trip latency the page measured (seconds) for the input that is open,
    /// and the frames per block it posts.
    input_latency: f64,
    input_block: usize,
    /// The record compensation in use (seconds), for [`debug_json`].
    record_latency: f64,
    msgs: Vec<InputMsg>,
}

thread_local! {
    static STATE: RefCell<State> = RefCell::new(State::default());
}

/// The engine's sample rate, when the page gave one ([`set_engine_rate`]).
static RATE: AtomicU32 = AtomicU32::new(0);

/// The rate the engine is built at: the page's output device's (`mdaw-web` reads it from the
/// page before the app starts), so that the browser resamples neither the output nor the input
/// (measured on a MiniFuse 4 at 44.1 kHz: a 48 kHz context costs about 11 ms from input to
/// output). The page then makes its `AudioContext` at this rate.
pub fn set_engine_rate(rate: u32) {
    if (8_000..=384_000).contains(&rate) {
        RATE.store(rate, Ordering::Relaxed);
    }
}

/// The engine's sample rate in the browser ([`set_engine_rate`]; 48 kHz without one).
pub fn engine_rate() -> u32 {
    match RATE.load(Ordering::Relaxed) {
        0 => OFFLINE_RATE,
        rate => rate,
    }
}

/// Settings → Audio → Buffer size in frames (the page sizes its `AudioContext` with it).
pub fn buffer_frames() -> u32 {
    with(|s| buffer(s))
}

fn with<R>(f: impl FnOnce(&mut State) -> R) -> R {
    STATE.with(|s| f(&mut s.borrow_mut()))
}

/// The page's hooks, called outside the state's borrow (a hook may call back into the app).
fn hooks() -> Option<Rc<PageHooks>> {
    with(|s| s.hooks.clone())
}

/// Installs the page's audio sink (left, right blocks at the engine rate): a new, empty
/// output worklet.
pub fn set_sink(sink: Sink) {
    with(|s| {
        s.sink = Some(sink);
        s.sent = 0;
        s.out_received = 0;
        s.out_queued = 0;
    });
}

/// The output worklet's report: `queued` frames wait in its queue, and it has received
/// `received` frames since [`set_sink`]. Wakes the app to render the difference to the target.
pub fn output_report(queued: u32, received: u64) {
    with(|s| {
        s.out_queued = queued;
        s.out_received = received;
    });
    wake();
}

/// Overrides the output queue's target (frames; 0: from the buffer size setting). For tuning.
pub fn set_output_target(frames: u32) {
    with(|s| s.target = frames.min(9600));
}

/// Overrides the input queue's cushion for inputs opened from now on (frames; 0: from the
/// buffer size setting). For tuning.
pub fn set_input_cushion(frames: u32) {
    with(|s| s.cushion = frames.min(4096));
}

fn buffer(s: &State) -> u32 {
    if s.buffer == 0 {
        DEFAULT_BUFFER
    } else {
        s.buffer
    }
}

fn cushion(s: &State) -> usize {
    (if s.cushion == 0 {
        cushion_for(buffer(s))
    } else {
        s.cushion
    }) as usize
}

fn target(s: &State) -> u32 {
    if s.target == 0 {
        target_for(buffer(s))
    } else {
        s.target
    }
}

/// How many quanta [`Services::advance`] renders now: what the output queue lacks to its
/// target, counting the blocks still on their way to the worklet. None while the page has no
/// sink (no audio yet): the engine then follows the UI clock, as a headless run does.
///
/// [`Services::advance`]: crate::services::Services::advance
pub(crate) fn quanta_wanted() -> Option<usize> {
    with(|s| {
        s.sink.as_ref()?;
        let in_flight = s.sent.saturating_sub(s.out_received);
        let want = u64::from(target(s)).saturating_sub(u64::from(s.out_queued) + in_flight);
        Some(((want + 64) / 128) as usize)
    })
}

/// The core runs on the audio thread (shared-memory builds, once the page's audio started).
pub fn on_audio_thread() -> bool {
    #[cfg(target_feature = "atomics")]
    return audio_thread::Engine::get().is_some();
    #[cfg(not(target_feature = "atomics"))]
    false
}

/// The page's audio is ready for the core: the next poll gives it to the audio thread, then
/// calls [`PageHooks::start_engine`].
#[cfg(target_feature = "atomics")]
pub fn request_engine() {
    with(|s| s.engine_wanted = true);
    wake();
}

#[cfg(target_feature = "atomics")]
pub(crate) fn engine_wanted() -> bool {
    with(|s| s.engine_wanted) && !on_audio_thread()
}

/// The core leaves the UI thread for the audio thread ([`Services::advance`]).
///
/// [`Services::advance`]: crate::services::Services::advance
#[cfg(target_feature = "atomics")]
pub(crate) fn give_core(core: Box<mdaw_engine::core::Core>) {
    audio_thread::Engine::adopt(core);
    with(|s| s.engine_wanted = false);
    if let Some(h) = hooks() {
        (h.start_engine)();
    }
}

/// The audio thread's input feed (None: closed).
fn set_engine_feed(feed: Option<InputFeed>) {
    #[cfg(target_feature = "atomics")]
    if let Some(e) = audio_thread::Engine::get() {
        e.set_feed(feed);
    }
    #[cfg(not(target_feature = "atomics"))]
    drop(feed);
}

/// Installs the page's device hooks.
pub fn set_hooks(hooks: PageHooks) {
    with(|s| s.hooks = Some(Rc::new(hooks)));
}

/// Wakes the app so its next poll renders audio and reads what the page reported.
fn wake() {
    let w = with(|s| s.waker.clone());
    if let Some(w) = w {
        w();
    }
}

pub(crate) fn set_waker(w: rune::Waker) {
    with(|s| s.waker = Some(w));
}

/// The page's device list: `{"outputs": [{"name", "isDefault", "channels"}], "inputs": [...]}`.
pub fn set_devices_json(json: &str) {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(json) else {
        return;
    };
    let list = |key: &str| -> Vec<(String, bool, u16)> {
        v[key]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|d| {
                        Some((
                            d["name"].as_str()?.to_owned(),
                            d["isDefault"].as_bool().unwrap_or(false),
                            d["channels"].as_u64().unwrap_or(2).clamp(1, 64) as u16,
                        ))
                    })
                    .collect()
            })
            .unwrap_or_default()
    };
    let outputs = list("outputs")
        .into_iter()
        .map(|(name, is_default, channels)| DeviceInfo {
            name,
            is_default,
            default_sample_rate: engine_rate(),
            channels,
            sample_format: "f32".into(),
            buffer_size_range: None,
        })
        .collect();
    let inputs = list("inputs")
        .into_iter()
        .map(|(name, is_default, channels)| InputDeviceInfo {
            name,
            is_default,
            default_sample_rate: engine_rate(),
            channels,
        })
        .collect();
    with(|s| {
        s.outputs = outputs;
        s.inputs = inputs;
        s.devices_version += 1;
    });
    wake();
}

/// What the page plays on now.
pub fn set_output_info(device: String, rate: u32, channels: u16) {
    with(|s| {
        s.output = Some(OutputInfo {
            device,
            rate,
            channels,
        })
    });
    wake();
}

/// The page opened the input: its name, channel count, the devices' share of the round-trip
/// latency (seconds: input device + output device) and the frames per [`input_push`] block.
pub fn input_opened(device: String, channels: u16, latency: f64, block: u32) {
    let block = (block as usize).clamp(128, 4096);
    let info = InputInfo {
        device_name: device,
        device_rate: engine_rate(),
        context_rate: engine_rate(),
        resampling: false,
        channels: channels.max(1),
        buffer: BufferRequest::Fixed(block as u32),
        follows_default: false,
    };
    with(|s| s.msgs.push(InputMsg::Opened(info, latency, block)));
    wake();
}

/// The open input's device latency changed (the browser's output latency settles a moment
/// after its audio starts): the record compensation follows at the next poll.
pub fn input_latency(latency: f64) {
    if latency.is_finite() {
        with(|s| s.input_latency = latency.clamp(0.0, 1.0));
        wake();
    }
}

/// The page could not open the input.
pub fn input_failed(error: String) {
    with(|s| s.msgs.push(InputMsg::Failed(error)));
    wake();
}

/// Interleaved input frames (the channel count [`input_opened`] gave, at the engine rate).
pub fn input_push(frames: &[f32]) {
    with(|s| {
        if let Some(f) = &mut s.feed {
            f.push_interleaved(frames);
        }
    });
}

/// Counters and input levels of the audio paths, for the console and hardware tests
/// (`mdawAudio.debug()`).
pub fn debug_json() -> String {
    with(|s| {
        let input = s.input_stats.as_ref().map(|(st, channels)| {
            serde_json::json!({
                "channels": channels,
                "blockFrames": st.block_frames(),
                "underruns": st.underruns(),
                "droppedFrames": st.dropped_frames(),
                // Each channel's peak since the last call.
                "peaks": (0..*channels).map(|c| st.take_peak(c)).collect::<Vec<_>>(),
                "deviceLatency": s.input_latency,
                "recordLatency": s.record_latency,
            })
        });
        #[cfg(target_feature = "atomics")]
        let quanta = audio_thread::Engine::get().map(|e| e.quanta());
        #[cfg(not(target_feature = "atomics"))]
        let quanta = None::<u64>;
        serde_json::json!({
            // Where the core runs, and the quanta the audio thread rendered.
            "engine": if on_audio_thread() { "audio thread" } else { "main thread" },
            "quanta": quanta,
            "inputAsked": s.input_open.is_some(),
            "input": input,
            "target": target(s),
            "sent": s.sent,
            "received": s.out_received,
            "queued": s.out_queued,
        })
        .to_string()
    })
}

/// The device lists, when the page reported new ones since the last call.
pub(crate) fn take_devices() -> Option<(Vec<DeviceInfo>, Vec<InputDeviceInfo>)> {
    with(|s| {
        (s.devices_version != s.devices_taken).then(|| {
            s.devices_taken = s.devices_version;
            (s.outputs.clone(), s.inputs.clone())
        })
    })
}

/// Settings → Audio opened a device menu: ask the page to enumerate again.
pub(crate) fn refresh_devices() {
    if let Some(h) = hooks() {
        (h.refresh_devices)();
    }
}

/// The status line under "Output device".
pub(crate) fn output_status() -> String {
    with(|s| match &s.output {
        Some(o) => format!(
            "Playing on {} · {} Hz · {} outputs (browser)",
            o.device, o.rate, o.channels
        ),
        None => "Starts with the session (the browser's audio output).".to_owned(),
    })
}

/// Settings → Audio changed: the output device / pair go to the page; a changed input device
/// or buffer size (the queues' sizes) reopens an open input.
pub(crate) fn apply(audio: &mdaw_model::types::AudioSettings) {
    let (out_changed, reopen, buffer_changed) = with(|s| {
        let out_changed =
            s.out_device != audio.output_device || s.out_channel != audio.output_channel;
        s.out_device = audio.output_device.clone();
        s.out_channel = audio.output_channel;
        s.in_device = audio.input_device.clone();
        let buffer_changed = buffer(s) != audio.buffer_size_hint.max(1);
        // (On the audio thread the buffer size sizes no queue: nothing to reopen for.)
        let resized = buffer_changed && !on_audio_thread();
        s.buffer = audio.buffer_size_hint;
        let reopen = s
            .input_open
            .as_ref()
            .is_some_and(|open| *open != s.in_device || resized);
        if reopen {
            s.input_open = Some(s.in_device.clone());
            s.feed = None;
            s.input_stats = None;
        }
        (out_changed, reopen, buffer_changed.then(|| buffer(s)))
    });
    if reopen {
        set_engine_feed(None);
    }
    let Some(h) = hooks() else {
        return;
    };
    if let Some(frames) = buffer_changed {
        (h.set_buffer)(frames);
    }
    if out_changed {
        (h.set_output)(audio.output_device.as_deref(), audio.output_channel);
    }
    if reopen {
        (h.set_input)(Some(audio.input_device.as_deref()));
    }
}

/// [`Services::pump_audio_io`] for the browser: the input is open while an audio track is
/// armed; a newly opened input's queue reaches the engine. True when the status changed.
pub(crate) fn pump_input(svc: &mut Services) -> bool {
    let wanted = svc.engine.doc().armed_track_ids().iter().any(|id| {
        svc.engine
            .doc()
            .get_tracks()
            .iter()
            .any(|t| t.id == *id && t.instrument.kind == mdaw_model::InstrumentType::Audio)
    });
    let mut changed = false;
    #[cfg(target_feature = "atomics")]
    if let Some(e) = audio_thread::Engine::get() {
        e.collect();
    }
    let (toggled, open, msgs) = with(|s| {
        let toggled = wanted != s.input_open.is_some();
        if toggled {
            s.input_open = wanted.then(|| s.in_device.clone());
            s.feed = None;
            s.input_stats = None;
        }
        (toggled, s.input_open.clone(), std::mem::take(&mut s.msgs))
    });
    if toggled {
        set_engine_feed(None);
        if let Some(h) = hooks() {
            (h.set_input)(open.as_ref().map(|d| d.as_deref()));
        }
        changed = true;
        svc.engine.set_input_source(None);
        svc.audio_io.info = None;
        svc.audio_io.error = None;
    }
    for m in msgs {
        changed = true;
        match m {
            // A late answer for an input closed meanwhile is ignored.
            InputMsg::Opened(..) | InputMsg::Failed(_) if !wanted => {}
            InputMsg::Opened(info, latency, block) => {
                let (feed, source) = input_pair(info.channels as usize, block, engine_rate());
                let stats = (feed.stats().clone(), feed.channels());
                if on_audio_thread() {
                    // The audio thread pushes each quantum right before the core reads it.
                    feed.set_synchronous();
                    set_engine_feed(Some(feed));
                } else {
                    with(|s| {
                        feed.hint_block(cushion(s));
                        s.feed = Some(feed);
                    });
                }
                with(|s| {
                    s.input_stats = Some(stats);
                    s.input_latency = latency;
                    s.input_block = block;
                });
                svc.engine.set_input_source(Some(source));
                svc.audio_io.info = Some(info);
                svc.audio_io.error = None;
            }
            InputMsg::Failed(e) => {
                svc.audio_io.info = None;
                svc.audio_io.error = Some(e);
            }
        }
    }
    // Record compensation: the round trip from a sound at the input to hearing it.
    // On the main thread: the devices' latencies, the output queue (it swings between its
    // target and a report and a half below), half an input block being filled, and the input
    // queue (about one cushion block when the engine reads in bursts). Measured on a MiniFuse 4
    // in Chrome (input 2 → output 5/6 → its loopback, 256-sample buffer): 48–60 ms for an
    // estimate of 54.
    // On the audio thread there is no queue: the devices' latencies and the quantum the input
    // waits for.
    if svc.audio_io.info.is_some() {
        let rate = engine_rate() as f64;
        let cushion = svc
            .engine
            .input_stats()
            .map_or(0.0, |st| st.block_frames() as f64 / rate);
        let latency = with(|s| {
            s.record_latency = if on_audio_thread() {
                s.input_latency + 128.0 / rate
            } else {
                let out_queue = (f64::from(target(s)) - 1.5 * REPORT_FRAMES).max(0.0);
                s.input_latency + (out_queue + s.input_block as f64 / 2.0) / rate + cushion
            };
            s.record_latency
        });
        if (latency - svc.engine.record_latency()).abs() > 1e-4 {
            svc.engine.set_record_latency(latency);
        }
    }
    if changed {
        svc.audio_io.version += 1;
    }
    changed
}

/// One rendered quantum.
pub(crate) fn push(l: &[f32], r: &[f32]) {
    with(|s| {
        if s.sink.is_some() {
            s.l.extend_from_slice(l);
            s.r.extend_from_slice(r);
        }
    });
}

/// Hands what this poll rendered to the sink.
pub(crate) fn flush() {
    with(|s| {
        if s.l.is_empty() {
            return;
        }
        if let Some(sink) = &s.sink {
            sink(&s.l, &s.r);
            s.sent += s.l.len() as u64;
        }
        s.l.clear();
        s.r.clear();
    });
}
