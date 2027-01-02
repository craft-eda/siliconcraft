//! The wire estimate from the extraction tables in the corpus flow of `bench corpus pnr`: the
//! switch `--set corpus.wire=table` (`corpus.wire_clock=true` also puts the nets of the clock
//! network on the table).
//!
//! Like `corpus.scan`, the switch is read by the runner and never given to `siliconcraft run`.
//! With it on, every step that carries the timer knobs gets `timing.wire = "table"` and the grid
//! of the kit for the pattern routes (`timing.table_tile_um`, `timing.table_layer_range`). No
//! `route.global` runs before the timing steps: the plain `optimize` refuses a design with a
//! global route (`OPT0304`) and every command that changes a cell or a net drops the route, so a
//! route stored before an `optimize` step is refused or gone at the next one. Every timer takes
//! the pattern routes of the placement it times (`pattern_table`); the route before the detailed
//! route is made as without the switch. Off, no step and no knob changes.

use anyhow::{Result, bail};

use super::kit_wire::RouteGrid;

/// The switch of the flow.
pub(crate) const KNOB: &str = "corpus.wire";

/// The switch of the clock nets.
pub(crate) const CLOCK_KNOB: &str = "corpus.wire_clock";

/// The value of the last `NAME=VALUE` of `name`.
pub(super) fn value<'a>(sets: &'a [String], name: &str) -> Option<&'a str> {
    sets.iter()
        .rev()
        .find_map(|s| s.split_once('=').filter(|(n, _)| n.trim() == name))
        .map(|(_, v)| v.trim())
}

/// Whether `sets` turn the table on: `corpus.wire=table` (the last one wins); `steiner` is off.
///
/// # Errors
/// Another value.
pub(crate) fn on(sets: &[String]) -> Result<bool> {
    match value(sets, KNOB) {
        None | Some("steiner") => Ok(false),
        Some("table") => Ok(true),
        Some(v) => bail!("--set {KNOB}={v}: expected `table` or `steiner`"),
    }
}

/// Whether the nets of the clock network take the table too.
///
/// # Errors
/// A value that is not `true` or `false`.
pub(crate) fn clock(sets: &[String]) -> Result<bool> {
    match value(sets, CLOCK_KNOB) {
        None | Some("false") => Ok(false),
        Some("true") => Ok(true),
        Some(v) => bail!("--set {CLOCK_KNOB}={v}: expected `true` or `false`"),
    }
}

/// Whether `set` is a switch of this module: read by the runner, no knob of `siliconcraft`.
pub(crate) fn is_switch(set: &str) -> bool {
    set.split_once('=')
        .is_some_and(|(n, _)| matches!(n.trim(), KNOB | CLOCK_KNOB))
}

/// The knobs the table adds to the timer knobs of a step: the model and what the kit gives
/// `route.global` for the pattern routes, the grid and the capacity reserve.
pub(crate) fn knobs(grid: &RouteGrid, clock: bool) -> serde_json::Value {
    let mut k = serde_json::json!({
        "timing.wire": "table",
        "timing.table_tile_um": grid.tile_um,
        "timing.table_layer_range": [grid.min_layer, grid.max_layer],
        "timing.table_clock": clock,
    });
    if let (Some(m), Some(r)) = (k.as_object_mut(), grid.reserve.as_ref()) {
        m.extend(r.knobs());
    }
    k
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sets(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn the_switch_is_off_unless_it_says_table() {
        assert!(!on(&sets(&[])).unwrap());
        assert!(!on(&sets(&["corpus.wire=steiner"])).unwrap());
        assert!(on(&sets(&["corpus.wire=steiner", "corpus.wire=table"])).unwrap());
        let e = on(&sets(&["corpus.wire=extract"])).unwrap_err().to_string();
        assert!(e.contains("expected `table` or `steiner`"), "{e}");
    }

    #[test]
    fn the_clock_switch_takes_true_and_false() {
        assert!(!clock(&sets(&[])).unwrap());
        assert!(clock(&sets(&["corpus.wire_clock=true"])).unwrap());
        assert!(clock(&sets(&["corpus.wire_clock=1"])).is_err());
    }

    #[test]
    fn both_switches_stay_out_of_the_run_command() {
        assert!(is_switch("corpus.wire=table"));
        assert!(is_switch("corpus.wire_clock=true"));
        assert!(!is_switch("corpus.scan=true"));
        assert!(!is_switch("timing.wire=table"));
    }

    #[test]
    fn the_knobs_carry_the_grid_of_the_kit() {
        let g = RouteGrid {
            tile_um: 6.9,
            min_layer: "met1".into(),
            max_layer: "met4".into(),
            reserve: Some(crate::pulp::kit_wire::ReserveKit {
                max: Some(1.0),
                min: Some(1.0),
                mid: None,
                slope: None,
                rudy_weight: None,
                layers: Vec::new(),
            }),
        };
        let k = knobs(&g, true);
        assert_eq!(k["route.estimate.reserve_max"], 1.0);
        assert_eq!(k["route.estimate.reserve_min"], 1.0);
        assert!(k.get("route.estimate.reserve_mid").is_none());
        assert_eq!(k["timing.wire"], "table");
        assert_eq!(k["timing.table_tile_um"], 6.9);
        assert_eq!(k["timing.table_layer_range"][1], "met4");
        assert_eq!(k["timing.table_clock"], true);
    }
}
