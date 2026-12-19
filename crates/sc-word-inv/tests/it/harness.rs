//! Shared helpers of the tests.

use std::path::{Path, PathBuf};

use sc_equiv_word::read_text;
use sc_word::WordIr;
use sc_word_inv::lake::Package;
use sc_word_inv::{InvSpec, Property, ResetPort};

pub(crate) fn read(text: &str) -> WordIr {
    read_text(text, "t.sw")
        .unwrap_or_else(|d| panic!("{d:#?}"))
        .0
}

pub(crate) fn spec(top: &str, clock: &str, reset: &str, active_low: bool, prop: &str) -> InvSpec {
    InvSpec {
        top: top.to_owned(),
        clock: clock.to_owned(),
        reset: Some(ResetPort {
            port: reset.to_owned(),
            active_low,
        }),
        property: Property::Port(prop.to_owned()),
    }
}

/// The source of the Lean package of the exporter.
pub(crate) fn lean_src() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../sc-word-lean/lean")
}

/// A built copy of `ScWord` in `dir`.
pub(crate) fn package(dir: &Path) -> Package {
    Package::build(&lean_src(), &dir.join("pkg")).unwrap_or_else(|d| panic!("{d:#?}"))
}

/// The rIC3 binary of the environment.
pub(crate) fn ric3() -> PathBuf {
    sc_word_inv::ric3::binary_from_env().unwrap_or_else(|d| panic!("{d:#?}"))
}

/// The spec of a property that is a monitor `mon` in the text.
pub(crate) fn mon_spec(
    top: &str,
    clock: &str,
    reset: &str,
    active_low: bool,
    mon: &str,
) -> InvSpec {
    mons_spec(top, clock, reset, active_low, &[(mon, "mon")])
}

/// The spec of a property that is a list of monitors (text and top module).
pub(crate) fn mons_spec(
    top: &str,
    clock: &str,
    reset: &str,
    active_low: bool,
    mons: &[(&str, &str)],
) -> InvSpec {
    let mut s = spec(top, clock, reset, active_low, "");
    s.property = Property::Monitors(
        mons.iter()
            .map(|(text, m)| sc_word_inv::Monitor {
                text: (*text).to_owned(),
                file: format!("{m}.sw"),
                top: (*m).to_owned(),
            })
            .collect(),
    );
    s
}
