//! Web spike (wasm32 only): audio in the browser without moving the engine yet.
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
//! This is a stopgap: rendering on the main thread glitches whenever the page is busy. The real
//! design runs `mdaw_engine::core` inside the AudioWorklet (see `docs/web-wasm-spike.md`).
//!
//! [`Driver::Offline`]: crate::services::Driver::Offline
//! [`Services::advance`]: crate::services::Services::advance

use std::cell::RefCell;
use std::rc::Rc;

use mdaw_audio_host::{BufferRequest, DeviceInfo, InputDeviceInfo, InputInfo};
use mdaw_engine::io::{InputFeed, input_pair};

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

fn with<R>(f: impl FnOnce(&mut State) -> R) -> R {
    STATE.with(|s| f(&mut s.borrow_mut()))
}

/// The page's hooks, called outside the state's borrow (a hook may call back into the app).
fn hooks() -> Option<Rc<PageHooks>> {
    with(|s| s.hooks.clone())
}

/// Installs the page's audio sink (left, right blocks at the engine rate, 48 kHz): a new, empty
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
            default_sample_rate: OFFLINE_RATE,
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
            default_sample_rate: OFFLINE_RATE,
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
        device_rate: OFFLINE_RATE,
        context_rate: OFFLINE_RATE,
        resampling: false,
        channels: channels.max(1),
        buffer: BufferRequest::Fixed(block as u32),
        follows_default: false,
    };
    with(|s| s.msgs.push(InputMsg::Opened(info, latency, block)));
    wake();
}

/// The page could not open the input.
pub fn input_failed(error: String) {
    with(|s| s.msgs.push(InputMsg::Failed(error)));
    wake();
}

/// Interleaved input frames (the channel count [`input_opened`] gave, 48 kHz).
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
        let input = s.feed.as_ref().map(|f| {
            let st = f.stats();
            serde_json::json!({
                "channels": f.channels(),
                "blockFrames": st.block_frames(),
                "underruns": st.underruns(),
                "droppedFrames": st.dropped_frames(),
                // Each channel's peak since the last call.
                "peaks": (0..f.channels()).map(|c| st.take_peak(c)).collect::<Vec<_>>(),
                "deviceLatency": s.input_latency,
                "recordLatency": s.record_latency,
            })
        });
        serde_json::json!({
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
    let (out_changed, reopen) = with(|s| {
        let out_changed =
            s.out_device != audio.output_device || s.out_channel != audio.output_channel;
        s.out_device = audio.output_device.clone();
        s.out_channel = audio.output_channel;
        s.in_device = audio.input_device.clone();
        let resized = buffer(s) != audio.buffer_size_hint.max(1);
        s.buffer = audio.buffer_size_hint;
        let reopen = s
            .input_open
            .as_ref()
            .is_some_and(|open| *open != s.in_device || resized);
        if reopen {
            s.input_open = Some(s.in_device.clone());
            s.feed = None;
        }
        (out_changed, reopen)
    });
    let Some(h) = hooks() else {
        return;
    };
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
    let (toggled, open, msgs) = with(|s| {
        let toggled = wanted != s.input_open.is_some();
        if toggled {
            s.input_open = wanted.then(|| s.in_device.clone());
            s.feed = None;
        }
        (toggled, s.input_open.clone(), std::mem::take(&mut s.msgs))
    });
    if toggled {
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
                let (feed, source) = input_pair(info.channels as usize, block, OFFLINE_RATE);
                with(|s| {
                    feed.hint_block(cushion(s));
                    s.feed = Some(feed);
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
    // Record compensation: the round trip from a sound at the input to hearing it. The
    // devices' latencies, the output queue (it swings between its target and a report and a
    // half below), half an input block being filled, and the input queue (about one cushion
    // block when the engine reads in bursts). Measured on a MiniFuse 4 in Chrome (input 2 →
    // output 5/6 → its loopback, 256-sample buffer): 48–60 ms for an estimate of 54.
    if svc.audio_io.info.is_some() {
        let rate = OFFLINE_RATE as f64;
        let cushion = svc
            .engine
            .input_stats()
            .map_or(0.0, |st| st.block_frames() as f64 / rate);
        let latency = with(|s| {
            let out_queue = (f64::from(target(s)) - 1.5 * REPORT_FRAMES).max(0.0);
            let latency = s.input_latency + (out_queue + s.input_block as f64 / 2.0) / rate;
            s.record_latency = latency + cushion;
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
