//! Web spike, shared-memory builds only (`target_feature = "atomics"`): the engine core on the
//! browser's audio thread.
//!
//! The page's AudioWorklet instantiates this same wasm module on the same (shared) memory, so
//! the core the app built on the main thread, with every pointer its commands carry, is simply
//! used from there: [`Engine::adopt`] takes the core out of the UI's hands for good, and the
//! worklet calls [`Engine::process`] once per render quantum. The control side keeps talking to
//! it through the engine's own lock-free rings, exactly as it does with the cpal callback
//! natively.
//!
//! The input is connected to the same worklet node, so [`Engine::process`] pushes each
//! quantum's input into the engine's input queue right before the core reads it
//! ([`InputFeed::set_synchronous`]: no cushion, no delay through the queue).
//!
//! What the audio thread may do here: no allocation, no lock, no JavaScript. A feed that is
//! replaced goes back to the main thread to be freed ([`Engine::collect`]).

use std::cell::UnsafeCell;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicPtr, AtomicU32, AtomicU64, Ordering};

use mdaw_engine::contract::RENDER_QUANTUM;
use mdaw_engine::core::Core;
use mdaw_engine::io::{InputFeed, MAX_INPUT_CHANNELS};

const Q: usize = RENDER_QUANTUM;

/// The buffers the worklet's JavaScript fills and reads through views on the shared memory:
/// one quantum of every input channel (planar), then the left and right output.
#[repr(C)]
struct Io {
    input: [[f32; Q]; MAX_INPUT_CHANNELS],
    output: [[f32; Q]; 2],
}

/// The input feed for the audio thread (None: the input closed).
struct FeedMsg(Option<InputFeed>);

/// What only the audio thread touches.
struct Rt {
    core: Box<Core>,
    /// The feed in use (null: none yet).
    feed: *mut FeedMsg,
    /// A replaced feed waiting for room in [`Engine::outgoing`].
    retired: *mut FeedMsg,
    interleaved: [f32; Q * MAX_INPUT_CHANNELS],
    io: Io,
}

/// The engine core and its audio-thread state. One per page, never freed.
pub struct Engine {
    /// The worklet processor that renders (0: none). A node the page replaced stops.
    owner: AtomicU32,
    /// Main thread → audio thread: the next feed.
    incoming: AtomicPtr<FeedMsg>,
    /// Audio thread → main thread: a feed to free.
    outgoing: AtomicPtr<FeedMsg>,
    /// Quanta rendered.
    quanta: AtomicU64,
    /// Replaced feeds the audio thread had no room to hand back (never freed; see `process`).
    leaked: AtomicU32,
    rt: UnsafeCell<Rt>,
}

// SAFETY: `rt` is touched by the audio thread only (`process`; the main thread gives the core
// away in `adopt` before any processor exists and reads only addresses afterwards); everything
// else is atomic.
unsafe impl Sync for Engine {}

/// The page's engine (statics live in the shared memory: both threads see it).
static ENGINE: AtomicPtr<Engine> = AtomicPtr::new(null_mut());

fn free(msg: *mut FeedMsg) {
    if !msg.is_null() {
        // SAFETY: every message comes from `Box::into_raw` in `set_feed` and is handed over
        // exactly once.
        drop(unsafe { Box::from_raw(msg) });
    }
}

