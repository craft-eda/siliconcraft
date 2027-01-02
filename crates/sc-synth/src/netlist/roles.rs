//! What the pins of a netlist do: which constant a driver gives. Which pins drive a net is
//! `craft_db::pin_role`.

use craft_db::library::Master;

/// The constant that the output pin `pin` of `master` gives, when the cell is a tie cell
/// ([`Master::tie_output`]).
#[must_use]
pub fn constant_output(master: &Master, pin: &str) -> Option<bool> {
    let i = master.pins.iter().position(|p| p.name == pin)?;
    [false, true]
        .into_iter()
        .find(|&v| master.tie_output(v) == Some(i))
}
