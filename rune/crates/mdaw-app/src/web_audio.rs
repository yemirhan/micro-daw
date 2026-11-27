//! Web spike (wasm32 only): sound in the browser without moving the engine yet.
//!
//! The web build runs the headless services, whose [`Driver::Offline`] renders the engine core on
//! the UI thread up to the UI clock and used to discard the output. Here each rendered quantum is
//! collected and handed, once per poll, to a sink the page installs (`mdaw-web` posts the blocks
//! to an AudioWorklet that plays them from a small FIFO). The worklet asks for more by calling
//! [`wake`], which wakes Rune so `poll` (and so [`Services::advance`]) runs even while nothing on
//! screen animates.
//!
//! This is a stopgap: rendering on the main thread glitches whenever the page is busy. The real
//! design runs `mdaw_engine::core` inside the AudioWorklet (see `docs/web-wasm-spike.md`).
//!
//! [`Driver::Offline`]: crate::services::Driver::Offline
//! [`Services::advance`]: crate::services::Services::advance

use std::cell::RefCell;

type Sink = Box<dyn Fn(&[f32], &[f32])>;

#[derive(Default)]
struct State {
    l: Vec<f32>,
    r: Vec<f32>,
    sink: Option<Sink>,
    waker: Option<rune::Waker>,
}

thread_local! {
    static STATE: RefCell<State> = RefCell::new(State::default());
}

/// Installs the page's audio sink (left, right blocks at the engine rate, 48 kHz).
pub fn set_sink(sink: Sink) {
    STATE.with(|s| s.borrow_mut().sink = Some(sink));
}

/// Wakes the app so its next poll renders audio up to now.
pub fn wake() {
    let w = STATE.with(|s| s.borrow().waker.clone());
    if let Some(w) = w {
        w();
    }
}

pub(crate) fn set_waker(w: rune::Waker) {
    STATE.with(|s| s.borrow_mut().waker = Some(w));
}

/// One rendered quantum.
pub(crate) fn push(l: &[f32], r: &[f32]) {
    STATE.with(|s| {
        let mut s = s.borrow_mut();
        if s.sink.is_some() {
            s.l.extend_from_slice(l);
            s.r.extend_from_slice(r);
        }
    });
}

/// Hands what this poll rendered to the sink.
pub(crate) fn flush() {
    STATE.with(|s| {
        let mut s = s.borrow_mut();
        if s.l.is_empty() {
            return;
        }
        let (l, r) = (std::mem::take(&mut s.l), std::mem::take(&mut s.r));
        if let Some(sink) = &s.sink {
            sink(&l, &r);
        }
        // Keep the allocations.
        s.l = l;
        s.r = r;
        s.l.clear();
        s.r.clear();
    });
}
