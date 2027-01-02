//! The reading of the knob `equiv.clock`, shared by the equivalence commands and by the commands
//! that name the clock of a design (the stage `dce`).

use craft_api::diag::{Code, Diagnostic};

use crate::model::ir::Edge;
use crate::model::seq::{ClockPort, ClockSpec};

/// Reads the words of the knob `equiv.clock`: `["none"]` for a design without a register, or pairs of
/// a clock port and an edge. One pair is one clock. Several pairs name every edge that a register
/// uses; a port with both edges is named twice. `missing` is the code of an empty list and `bad` the
/// code of any other shape.
///
/// # Errors
/// `missing` for no word; `bad` for an edge that is not `posedge` or `negedge`, a pair that is given
/// twice, or another shape.
pub fn parse(words: &[String], missing: Code, bad: Code) -> Result<ClockSpec, Diagnostic> {
    match words {
        [] => {
            return Err(Diagnostic::new(
                missing,
                "`equiv.clock` has no value: give [\"none\"] for a design without a register, or \
                 the clock port and its edge, for example [\"clk_i\", \"posedge\"]",
            ));
        }
        [one] if one == "none" => return Ok(ClockSpec::None),
        _ => {}
    }
    let mut ports: Vec<ClockPort> = Vec::new();
    for pair in words.chunks(2) {
        let [port, edge] = pair else {
            return Err(shape(words, bad));
        };
        if port.is_empty() || port == "none" {
            return Err(shape(words, bad));
        }
        let falls = match edge.as_str() {
            "posedge" => false,
            "negedge" => true,
            other => {
                return Err(Diagnostic::new(
                    bad,
                    format!("`equiv.clock` edge `{other}` is not `posedge` or `negedge`"),
                ));
            }
        };
        let k = ports.iter().position(|p| p.port == *port);
        let k = k.unwrap_or_else(|| {
            ports.push(ClockPort {
                port: port.clone(),
                pos: false,
                neg: false,
            });
            ports.len() - 1
        });
        let at = if falls {
            &mut ports[k].neg
        } else {
            &mut ports[k].pos
        };
        if std::mem::replace(at, true) {
            return Err(Diagnostic::new(
                bad,
                format!("`equiv.clock` names the {edge} of `{port}` twice"),
            ));
        }
    }
    Ok(match (words, &ports[..]) {
        ([_, _], [one]) => ClockSpec::One {
            port: one.port.clone(),
            edge: if one.neg { Edge::Neg } else { Edge::Pos },
        },
        _ => ClockSpec::Several(ports),
    })
}

fn shape(words: &[String], bad: Code) -> Diagnostic {
    Diagnostic::new(
        bad,
        format!(
            "`equiv.clock` has {} {}: give [\"none\"] or a port and an edge for each clock",
            words.len(),
            if words.len() == 1 { "entry" } else { "entries" }
        ),
    )
}

#[cfg(test)]
mod tests {
    use super::parse;
    use craft_api::diag::Code;

    #[test]
    fn a_wrong_shape_counts_its_entries() {
        const BAD: Code = Code::error("EQV0000");
        let text = |words: &[&str]| {
            let words: Vec<String> = words.iter().map(|w| (*w).to_owned()).collect();
            parse(&words, BAD, BAD).unwrap_err().message
        };
        assert!(text(&["clk_i"]).starts_with("`equiv.clock` has 1 entry: "));
        assert!(text(&["a", "posedge", "b"]).starts_with("`equiv.clock` has 3 entries: "));
    }
}
