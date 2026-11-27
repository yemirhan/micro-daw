//! Web spike (wasm32 only): audio in the browser without moving the engine yet.
//!
//! **Output.** The web build runs the headless services, whose [`Driver::Offline`] renders the
//! engine core on the UI thread up to the UI clock and used to discard the output. Here each
//! rendered quantum is collected and handed, once per poll, to a sink the page installs
//! (`mdaw-web` posts the blocks to an AudioWorklet that plays them from a small FIFO). The
//! worklet asks for more by calling [`wake`], which wakes Rune so `poll` (and so
//! [`Services::advance`]) runs even while nothing on screen animates.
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
    Opened(InputInfo, f64),
    Failed(String),
}

#[derive(Default)]
struct State {
    l: Vec<f32>,
    r: Vec<f32>,
    sink: Option<Sink>,
    waker: Option<rune::Waker>,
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
    /// Output-side latency the page measured (seconds) for the input that is open.
    input_latency: f64,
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

/// Installs the page's audio sink (left, right blocks at the engine rate, 48 kHz).
pub fn set_sink(sink: Sink) {
    with(|s| s.sink = Some(sink));
}

/// Installs the page's device hooks.
pub fn set_hooks(hooks: PageHooks) {
    with(|s| s.hooks = Some(Rc::new(hooks)));
}

/// Wakes the app so its next poll renders audio up to now (and reads what the page reported).
pub fn wake() {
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

/// The page opened the input: its name, channel count, and the latency (seconds) between a
/// sound at the input and the engine hearing it plus the output's (record compensation).
pub fn input_opened(device: String, channels: u16, latency: f64) {
    let info = InputInfo {
        device_name: device,
        device_rate: OFFLINE_RATE,
        context_rate: OFFLINE_RATE,
        resampling: false,
        channels: channels.max(1),
        buffer: BufferRequest::Fixed(INPUT_BLOCK as u32),
        follows_default: false,
    };
    with(|s| s.msgs.push(InputMsg::Opened(info, latency)));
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

/// Frames per block the input worklet posts.
const INPUT_BLOCK: usize = 512;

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
/// reopens an open input.
pub(crate) fn apply(audio: &mdaw_model::types::AudioSettings) {
    let (out_changed, reopen) = with(|s| {
        let out_changed =
            s.out_device != audio.output_device || s.out_channel != audio.output_channel;
        s.out_device = audio.output_device.clone();
        s.out_channel = audio.output_channel;
        s.in_device = audio.input_device.clone();
        let reopen = s
            .input_open
            .as_ref()
            .is_some_and(|open| *open != s.in_device);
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
            InputMsg::Opened(info, latency) => {
                let (feed, source) = input_pair(info.channels as usize, INPUT_BLOCK, OFFLINE_RATE);
                with(|s| {
                    s.feed = Some(feed);
                    s.input_latency = latency;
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
    // Record compensation: the page's latencies plus the input queue's cushion (one and a
    // half blocks on average), as `AudioIo::poll` computes it natively.
    if svc.audio_io.info.is_some() {
        let cushion = svc.engine.input_stats().map_or(0.0, |st| {
            1.5 * st.block_frames() as f64 / OFFLINE_RATE as f64
        });
        let latency = with(|s| s.input_latency) + cushion;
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
        }
        s.l.clear();
        s.r.clear();
    });
}
