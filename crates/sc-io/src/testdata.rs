//! Paths to external test data.

use std::path::PathBuf;

/// The directory of the fetched sky130 high-density files (`SC_SKY130_HD`).
///
/// # Panics
///
/// Panics when `SC_SKY130_HD` is not set.
#[must_use]
pub fn sky130_hd() -> PathBuf {
    match std::env::var_os("SC_SKY130_HD") {
        Some(p) => PathBuf::from(p),
        None => panic!("SC_SKY130_HD is not set; run inside nix develop"),
    }
}
