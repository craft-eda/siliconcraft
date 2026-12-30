//! The workstation: `sc-ui` on the desktop (see `native.rs` for the command line) and the page of
//! the browser (`sc_ui::web`).
#![allow(
    unreachable_pub,
    reason = "ratchet in xtask/ratchet.toml: make the item pub(crate) or re-export it"
)]

#[cfg(not(target_arch = "wasm32"))]
mod native;

/// The allocator of the desktop binary.
#[cfg(not(target_arch = "wasm32"))]
#[global_allocator]
static ALLOC: mimalloc::MiMalloc = mimalloc::MiMalloc;

#[cfg(not(target_arch = "wasm32"))]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    native::main()
}

#[cfg(target_arch = "wasm32")]
fn main() {
    sc_ui::web::start();
}
