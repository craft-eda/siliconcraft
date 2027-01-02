//! The clocks of an equivalence run: the knob `equiv.clock`, or the clocks that the constraints of the
//! design create on ports.

use craft_api::diag::Diagnostic;
use craft_db::constraints::{Cmd, Constraints, ObjSpec, Query, QueryKind};
use craft_text::glob::Pattern;
use fc_equiv::model::seq::{ClockPort, ClockSpec};

use crate::codes::{EQUIV_CLOCK_SOURCE, EQUIV_CLOCKS_FROM};

/// What the clocks of the constraints are.
#[derive(Debug, Default, PartialEq, Eq)]
struct Found {
    /// The ports, in the order of their first command.
    ports: Vec<String>,
    /// The clocks that are on no port, for the note.
    others: Vec<String>,
}

/// The clocks of the run: those of the knob, which the caller has read, else the ports of
/// `create_clock` with both edges and a note that names them. `None` when neither gives one.
///
/// # Errors
/// `APP1011` for a source whose ports cannot be told without the design.
pub fn clocks(
    knob: Option<ClockSpec>,
    constraints: &Constraints,
) -> Result<Option<(ClockSpec, Vec<Diagnostic>)>, Diagnostic> {
    if let Some(given) = knob {
        return Ok(Some((given, Vec::new())));
    }
    let found = of_constraints(constraints)?;
    if found.ports.is_empty() {
        return Ok(None);
    }
    let mut text = format!(
        "`equiv.clock` is empty: the clocks of the run are the ports of `create_clock` in {}: {}",
        constraints.files.join(", "),
        found.ports.join(", ")
    );
    if !found.others.is_empty() {
        text = format!(
            "{text}; these clocks are on no port and are left out: {}",
            found.others.join(", ")
        );
    }
    let ports = found.ports.into_iter().map(|port| ClockPort {
        port,
        pos: true,
        neg: true,
    });
    Ok(Some((
        ClockSpec::Several(ports.collect()),
        vec![Diagnostic::new(EQUIV_CLOCKS_FROM, text)],
    )))
}

fn of_constraints(constraints: &Constraints) -> Result<Found, Diagnostic> {
    let mut out = Found::default();
    for c in &constraints.cmds {
        let Cmd::CreateClock { name, sources, .. } = &c.cmd else {
            continue;
        };
        let clock = || name.clone().unwrap_or_else(|| "without a name".to_owned());
        let mut ports = Vec::new();
        for s in sources {
            ports.extend(ports_of(s, &clock())?);
        }
        if ports.is_empty() {
            out.others.push(clock());
        }
        for p in ports {
            if !out.ports.contains(&p) {
                out.ports.push(p);
            }
        }
    }
    Ok(out)
}

/// The ports that a source of the clock `clock` names: none for a pin.
fn ports_of(source: &ObjSpec, clock: &str) -> Result<Vec<String>, Diagnostic> {
    let bad = |why: &str| {
        Diagnostic::new(
            EQUIV_CLOCK_SOURCE,
            format!("the source of the clock `{clock}` in the constraints {why}"),
        )
    };
    let literal = |text: &str| {
        let name = Pattern::parse(text).literal();
        name.ok_or_else(|| bad(&format!("is the pattern `{text}` and no port name")))
    };
    match source {
        // A bare name with a hierarchy separator is a pin.
        ObjSpec::Name { text, .. } if craft_core::hier_name::split_pin(text).is_some() => {
            Ok(Vec::new())
        }
        ObjSpec::Name { text, .. } => Ok(vec![literal(text)?]),
        ObjSpec::Query(q) if q.kind == QueryKind::Pins => Ok(Vec::new()),
        ObjSpec::Query(q) if *q == Query::plain(QueryKind::Ports, q.patterns.clone(), q.at) => {
            q.patterns.iter().map(|p| literal(p)).collect()
        }
        ObjSpec::Query(_) => Err(bad("is a query with an option and no list of port names")),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "tests")]
mod tests {
    use craft_db::constraints::{Constraint, SrcSpan};

    use super::*;

    const AT: SrcSpan = SrcSpan { start: 0, end: 0 };

    fn clock(name: &str, sources: Vec<ObjSpec>) -> Constraint {
        Constraint {
            file: 0,
            at: AT,
            cmd: Cmd::CreateClock {
                name: Some(name.to_owned()),
                period: 1.0,
                waveform: None,
                sources,
                add: false,
            },
        }
    }

    fn query(kind: QueryKind, patterns: &[&str]) -> ObjSpec {
        let patterns = patterns.iter().map(|p| (*p).to_owned()).collect();
        ObjSpec::Query(Query::plain(kind, patterns, AT))
    }

    fn of(cmds: Vec<Constraint>) -> Constraints {
        Constraints {
            files: vec!["top.sdc".to_owned()],
            file_modes: vec!["default".to_owned()],
            cmds,
        }
    }

    #[test]
    fn the_ports_of_the_constraints_are_the_clocks_with_both_edges() {
        let name = |text: &str| ObjSpec::Name {
            text: text.to_owned(),
            at: AT,
        };
        let c = of(vec![
            clock("a", vec![query(QueryKind::Ports, &["clk_a"])]),
            clock(
                "b",
                vec![name("clk_b"), query(QueryKind::Ports, &["clk_a"])],
            ),
            clock("v", vec![]),
            clock("p", vec![query(QueryKind::Pins, &["u0/q"]), name("u1/q")]),
        ]);
        let (spec, notes) = clocks(None, &c).unwrap().unwrap();
        let both = |port: &str| ClockPort {
            port: port.to_owned(),
            pos: true,
            neg: true,
        };
        assert_eq!(spec, ClockSpec::Several(vec![both("clk_a"), both("clk_b")]));
        assert_eq!(notes.len(), 1);
        assert_eq!(notes[0].code().as_str(), "APP1010");
        assert_eq!(
            notes[0].message,
            "`equiv.clock` is empty: the clocks of the run are the ports of `create_clock` in \
             top.sdc: clk_a, clk_b; these clocks are on no port and are left out: v, p"
        );
        // The knob wins and needs no note.
        let one = clocks(Some(ClockSpec::None), &c).unwrap().unwrap();
        assert_eq!(one, (ClockSpec::None, vec![]));
        assert!(clocks(None, &of(vec![])).unwrap().is_none());
    }

    #[test]
    fn a_source_that_is_no_port_name_is_refused() {
        let c = of(vec![clock("a", vec![query(QueryKind::Ports, &["clk*"])])]);
        let e = clocks(None, &c).unwrap_err();
        assert_eq!(e.code().as_str(), "APP1011");
        assert!(e.message.contains("the pattern `clk*`"), "{}", e.message);
        let mut q = Query::plain(QueryKind::Ports, vec!["clk".to_owned()], AT);
        q.regexp = true;
        let e = clocks(None, &of(vec![clock("a", vec![ObjSpec::Query(q)])])).unwrap_err();
        assert_eq!(e.code().as_str(), "APP1011");
        assert!(e.message.contains("`a`"), "{}", e.message);
    }
}
