//! The reading of the knob `equiv.clock`, shared by the equivalence commands and by the commands
//! that name the clock of a design (`synth.remove_unread`).

use sc_api::diag::{Code, Diagnostic};

use crate::model::ir::Edge;
use crate::model::seq::ClockSpec;

/// Reads the words of the knob `equiv.clock`: `["none"]` for a design without a register, or a
/// clock port and its edge. `missing` is the code of an empty list and `bad` the code of any other
/// shape.
///
/// # Errors
/// `missing` for no word; `bad` for an edge that is not `posedge` or `negedge`, or another shape.
pub fn parse(words: &[String], missing: Code, bad: Code) -> Result<ClockSpec, Diagnostic> {
    match words {
        [] => Err(Diagnostic::new(
            missing,
            "`equiv.clock` has no value: give [\"none\"] for a design without a register, or \
             the clock port and its edge, for example [\"clk_i\", \"posedge\"]",
        )),
        [one] if one == "none" => Ok(ClockSpec::None),
        [port, edge] if !port.is_empty() && port != "none" => {
            let edge = match edge.as_str() {
                "posedge" => Edge::Pos,
                "negedge" => Edge::Neg,
                other => {
                    return Err(Diagnostic::new(
                        bad,
                        format!("`equiv.clock` edge `{other}` is not `posedge` or `negedge`"),
                    ));
                }
            };
            Ok(ClockSpec::One {
                port: port.clone(),
                edge,
            })
        }
        _ => Err(Diagnostic::new(
            bad,
            format!(
                "`equiv.clock` has {} entries: give [\"none\"] or a port and an edge",
                words.len()
            ),
        )),
    }
}