impl Engine {
    /// Gives `core` to the audio thread (once per page; a second core is dropped).
    pub(super) fn adopt(core: Box<Core>) -> &'static Engine {
        if let Some(e) = Self::get() {
            return e;
        }
        let engine = Box::leak(Box::new(Engine {
            owner: AtomicU32::new(0),
            incoming: AtomicPtr::new(null_mut()),
            outgoing: AtomicPtr::new(null_mut()),
            quanta: AtomicU64::new(0),
            leaked: AtomicU32::new(0),
            rt: UnsafeCell::new(Rt {
                core,
                feed: null_mut(),
                retired: null_mut(),
                interleaved: [0.0; Q * MAX_INPUT_CHANNELS],
                io: Io {
                    input: [[0.0; Q]; MAX_INPUT_CHANNELS],
                    output: [[0.0; Q]; 2],
                },
            }),
        }));
        ENGINE.store(engine, Ordering::Release);
        engine
    }

    /// The adopted engine, on either thread.
    pub fn get() -> Option<&'static Engine> {
        // SAFETY: the pointer is null or the leaked engine.
        unsafe { ENGINE.load(Ordering::Acquire).as_ref() }
    }

    /// A new worklet processor takes over: its id (never 0). The one before it stops.
    pub fn attach(&self) -> u32 {
        let id = self.owner.load(Ordering::Relaxed).wrapping_add(1).max(1);
        self.owner.store(id, Ordering::Release);
        id
    }

    /// Address of the input buffers ([`MAX_INPUT_CHANNELS`] × 128 `f32`, planar).
    pub fn input_addr(&self) -> u32 {
        // SAFETY: only the address is taken.
        unsafe { (&raw const (*self.rt.get()).io.input) as u32 }
    }

    /// Address of the output buffers (left, right: 2 × 128 `f32`).
    pub fn output_addr(&self) -> u32 {
        // SAFETY: only the address is taken.
        unsafe { (&raw const (*self.rt.get()).io.output) as u32 }
    }

    pub fn quanta(&self) -> u64 {
        self.quanta.load(Ordering::Relaxed)
    }

    pub fn leaked_feeds(&self) -> u32 {
        self.leaked.load(Ordering::Relaxed)
    }

    /// Frees what the audio thread handed back (main thread, every poll).
    pub(super) fn collect(&self) {
        free(self.outgoing.swap(null_mut(), Ordering::AcqRel));
    }

    /// The input feed the audio thread pushes from now on (None: no input). Main thread.
    pub(super) fn set_feed(&self, feed: Option<InputFeed>) {
        // Collecting first is what keeps the audio thread's one waiting slot enough: after it,
        // the audio thread retires at most the feed it replaces with this one.
        self.collect();
        let msg = Box::into_raw(Box::new(FeedMsg(feed)));
        // One it never took is freed here.
        free(self.incoming.swap(msg, Ordering::AcqRel));
    }

    /// One render quantum on the audio thread: pushes `frames` (≤ 128) frames of the first
    /// `in_channels` input buffers into the input queue, renders the core into the output
    /// buffers. False when processor `id` was replaced (it must stop and never call again).
    ///
    /// # Safety
    /// Only the audio thread may call this, one call at a time.
    pub unsafe fn process(&self, id: u32, in_channels: usize, frames: usize) -> bool {
        if self.owner.load(Ordering::Acquire) != id {
            return false;
        }
        // SAFETY: the audio thread is `rt`'s only user (see `Sync`).
        let rt = unsafe { &mut *self.rt.get() };
        let frames = frames.min(Q);
        if !rt.retired.is_null()
            && self
                .outgoing
                .compare_exchange(null_mut(), rt.retired, Ordering::AcqRel, Ordering::Relaxed)
                .is_ok()
        {
            rt.retired = null_mut();
        }
        let next = self.incoming.swap(null_mut(), Ordering::AcqRel);
        if !next.is_null() {
            let old = std::mem::replace(&mut rt.feed, next);
            if !old.is_null() {
                if rt.retired.is_null() {
                    rt.retired = old;
                } else {
                    // `set_feed` collects before it sends, so this cannot happen; if it did,
                    // leaking is the only thing the audio thread may do with it.
                    self.leaked.fetch_add(1, Ordering::Relaxed);
                }
            }
        }
        // SAFETY: `rt.feed` is null or a message this thread owns.
        if let Some(feed) = unsafe { rt.feed.as_mut() }.and_then(|m| m.0.as_mut()) {
            let ch = feed.channels().min(MAX_INPUT_CHANNELS);
            let live = in_channels.min(ch);
            for f in 0..frames {
                for c in 0..ch {
                    rt.interleaved[f * ch + c] = if c < live { rt.io.input[c][f] } else { 0.0 };
                }
            }
            feed.push_interleaved(&rt.interleaved[..frames * ch]);
        }
        let [l, r] = &mut rt.io.output;
        rt.core.process(&mut l[..frames], &mut r[..frames]);
        self.quanta.fetch_add(1, Ordering::Relaxed);
        true
    }
}
