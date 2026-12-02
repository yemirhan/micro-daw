//! Web spike: micro-daw in the browser through Rune's experimental web target (`WEB.md` in the
//! Rune checkout). Build with Rune's `scripts/web-build.sh mdaw-web`; see
//! `docs/web-wasm-spike.md`. The crate is empty on native targets.

#[cfg(target_arch = "wasm32")]
mod web;
