//! The source of the wire data in the corpus flow of `bench corpus pnr`: the switch
//! `--set corpus.rc=model`.
//!
//! Like `corpus.wire`, the switch is read by the runner and never given to `siliconcraft run`. With it
//! on, the library of the kit, and every library of a macro that joins it, is built with the
//! interconnect model file of the kit (`rc_model` of its entry), and no flow sets a wire knob. Off,
//! the libraries are those of the kit entry without the model.

use anyhow::{Result, bail};

use super::kit::Kit;

/// The switch of the flow.
pub(crate) const KNOB: &str = "corpus.rc";

/// `kit` with the wire data that `sets` ask for: `corpus.rc=model` (the last one wins); `kit` is off.
///
/// # Errors
/// Another value, or a kit without a model.
pub(crate) fn of(kit: Kit, sets: &[String]) -> Result<Kit> {
    match super::wire_table::value(sets, KNOB) {
        None | Some("kit") => Ok(kit),
        Some("model") => kit.with_model(),
        Some(v) => bail!("--set {KNOB}={v}: expected `model` or `kit`"),
    }
}

/// Whether `set` is the switch of this module: read by the runner, no knob of `siliconcraft`.
pub(crate) fn is_switch(set: &str) -> bool {
    set.split_once('=').is_some_and(|(n, _)| n.trim() == KNOB)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_model_is_off_unless_the_switch_says_so() {
        let of = |v: &[&str]| {
            let sets: Vec<String> = v.iter().map(|s| (*s).to_owned()).collect();
            of(Kit::SKY130, &sets)
        };
        assert!(of(&[]).unwrap().rc_model().is_none());
        let last = of(&["corpus.rc=model", "corpus.rc=kit"]).unwrap();
        assert!(last.rc_model().is_none());
        let on = of(&["corpus.rc=model"]).unwrap();
        assert!(on.rc_model().is_some());
        // It stays the kit that the tables of periods, macros and constraints name.
        assert_eq!((on, on.id()), (Kit::SKY130, "sky130"));
        let e = of(&["corpus.rc=tables"]).unwrap_err().to_string();
        assert!(e.contains("expected `model` or `kit`"), "{e}");
        assert!(is_switch("corpus.rc=model") && !is_switch("corpus.rcx=model"));
    }
}
