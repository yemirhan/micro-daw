//! Fire-and-forget background jobs. Native: a thread (exactly `std::thread::spawn`). wasm32
//! (web spike): the browser build has no threads, so the job runs inline, before `detach`
//! returns; callers already receive its result through a channel they poll.

/// Runs `f` on a new thread (native) or right now (wasm32).
pub fn detach<F: FnOnce() + Send + 'static>(f: F) {
    #[cfg(not(target_arch = "wasm32"))]
    {
        std::thread::spawn(f);
    }
    #[cfg(target_arch = "wasm32")]
    f();
}
