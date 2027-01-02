//! `read`: SDC text to the constraint model.
//!
//! The evaluator runs the text; each evaluated command goes to its parser by the construct
//! table. A command the table does not know is an error, an ignored one is a folded note,
//! and an error row is an error.

use super::cmds::{Cx, PARSERS};
use super::constructs::find;
use super::eval::{Command, Skip, Vars, eval_skipping};
use super::ports::PortNames;
use crate::codes::{SDC0002, SDC0003, SDC0004, SDC0015, SDC0033, SDC0034};
use crate::coverage::{Support, Tally};
use crate::model::Constraint;
use crate::{ReadResult, Span};
use craft_api::diag::{Diagnostic, Location, Severity};
use std::rc::Rc;

/// The span of a diagnostic location.
fn span_of(d: &Diagnostic) -> Option<Span> {
    match d.locations.first() {
        Some(Location::Span { start, end, .. }) => Some(Span {
            start: *start,
            end: *end,
        }),
        _ => None,
    }
}

/// Reads SDC text. Every `Constraint.file` is 0; `Txn::add_constraints` sets it.
///
/// # Errors
///
/// The diagnostics, when there is at least one error.
pub fn read(src: &[u8], file: &str) -> ReadResult<Vec<Constraint>> {
    read_with(src, file, None)
}

/// [`read`] with the port bits of the top module, which `sizeof_collection` counts for
/// `get_ports`, `all_inputs` and `all_outputs`. Without them the size of such a query is
/// `SDC0018`.
///
/// # Errors
///
/// The diagnostics, when there is at least one error.
pub fn read_with(src: &[u8], file: &str, ports: Option<&PortNames>) -> ReadResult<Vec<Constraint>> {
    read_in(src, file, ports, &mut Vars::new())
}

/// [`read_with`] with variables that are set before the first command; at the end `vars` holds
/// the text variables of the file, which the next file of the flow starts with.
///
/// # Errors
///
/// The diagnostics, when there is at least one error.
pub fn read_in(
    src: &[u8],
    file: &str,
    ports: Option<&PortNames>,
    vars: &mut Vars,
) -> ReadResult<Vec<Constraint>> {
    read_skipping(src, file, ports, vars, &[])
}

/// [`read_in`] that leaves out the commands of `skips` (see [`eval_skipping`]).
///
/// # Errors
///
/// The diagnostics, when there is at least one error.
pub fn read_skipping(
    src: &[u8],
    file: &str,
    ports: Option<&PortNames>,
    vars: &mut Vars,
    skips: &[Skip],
) -> ReadResult<Vec<Constraint>> {
    let (cmds, eval_diags) = eval_skipping(src, file, ports, vars, skips);
    let mut cx = Cx {
        src,
        file,
        diags: Vec::new(),
        tally: Tally::new(),
        scope: Rc::default(),
    };
    // The evaluator notes `-quiet` once per use; fold them with the other ignored constructs.
    for d in eval_diags {
        let folded = (d.code() == SDC0003)
            .then(|| {
                let ctx = d.payload["context"].as_str()?;
                let name = d.payload["construct"].as_str()?;
                Some((ctx.to_owned(), name.to_owned(), span_of(&d)?))
            })
            .flatten();
        match folded {
            Some((ctx, name, at)) => {
                let note = find(&ctx, &name).map_or("", |r| r.note);
                cx.tally.ignored(SDC0003, &ctx, &name, at, note);
            }
            None => cx.diags.push(d),
        }
    }
    let mut out = Vec::with_capacity(cmds.len());
    for c in &cmds {
        cx.scope = Rc::clone(&c.scope);
        if let Some(cmd) = command(&mut cx, c) {
            out.push(Constraint {
                file: 0,
                at: c.at.into(),
                cmd,
            });
        }
    }
    let mut diags = cx.diags;
    diags.extend(cx.tally.finish(file));
    // Source order; the sort is stable, so diagnostics at one place keep their order.
    diags.sort_by_key(|d| match d.locations.first() {
        Some(Location::Span { start, .. }) => *start,
        _ => 0,
    });
    if diags.iter().any(|d| d.severity() == Severity::Error) {
        Err(diags)
    } else {
        Ok((out, diags))
    }
}

/// Parses one command by its row of the construct table.
fn command(cx: &mut Cx<'_>, c: &Command) -> Option<crate::model::Cmd> {
    let name = c.name.value.as_str();
    let error = |cx: &mut Cx<'_>, code, msg: String| {
        cx.diags
            .push(Diagnostic::new(code, msg).at(c.name.span.loc(cx.file)));
    };
    let Some(row) = find("top", name) else {
        error(cx, SDC0004, format!("unknown command `{name}`"));
        return None;
    };
    match row.support {
        Support::Error => {
            error(
                cx,
                SDC0002,
                format!("`{name}` is not supported: {}", row.note),
            );
            None
        }
        Support::Ignored => {
            let code = if name == "set_wire_load_mode" {
                SDC0034
            } else {
                SDC0003
            };
            cx.tally.ignored(code, "top", name, c.name.span, row.note);
            None
        }
        Support::Warned => {
            let code = if name == "set_clock_gating_check" {
                SDC0033
            } else {
                SDC0015
            };
            cx.tally.warned(code, "top", name, c.name.span, row.note);
            None
        }
        Support::Supported => {
            let Some((_, parse)) = PARSERS.iter().find(|(n, _)| *n == name) else {
                // The evaluator runs these commands; one that comes here was spelled in a way
                // it did not take, and storing it would drop it.
                let msg = format!("`{name}` is run by the evaluator and cannot be stored");
                error(cx, SDC0002, msg);
                return None;
            };
            parse(cx, c).ok()
        }
    }
}

#[cfg(test)]
#[allow(clippy::float_cmp)]
mod tests {
    use super::super::cmds;
    use super::*;
    use crate::codes::{SDC0005, SDC0006};
    use crate::constructs::{CONSTRUCTS, PARSED};
    use crate::model::SrcSpan;
    use crate::model::{
        ClockSel, Cmd, EarlyLate, GroupKind, IoDir, LoadKind, MinMax, ObjSpec, PathClass, PathSpec,
        Query, QueryKind, RiseFall, SenseKind, SetupHold, StartEnd, Unit,
    };
    use std::collections::BTreeSet;

    fn run(src: &str) -> Result<(Vec<Constraint>, Vec<Diagnostic>), Vec<Diagnostic>> {
        let r = read(src.as_bytes(), "t.sdc");
        let all = match &r {
            Ok((_, d)) | Err(d) => d,
        };
        for d in all {
            assert!(!d.locations.is_empty(), "{d:?}");
            for l in &d.locations {
                crate::span::assert_location_in_bounds(l, "t.sdc", src.len());
            }
        }
        r
    }

    fn cmds(src: &str) -> Vec<Cmd> {
        match run(src) {
            Ok((c, d)) => {
                assert!(d.iter().all(|d| d.severity() == Severity::Note), "{d:?}");
                for c in &c {
                    assert_eq!(c.file, 0);
                }
                c.into_iter().map(|c| c.cmd).collect()
            }
            Err(d) => panic!("{d:?}"),
        }
    }

    fn one(src: &str) -> Cmd {
        let mut c = cmds(src);
        assert_eq!(c.len(), 1, "{c:?}");
        c.remove(0)
    }

    fn errs(src: &str) -> Vec<Diagnostic> {
        match run(src) {
            Err(d) => d,
            Ok(ok) => panic!("no error: {ok:?}"),
        }
    }

    fn codes(d: &[Diagnostic]) -> Vec<&str> {
        d.iter().map(|d| d.code().as_str()).collect()
    }

    fn text<'a>(src: &'a str, d: &Diagnostic) -> &'a str {
        match &d.locations[..] {
            [Location::Span { start, end, .. }] => {
                &src[craft_api::diag::text_index(*start)..craft_api::diag::text_index(*end)]
            }
            other => panic!("{other:?}"),
        }
    }

    /// The span of the first `needle` in `src` at or after `from`.
    fn sp(src: &str, needle: &str, from: usize) -> SrcSpan {
        let start = src[from..].find(needle).expect(needle) + from;
        SrcSpan {
            start: u32::try_from(start).unwrap(),
            end: u32::try_from(start + needle.len()).unwrap(),
        }
    }

    /// A bare name, found after the text `after`.
    fn nm(src: &str, after: &str, text: &str) -> ObjSpec {
        let from = src.find(after).expect(after) + after.len();
        ObjSpec::Name {
            text: text.to_owned(),
            at: sp(src, text, from),
        }
    }

    fn query(src: &str, after: &str, bracket: &str, kind: QueryKind, pats: &[&str]) -> ObjSpec {
        let from = src.find(after).expect(after);
        ObjSpec::Query(Query {
            kind,
            patterns: pats.iter().map(|s| (*s).to_owned()).collect(),
            regexp: false,
            nocase: false,
            hierarchical: false,
            reg_clocks: Vec::new(),
            reg_rise_clocks: Vec::new(),
            reg_fall_clocks: Vec::new(),
            reg_result: None,
            filter: None,
            leaf: false,
            segments: false,
            of_objects: Vec::new(),
            objects: Vec::new(),
            at: sp(src, bracket, from),
        })
    }

    fn ports(src: &str, bracket: &str, pats: &[&str]) -> ObjSpec {
        query(src, "", bracket, QueryKind::Ports, pats)
    }

    #[test]
    fn create_clock_virtual() {
        let src = "create_clock -name vclk -period 10";
        assert_eq!(
            one(src),
            Cmd::CreateClock {
                name: Some("vclk".into()),
                period: 10.0,
                waveform: None,
                sources: Vec::new(),
                add: false,
            }
        );
        let d = errs("create_clock -period 10");
        assert_eq!(codes(&d), ["SDC0010"]);
        let d = errs("create_clock -name c");
        assert_eq!(codes(&d), ["SDC0010"]);
        let d = errs("create_clock -name c -period 0");
        assert_eq!(codes(&d), ["SDC0005"]);
        let d = errs("create_clock -name c -period 1e999");
        assert_eq!(codes(&d), [SDC0005.as_str()]);
        let src = "create_clock -period 10 -add [get_ports clk]";
        let d = errs(src);
        assert_eq!(codes(&d), ["SDC0010"]);
        assert_eq!(text(src, &d[0]), "-add");
    }

    #[test]
    fn create_clock_waveform() {
        let src = "create_clock -name clk -period 1e1 -waveform {0 2.5} -add [get_ports clk]\n\
                   create_clock -period 4 {clk2 clk3}";
        let c = cmds(src);
        assert_eq!(
            c[0],
            Cmd::CreateClock {
                name: Some("clk".into()),
                period: 10.0,
                waveform: Some(vec![0.0, 2.5]),
                sources: vec![ports(src, "[get_ports clk]", &["clk"])],
                add: true,
            }
        );
        assert_eq!(
            c[1],
            Cmd::CreateClock {
                name: None,
                period: 4.0,
                waveform: None,
                sources: vec![nm(src, "4 {", "clk2"), nm(src, "4 {", "clk3")],
                add: false,
            }
        );
        for bad in [
            "{0}",
            "{0 1 2}",
            "{3 1}",
            "{a b}",
            "{-1 2}",
            "{0 4}",
            "{1 5}",
            "{0 1 2 9}",
        ] {
            let d = errs(&format!("create_clock -name c -period 4 -waveform {bad}"));
            assert_eq!(codes(&d), ["SDC0005"], "{bad}: {d:?}");
        }
        let d = errs("create_clock -name c -period 4 -waveform {}");
        assert_eq!(codes(&d), ["SDC0005"], "{d:?}");
    }

    #[test]
    fn generated_clock_option_rules() {
        let src = "create_generated_clock -name g -source [get_pins u/CK] -master_clock [get_clocks c] \
                   -divide_by 2 -invert -add [get_pins u/Q]";
        assert_eq!(
            one(src),
            Cmd::CreateGeneratedClock {
                name: Some("g".into()),
                source: vec![query(
                    src,
                    "",
                    "[get_pins u/CK]",
                    QueryKind::Pins,
                    &["u/CK"]
                )],
                master: Some(query(src, "", "[get_clocks c]", QueryKind::Clocks, &["c"])),
                divide_by: Some(2),
                multiply_by: None,
                edges: None,
                invert: true,
                add: true,
                targets: vec![query(src, "", "[get_pins u/Q]", QueryKind::Pins, &["u/Q"])],
            }
        );
        let src =
            "create_generated_clock -source clk -master_clock c -edges {1 3 5} -multiply_by 2 q";
        let d = errs(src);
        assert_eq!(codes(&d), ["SDC0011"]);
        assert_eq!(text(src, &d[0]), "-multiply_by");
        let base = "create_generated_clock -source clk ";
        for (opts, at) in [
            ("-divide_by 2 -multiply_by 3", "-multiply_by"),
            ("-divide_by 2 -edges {1 3 5}", "-edges"),
        ] {
            let src = format!("{base}{opts} q");
            let d = errs(&src);
            assert_eq!(codes(&d), ["SDC0011"], "{opts}");
            assert_eq!(text(&src, &d[0]), at, "{opts}");
        }
        for (opts, at) in [
            ("-edges {1 3}", "{1 3}"),
            ("-edges {1 3 5 7}", "{1 3 5 7}"),
            ("-edges {1 5 3}", "{1 5 3}"),
        ] {
            let src = format!("{base}{opts} q");
            let d = errs(&src);
            assert_eq!(codes(&d), ["SDC0005"], "{opts}");
            assert_eq!(text(&src, &d[0]), at, "{opts}");
        }
        let src = format!("{base}-divide_by 2 -add q");
        let d = errs(&src);
        assert_eq!(codes(&d), ["SDC0010"]);
        assert_eq!(text(&src, &d[0]), "-add");
        let src = format!("{base}q");
        let d = errs(&src);
        assert_eq!(codes(&d), ["SDC0010"]);
        for o in ["-divide_by", "-multiply_by", "-edges"] {
            assert!(d[0].message.contains(o), "{}", d[0].message);
        }
        let c = one(&format!("{base}-edges {{1 3 5}} q"));
        assert!(matches!(c, Cmd::CreateGeneratedClock { edges: Some(e), .. } if e == [1, 3, 5]));
        for (opt, note) in [
            ("-edge_shift {0 1 2}", "edge shifts"),
            ("-duty_cycle 50", "duty"),
            ("-combinational", "combinational"),
        ] {
            let src = format!("{base}{opt} q");
            let d = errs(&src);
            assert_eq!(codes(&d), ["SDC0002"], "{opt}");
            assert!(d[0].message.contains(note), "{}", d[0].message);
            assert!(text(&src, &d[0]).starts_with(opt.split(' ').next().unwrap()));
        }
        assert_eq!(codes(&errs("create_generated_clock q")), ["SDC0010"]);
        assert_eq!(
            codes(&errs("create_generated_clock -source clk")),
            ["SDC0010"]
        );
        assert_eq!(
            codes(&errs("create_generated_clock -source clk -divide_by 0 q")),
            ["SDC0005"]
        );
        assert_eq!(
            codes(&errs("create_generated_clock -source clk -divide_by 1.5 q")),
            ["SDC0005"]
        );
    }

    #[test]
    fn clock_transition_is_stored() {
        let src = "set_clock_transition -fall -max 0.2 [get_clocks c]";
        assert_eq!(
            one(src),
            Cmd::SetClockTransition {
                value: 0.2,
                rf: RiseFall::Fall,
                mm: MinMax::Max,
                clocks: vec![query(src, "", "[get_clocks c]", QueryKind::Clocks, &["c"])],
            }
        );
        let (_, d) = run("set_clock_transition 0.1 [get_clocks c]").unwrap();
        assert!(d.is_empty(), "{d:?}");
        assert_eq!(codes(&errs("set_clock_transition 1")), ["SDC0010"]);
        assert_eq!(
            codes(&errs("set_clock_transition 1 [get_ports p]")),
            ["SDC0005"]
        );
    }

    #[test]
    fn latency_and_uncertainty() {
        let src = "set_clock_latency -source -late -rise -clock [get_clocks c] -1.5 [get_ports p]";
        assert_eq!(
            one(src),
            Cmd::SetClockLatency {
                value: -1.5,
                source: true,
                rf: RiseFall::Rise,
                mm: MinMax::Both,
                el: EarlyLate::Late,
                clocks: vec![query(src, "", "[get_clocks c]", QueryKind::Clocks, &["c"])],
                objects: vec![ports(src, "[get_ports p]", &["p"])],
            }
        );
        let src = "set_clock_uncertainty -setup -rise_from [get_clocks a] -to [get_clocks b] 0.2";
        assert_eq!(
            one(src),
            Cmd::SetClockUncertainty {
                value: 0.2,
                sh: SetupHold::Setup,
                from: Some(ClockSel {
                    edge: RiseFall::Rise,
                    clocks: vec![query(src, "", "[get_clocks a]", QueryKind::Clocks, &["a"])],
                }),
                to: Some(ClockSel {
                    edge: RiseFall::Both,
                    clocks: vec![query(src, "", "[get_clocks b]", QueryKind::Clocks, &["b"])],
                }),
                objects: Vec::new(),
            }
        );
        let src = "set_clock_uncertainty 0.1 [get_clocks a]";
        assert!(matches!(
            one(src),
            Cmd::SetClockUncertainty {
                sh: SetupHold::Both,
                from: None,
                to: None,
                ..
            }
        ));
        assert_eq!(codes(&errs("set_clock_uncertainty 0.1")), ["SDC0010"]);
        assert_eq!(
            codes(&errs("set_clock_uncertainty -from a 0.1")),
            ["SDC0010"]
        );
        assert_eq!(
            codes(&errs(
                "set_clock_uncertainty -from a -rise_from a -to b 0.1"
            )),
            ["SDC0011"]
        );
        assert_eq!(
            codes(&errs("set_clock_uncertainty -from a -to b 0.1 p")),
            ["SDC0011"]
        );
        assert_eq!(codes(&errs("set_clock_latency 1")), ["SDC0010"]);
        assert_eq!(codes(&errs("set_clock_latency p")), ["SDC0005"]);
    }

    #[test]
    fn clock_groups() {
        let src = "set_clock_groups -name g -asynchronous -allow_paths -group [get_clocks a] -group {b c}";
        assert_eq!(
            one(src),
            Cmd::SetClockGroups {
                name: Some("g".into()),
                kind: GroupKind::Asynchronous,
                groups: vec![
                    vec![query(src, "", "[get_clocks a]", QueryKind::Clocks, &["a"])],
                    vec![nm(src, "-group {", "b"), nm(src, "-group {", "c")],
                ],
                allow_paths: true,
            }
        );
        let c = one("set_clock_groups -physically_exclusive -group a");
        assert!(matches!(
            c,
            Cmd::SetClockGroups {
                kind: GroupKind::PhysicallyExclusive,
                name: None,
                allow_paths: false,
                ..
            }
        ));
        assert_eq!(codes(&errs("set_clock_groups -asynchronous")), ["SDC0010"]);
        assert_eq!(codes(&errs("set_clock_groups -group a")), ["SDC0010"]);
        assert_eq!(
            codes(&errs(
                "set_clock_groups -asynchronous -logically_exclusive -group a"
            )),
            ["SDC0011"]
        );
        assert_eq!(
            codes(&errs("set_clock_groups -asynchronous -group {}")),
            ["SDC0010"]
        );
    }

    #[test]
    fn io_delay_options() {
        let src = "set_input_delay -clock [get_clocks c] -clock_fall -add_delay -max -rise 2.5 [get_ports {a b}]";
        assert_eq!(
            one(src),
            Cmd::SetIoDelay {
                dir: IoDir::Input,
                value: 2.5,
                clock: Some(query(src, "", "[get_clocks c]", QueryKind::Clocks, &["c"])),
                clock_fall: true,
                add_delay: true,
                source_latency_included: false,
                network_latency_included: false,
                reference_pin: None,
                rf: RiseFall::Rise,
                mm: MinMax::Max,
                ports: vec![ports(src, "[get_ports {a b}]", &["a", "b"])],
            }
        );
        let src = "set_output_delay 1 -clock c [all_outputs]";
        assert_eq!(
            one(src),
            Cmd::SetIoDelay {
                dir: IoDir::Output,
                value: 1.0,
                clock: Some(nm(src, "-clock ", "c")),
                clock_fall: false,
                add_delay: false,
                source_latency_included: false,
                network_latency_included: false,
                reference_pin: None,
                rf: RiseFall::Both,
                mm: MinMax::Both,
                ports: vec![query(src, "", "[all_outputs]", QueryKind::AllOutputs, &[])],
            }
        );
        assert_eq!(codes(&errs("set_input_delay 1")), ["SDC0010"]);
        let src = "set_input_delay 1 [get_ports a]";
        let d = errs(src);
        assert_eq!(codes(&d), ["SDC0010"]);
        assert!(d[0].message.contains("-clock"), "{}", d[0].message);
        assert_eq!(
            codes(&errs("set_output_delay 1 [get_ports a]")),
            ["SDC0010"]
        );
        assert_eq!(codes(&errs("set_input_delay -clock")), ["SDC0010"]);
        assert_eq!(
            codes(&errs("set_input_delay -clock c x [get_ports a]")),
            ["SDC0005"]
        );
        assert_eq!(
            codes(&errs("set_input_delay 1 [get_ports a] [get_ports b]")),
            ["SDC0014"]
        );
        assert_eq!(
            codes(&errs(
                "set_input_delay -clock [get_clocks {a b}] 1 [get_ports a]"
            )),
            ["SDC0005"]
        );
    }

    #[test]
    fn load_driving_cell_transition() {
        let src = "set_load -pin_load -max 0.5 [get_ports o]";
        assert_eq!(
            one(src),
            Cmd::SetLoad {
                value: 0.5,
                mm: MinMax::Max,
                kind: LoadKind::Pin,
                objects: vec![ports(src, "[get_ports o]", &["o"])],
            }
        );
        let c = one("set_load -wire_load 1 o");
        assert!(matches!(
            c,
            Cmd::SetLoad {
                kind: LoadKind::Wire,
                mm: MinMax::Both,
                ..
            }
        ));
        let c = one("set_load 1 o");
        assert!(matches!(
            c,
            Cmd::SetLoad {
                kind: LoadKind::Total,
                ..
            }
        ));
        assert_eq!(
            codes(&errs("set_load -pin_load -wire_load 1 o")),
            ["SDC0011"]
        );
        assert_eq!(codes(&errs("set_load 1")), ["SDC0010"]);
        let src = "set_input_transition -fall -min 0.1 [get_ports a]";
        assert_eq!(
            one(src),
            Cmd::SetInputTransition {
                value: 0.1,
                rf: RiseFall::Fall,
                mm: MinMax::Min,
                ports: vec![ports(src, "[get_ports a]", &["a"])],
            }
        );
        assert_eq!(codes(&errs("set_input_transition -1 a")), ["SDC0005"]);
    }

    #[test]
    fn propagated_clock_is_stored() {
        let src = "set_propagated_clock [get_clocks c]";
        assert_eq!(
            one(src),
            Cmd::SetPropagatedClock {
                objects: vec![query(src, "", "[get_clocks c]", QueryKind::Clocks, &["c"])],
            }
        );
        let src = "set_propagated_clock u/CK";
        assert_eq!(
            one(src),
            Cmd::SetPropagatedClock {
                objects: vec![nm(src, "set_propagated_clock ", "u/CK")],
            }
        );
        let d = errs("set_propagated_clock");
        assert_eq!(codes(&d), ["SDC0010"]);
        assert!(
            d[0].message.contains("clocks, ports or pins"),
            "{}",
            d[0].message
        );
        let src = "set_propagated_clock a b";
        let d = errs(src);
        assert_eq!(codes(&d), ["SDC0014"]);
        assert_eq!(text(src, &d[0]), "b");
        let src = "set_propagated_clock -rise a";
        let d = errs(src);
        assert_eq!(codes(&d), ["SDC0006"]);
        assert_eq!(text(src, &d[0]), "-rise");
    }

    #[test]
    fn ideal_network_is_stored_and_the_other_ideal_commands_warn() {
        let src = "set_ideal_network -no_propagate [get_ports rst]";
        assert_eq!(
            one(src),
            Cmd::SetIdealNetwork {
                no_propagate: true,
                objects: vec![ports(src, "[get_ports rst]", &["rst"])],
            }
        );
        let src = "set_ideal_network rst";
        assert_eq!(
            one(src),
            Cmd::SetIdealNetwork {
                no_propagate: false,
                objects: vec![nm(src, "set_ideal_network ", "rst")],
            }
        );
        assert_eq!(codes(&errs("set_ideal_network")), ["SDC0010"]);
        assert_eq!(codes(&errs("set_ideal_network a b")), ["SDC0014"]);
        assert_eq!(codes(&errs("set_ideal_network -rise a")), ["SDC0006"]);
        for (src, text) in [
            ("set_ideal_latency 1 -rise a", "ideal latency"),
            ("set_ideal_transition 1 -max a", "ideal transition"),
        ] {
            let (c, d) = run(src).unwrap();
            assert!(c.is_empty(), "{src}");
            assert_eq!(codes(&d), ["SDC0015"], "{src}");
            assert_eq!(d[0].severity(), Severity::Warning, "{src}");
            assert!(d[0].message.contains(text), "{}", d[0].message);
            assert!(!d[0].message.contains('#'), "{}", d[0].message);
        }
    }

    #[test]
    fn case_analysis_is_stored_with_a_constant_value() {
        let src = "set_case_analysis 1 [get_ports test_mode]";
        assert_eq!(
            one(src),
            Cmd::SetCaseAnalysis {
                value: true,
                objects: vec![ports(src, "[get_ports test_mode]", &["test_mode"])],
            }
        );
        let src = "set_case_analysis 0 u/sel";
        assert_eq!(
            one(src),
            Cmd::SetCaseAnalysis {
                value: false,
                objects: vec![nm(src, "set_case_analysis 0 ", "u/sel")],
            }
        );
        // An edge value is not a constant: it is refused, never read as 0 or 1.
        for v in ["rising", "falling", "2"] {
            let d = errs(&format!("set_case_analysis {v} a"));
            assert_eq!(codes(&d), ["SDC0020"], "{v}");
            assert!(d[0].message.contains("must be 0 or 1"), "{}", d[0].message);
        }
        assert_eq!(codes(&errs("set_case_analysis 1")), ["SDC0010"]);
        assert_eq!(codes(&errs("set_case_analysis 1 a b")), ["SDC0014"]);
    }

    #[test]
    fn design_rule_limits_are_stored() {
        use crate::model::PathClass;
        let src = "set_max_transition -clock_path -rise 0.2 [get_ports a]";
        assert_eq!(
            one(src),
            Cmd::SetMaxTransition {
                value: 0.2,
                rf: RiseFall::Rise,
                path: PathClass::Clock,
                objects: vec![ports(src, "[get_ports a]", &["a"])],
            }
        );
        // Both path options, or neither, are every path.
        let both = "set_max_transition -data_path -clock_path 1 [get_ports a]";
        assert!(matches!(
            one(both),
            Cmd::SetMaxTransition {
                path: PathClass::Both,
                rf: RiseFall::Both,
                ..
            }
        ));
        let src = "set_max_capacitance -data_path 0.5 [current_design]";
        assert_eq!(
            one(src),
            Cmd::SetMaxCapacitance {
                value: 0.5,
                path: PathClass::Data,
                objects: vec![query(src, "", "[current_design]", QueryKind::Design, &[])],
            }
        );
        let src = "set_max_fanout 8 top";
        assert_eq!(
            one(src),
            Cmd::SetMaxFanout {
                value: 8.0,
                objects: vec![nm(src, "set_max_fanout 8 ", "top")],
            }
        );
        // The command `current_design NAME` is still a command, and a query needs no name.
        assert!(matches!(
            one("current_design top"),
            Cmd::CurrentDesign { .. }
        ));
        // A limit is not negative, and the options are those of the table.
        assert_eq!(codes(&errs("set_max_fanout -1 a")), ["SDC0005"]);
        assert_eq!(codes(&errs("set_max_fanout 1")), ["SDC0010"]);
        assert_eq!(codes(&errs("set_max_fanout -rise 1 a")), ["SDC0006"]);
        assert_eq!(codes(&errs("set_max_capacitance -rise 1 a")), ["SDC0006"]);
        assert_eq!(codes(&errs("set_max_transition 1 a b")), ["SDC0014"]);
        // The minimum capacitance is still skipped with a note.
        let (c, d) = run("set_min_capacitance 1 a").unwrap();
        assert_eq!(c.len(), 0);
        assert_eq!(codes(&d), ["SDC0003"]);
    }

    #[test]
    fn driving_cell_transitions() {
        let src = "set_driving_cell -lib_cell BUFX2 -library lib -pin Y -from_pin A -rise -min \
                   -input_transition_rise 0.1 -input_transition_fall 2e-1 [get_ports in]";
        assert_eq!(
            one(src),
            Cmd::SetDrivingCell {
                lib_cell: "BUFX2".into(),
                library: Some("lib".into()),
                pin: Some("Y".into()),
                from_pin: Some("A".into()),
                rf: RiseFall::Rise,
                mm: MinMax::Min,
                input_transition_rise: Some(0.1),
                input_transition_fall: Some(0.2),
                ports: vec![ports(src, "[get_ports in]", &["in"])],
            }
        );
        let c = one("set_driving_cell -lib_cell B in");
        assert!(matches!(
            c,
            Cmd::SetDrivingCell {
                library: None,
                pin: None,
                from_pin: None,
                input_transition_rise: None,
                input_transition_fall: None,
                rf: RiseFall::Both,
                mm: MinMax::Both,
                ..
            }
        ));
        assert_eq!(codes(&errs("set_driving_cell in")), ["SDC0010"]);
        assert_eq!(codes(&errs("set_driving_cell -lib_cell B")), ["SDC0010"]);
        assert_eq!(
            codes(&errs(
                "set_driving_cell -lib_cell B -input_transition_rise -1 in"
            )),
            ["SDC0005"]
        );
        assert_eq!(
            codes(&errs("set_driving_cell -lib_cell [get_ports x] in")),
            ["SDC0005"]
        );
    }

    #[test]
    fn exceptions_with_through() {
        let src = "set_false_path -from [get_clocks a] -through [get_pins u1/A] -through [get_pins u2/A] -to [all_outputs]";
        assert_eq!(
            one(src),
            Cmd::SetFalsePath {
                sh: SetupHold::Both,
                rf: RiseFall::Both,
                path: PathSpec {
                    from: vec![query(src, "", "[get_clocks a]", QueryKind::Clocks, &["a"])],
                    to: vec![query(src, "", "[all_outputs]", QueryKind::AllOutputs, &[])],
                    through: vec![
                        vec![query(
                            src,
                            "",
                            "[get_pins u1/A]",
                            QueryKind::Pins,
                            &["u1/A"]
                        )],
                        vec![query(
                            src,
                            "",
                            "[get_pins u2/A]",
                            QueryKind::Pins,
                            &["u2/A"]
                        )],
                    ],
                    through_rf: vec![RiseFall::Both, RiseFall::Both],
                },
            }
        );
        let src = "set_false_path -hold -fall_to y -from x";
        assert_eq!(
            one(src),
            Cmd::SetFalsePath {
                sh: SetupHold::Hold,
                rf: RiseFall::Fall,
                path: PathSpec {
                    from: vec![nm(src, "-from", "x")],
                    to: vec![nm(src, "-fall_to", "y")],
                    through: Vec::new(),
                    through_rf: Vec::new(),
                },
            }
        );
        assert_eq!(codes(&errs("set_false_path")), ["SDC0010"]);
        assert_eq!(codes(&errs("set_false_path -from {}")), ["SDC0010"]);
        assert_eq!(codes(&errs("set_false_path -to a -rise_to b")), ["SDC0011"]);
        assert_eq!(
            codes(&errs("set_false_path -rise_to a -fall_to b")),
            ["SDC0011"]
        );
        assert_eq!(codes(&errs("set_false_path -from a b")), ["SDC0014"]);
        let c = one("set_false_path -setup -hold -to y");
        assert!(matches!(
            c,
            Cmd::SetFalsePath {
                sh: SetupHold::Both,
                ..
            }
        ));
    }

    #[test]
    fn multicycle_reference() {
        let src = "set_multicycle_path -setup -end 2 -from a -to b";
        assert_eq!(
            one(src),
            Cmd::SetMulticyclePath {
                multiplier: 2,
                sh: Some(SetupHold::Setup),
                rf: RiseFall::Both,
                reference: Some(StartEnd::End),
                path: PathSpec {
                    from: vec![nm(src, "-from", "a")],
                    to: vec![nm(src, "-to", "b")],
                    through: Vec::new(),
                    through_rf: Vec::new(),
                },
            }
        );
        let c = one("set_multicycle_path 3 -rise_to b");
        assert!(matches!(
            c,
            Cmd::SetMulticyclePath {
                multiplier: 3,
                sh: None,
                reference: None,
                rf: RiseFall::Rise,
                ..
            }
        ));
        let c = one("set_multicycle_path -setup -hold 0 -from a");
        assert!(matches!(
            c,
            Cmd::SetMulticyclePath {
                sh: Some(SetupHold::Both),
                multiplier: 0,
                ..
            }
        ));
        assert_eq!(
            codes(&errs("set_multicycle_path -start -end 2 -from a")),
            ["SDC0011"]
        );
        assert_eq!(codes(&errs("set_multicycle_path -from a")), ["SDC0010"]);
        assert_eq!(codes(&errs("set_multicycle_path -1 -from a")), ["SDC0005"]);
        assert_eq!(codes(&errs("set_multicycle_path 2")), ["SDC0010"]);
    }

    #[test]
    fn max_delay() {
        let src = "set_max_delay -fall_to [get_ports o] 3.5 -from i";
        assert_eq!(
            one(src),
            Cmd::SetMaxDelay {
                value: 3.5,
                rf: RiseFall::Fall,
                path: PathSpec {
                    from: vec![nm(src, "-from", "i")],
                    to: vec![ports(src, "[get_ports o]", &["o"])],
                    through: Vec::new(),
                    through_rf: Vec::new(),
                },
            }
        );
        assert_eq!(codes(&errs("set_max_delay -from i")), ["SDC0010"]);
        assert_eq!(codes(&errs("set_max_delay 1")), ["SDC0010"]);
    }

    #[test]
    fn set_units_values() {
        let c = one("set_units -time ns -capacitance pF");
        assert_eq!(
            c,
            Cmd::SetUnits {
                time: Some(Unit {
                    multiplier: 1.0,
                    unit: "ns".into()
                }),
                capacitance: Some(Unit {
                    multiplier: 1.0,
                    unit: "pF".into()
                }),
                resistance: None,
                voltage: None,
                current: None,
                power: None,
            }
        );
        let c =
            one("set_units -time 1e-1ns -resistance 1kOhm -voltage 1V -current 0.5mA -power 1uW");
        assert!(
            matches!(&c, Cmd::SetUnits { time: Some(t), current: Some(i), .. }
            if t.multiplier == 0.1 && t.unit == "ns" && i.multiplier == 0.5 && i.unit == "mA")
        );
        assert_eq!(codes(&errs("set_units")), ["SDC0010"]);
        assert_eq!(codes(&errs("set_units -time pF")), ["SDC0005"]);
        assert_eq!(codes(&errs("set_units -time 0ns")), ["SDC0005"]);
        assert_eq!(codes(&errs("set_units -time")), ["SDC0010"]);
    }

    #[test]
    fn current_design_name() {
        assert_eq!(
            one("current_design top"),
            Cmd::CurrentDesign { name: "top".into() }
        );
        assert_eq!(codes(&errs("current_design")), ["SDC0010"]);
        assert_eq!(codes(&errs("current_design a b")), ["SDC0014"]);
    }

    #[test]
    fn variables_hold_queries() {
        let src = "set p [get_ports x]\nset per 1e1\nset c clk\n\
                   create_clock -name $c -period $per $p";
        assert_eq!(
            one(src),
            Cmd::CreateClock {
                name: Some("clk".into()),
                period: 10.0,
                waveform: None,
                sources: vec![ports(src, "[get_ports x]", &["x"])],
                add: false,
            }
        );
    }

    #[test]
    fn ignored_commands_fold() {
        let src = "set_max_area 4\nset_max_area 5\nset_max_area 6\nset_ideal_transition 0.1 [get_pins c]\ncurrent_design t";
        let (c, d) = run(src).unwrap();
        assert_eq!(c.len(), 1);
        assert_eq!(codes(&d), ["SDC0003", "SDC0015"]);
        assert_eq!(d[0].payload["count"], 3);
        assert_eq!(d[0].severity(), Severity::Note);
        assert_eq!(text(src, &d[0]), "set_max_area");
        assert_eq!(d[1].payload["count"], 1);
        assert_eq!(d[1].severity(), Severity::Warning);
        assert!(
            d[1].message.contains("the ideal transition is not applied"),
            "{}",
            d[1].message
        );
        assert!(!d[1].message.contains('#'), "{}", d[1].message);
        assert_eq!(text(src, &d[1]), "set_ideal_transition");
    }

    #[test]
    fn commands_that_can_make_timing_optimistic_warn() {
        let rows = [
            (
                "set_ideal_latency 1 [get_pins p]",
                "the ideal latency is not applied",
            ),
            (
                "set_ideal_transition 1 [get_pins p]",
                "the ideal transition is not applied",
            ),
            (
                "set_min_pulse_width 1 [get_clocks c]",
                "the check is not done",
            ),
            ("set_data_check 1 -from a -to b", "the check is not done"),
        ];
        for (src, what) in rows {
            let (c, d) = run(&format!("{src}\n{src}")).unwrap();
            assert!(c.is_empty(), "{src}");
            assert_eq!(codes(&d), ["SDC0015"], "{src}");
            assert_eq!(d[0].severity(), Severity::Warning, "{src}");
            assert_eq!(d[0].payload["count"], 2, "{src}");
            assert!(d[0].message.contains(what), "{src}: {}", d[0].message);
            assert!(!d[0].message.contains('#'), "{src}: {}", d[0].message);
        }
        for src in ["set_timing_derate 1.1", "set_max_time_borrow 1 a"] {
            assert_eq!(codes(&run(src).unwrap_err()), ["SDC0002"], "{src}");
        }
    }

    #[test]
    fn clock_gating_check_margins_warn_with_their_own_code() {
        let src = "set_clock_gating_check -rise -setup 0 \nset_clock_gating_check -fall -setup 0 \ncurrent_design t";
        let (c, d) = run(src).unwrap();
        assert_eq!(c.len(), 1);
        assert_eq!(codes(&d), ["SDC0033"], "{d:?}");
        assert_eq!(d[0].severity(), Severity::Warning);
        assert_eq!(d[0].payload["count"], 2);
        assert_eq!(text(src, &d[0]), "set_clock_gating_check");
        assert!(
            d[0].message
                .contains("the margins of the gating checks are not applied"),
            "{}",
            d[0].message
        );
    }

    #[test]
    fn wire_load_mode_is_a_note_with_its_own_code() {
        let src = "set_wire_load_mode enclosed\ncurrent_design t";
        let (c, d) = run(src).unwrap();
        assert_eq!(c.len(), 1);
        assert_eq!(codes(&d), ["SDC0034"], "{d:?}");
        assert_eq!(d[0].severity(), Severity::Note);
        assert_eq!(d[0].payload["count"], 1);
        assert_eq!(text(src, &d[0]), "set_wire_load_mode");
        assert!(
            d[0].message.contains("no wire load model is applied"),
            "{}",
            d[0].message
        );
        // The commands that name a model stay errors.
        let d = errs("set_wire_load_model -name x");
        assert_eq!(codes(&d), ["SDC0002"]);
        assert!(
            d[0].message.contains("wire load models"),
            "{}",
            d[0].message
        );
    }

    #[test]
    fn ignored_options_fold_and_keep_the_command() {
        let src = "create_clock -name a -period 1 -comment {x y}\ncreate_clock -name b -period 2 -comment z";
        let (c, d) = run(src).unwrap();
        assert_eq!(c.len(), 2);
        assert_eq!(codes(&d), ["SDC0003"]);
        assert_eq!(d[0].payload["count"], 2);
        assert_eq!(text(src, &d[0]), "-comment");
        assert!(matches!(&c[1].cmd, Cmd::CreateClock { period, .. } if *period == 2.0));
        let src = "set_load 1 [get_ports -quiet a]\nset_load 1 [get_ports -quiet b]";
        let (_, d) = run(src).unwrap();
        assert_eq!(codes(&d), ["SDC0003"]);
        assert_eq!(d[0].payload["count"], 2);
        assert_eq!(text(src, &d[0]), "-quiet");
    }

    #[test]
    fn unknown_command() {
        let src = "bogus_cmd 1\ncurrent_design t";
        let d = errs(src);
        assert_eq!(codes(&d), ["SDC0004"]);
        assert_eq!(text(src, &d[0]), "bogus_cmd");
    }

    #[test]
    fn top_level_query_rejected() {
        let src = "get_ports x\ncurrent_design t";
        let d = errs(src);
        assert_eq!(codes(&d), ["SDC0002"]);
        assert_eq!(text(src, &d[0]), "get_ports");
    }

    #[test]
    fn parsers_cover_parsed() {
        let have: BTreeSet<&str> = cmds::PARSERS.iter().map(|(n, _)| *n).collect();
        let want: BTreeSet<&str> = PARSED.iter().copied().collect();
        assert_eq!(have, want);
        assert_eq!(cmds::PARSERS.len(), want.len());
    }

    #[test]
    fn derate_is_error() {
        let src = "set_timing_derate -early 0.9 [get_cells *]";
        let d = errs(src);
        assert_eq!(codes(&d), ["SDC0002"]);
        assert!(!d[0].message.contains('#'), "{}", d[0].message);
        assert!(
            d[0].message.contains("derating is not supported"),
            "{}",
            d[0].message
        );
        assert_eq!(text(src, &d[0]), "set_timing_derate");
        assert_eq!(codes(&errs("set_max_time_borrow 1 c")), ["SDC0002"]);
    }

    #[test]
    fn forbidden_commands() {
        let src = "foreach p {a b} { puts $p }\nproc f {} { }\nsource x.sdc\ncurrent_design t";
        let d = errs(src);
        assert_eq!(codes(&d), ["SDC0002", "SDC0002", "SDC0002"]);
        assert_eq!(text(src, &d[0]), "foreach");
        assert_eq!(text(src, &d[1]), "proc");
        assert_eq!(text(src, &d[2]), "source");
        assert!(!d[0].message.contains('#'));
        // The command after them is still read: no SDC0004 or parse error for it, and a
        // second error after them is still found.
        let src = "source x.sdc\ncurrent_design\n";
        assert_eq!(codes(&errs(src)), ["SDC0002", "SDC0010"]);
    }

    #[test]
    fn unknown_option() {
        let src = "create_clock -name c -period 1 -bogus 3";
        let d = errs(src);
        assert_eq!(codes(&d), [SDC0006.as_str()]);
        assert_eq!(text(src, &d[0]), "-bogus");
        assert_eq!(codes(&errs("set_load -min 1 -zap a")), ["SDC0006"]);
        // A command that has no options still rejects one.
        assert_eq!(codes(&errs("current_design -x t")), ["SDC0006"]);
    }

    #[test]
    fn repeated_option_is_rejected() {
        let src = "create_clock -period 1 -period 2 -name c";
        let d = errs(src);
        assert_eq!(codes(&d), ["SDC0014"]);
        assert_eq!(text(src, &d[0]), "-period");
    }

    #[test]
    fn negative_numbers_are_values() {
        let c = one("set_input_delay -clock c -0.5 p");
        assert!(matches!(c, Cmd::SetIoDelay { value, .. } if value == -0.5));
    }

    #[test]
    fn negative_zero_is_normalised() {
        let c = one("set_clock_latency -0.0 p");
        assert!(matches!(c, Cmd::SetClockLatency { value, .. } if value.is_sign_positive()));
    }

    #[test]
    fn eval_errors_are_kept() {
        let d = errs("create_clock -name c -period $nope\ncurrent_design");
        assert_eq!(codes(&d), ["SDC0007", "SDC0010"]);
    }

    #[test]
    fn spans_cover_the_command() {
        let src = "current_design a\n  create_clock -name c -period 3\n";
        let (c, _) = run(src).unwrap();
        assert_eq!(
            &src[c[0].at.start as usize..c[0].at.end as usize],
            "current_design a"
        );
        assert!(src[c[1].at.start as usize..c[1].at.end as usize].starts_with("create_clock"));
        assert!(c[1].at.start <= c[1].at.end);
    }

    #[test]
    fn clock_options_take_only_clocks() {
        let site = |src: &str| {
            let d = errs(src);
            assert_eq!(codes(&d), ["SDC0005"], "{src}");
            assert_eq!(text(src, &d[0]), "[get_ports x]", "{src}");
        };
        site("create_generated_clock -source clk -master_clock [get_ports x] -divide_by 2 q");
        site("set_clock_latency -clock [get_ports x] 1 p");
        site("set_clock_uncertainty -from [get_ports x] -to c 0.1");
        site("set_clock_uncertainty -from c -to [get_ports x] 0.1");
        site("set_clock_groups -asynchronous -group [get_ports x]");
        site("set_input_delay -clock [get_ports x] 1 p");
        site("set_output_delay -clock [get_ports x] 1 p");
        for src in [
            "create_generated_clock -source clk -master_clock {} -divide_by 2 q",
            "set_clock_latency -clock {} 1 p",
            "set_clock_uncertainty -from {} -to c 0.1",
            "set_clock_groups -asynchronous -group {}",
            "set_input_delay -clock {} 1 p",
        ] {
            assert_eq!(codes(&errs(src)), ["SDC0010"], "{src}");
        }
        // Names and clock queries are accepted at every site.
        cmds("set_clock_latency -clock [get_clocks {a b}] 1 p");
        cmds("set_clock_groups -asynchronous -group {a b} -group [get_clocks c]");
    }

    #[test]
    fn units_need_a_known_prefix() {
        for (src, at) in [
            ("set_units -time Ens", "Ens"),
            ("set_units -time xs", "xs"),
            ("set_units -resistance kohm", "kohm"),
            // SDC 2.2 gives no spelling, so this one is refused rather than guessed.
            ("set_units -resistance ohm", "ohm"),
        ] {
            let d = errs(src);
            assert_eq!(codes(&d), ["SDC0005"], "{src}");
            assert_eq!(text(src, &d[0]), at, "{src}");
        }
        for u in ["s", "fs", "ps", "ns", "us", "ms", "ks", "Ms", "Gs"] {
            cmds(&format!("set_units -time {u}"));
        }
        cmds("set_units -resistance kOhm -capacitance fF -power uW");
    }

    #[test]
    fn value_checks_use_sdc0005() {
        let d = errs("set_clock_latency -1e999 p");
        assert_eq!(codes(&d), ["SDC0005"]);
        assert_eq!(codes(&errs("set_load -1 p")), ["SDC0005"]);
        let c = one("set_load 0 p");
        assert!(matches!(c, Cmd::SetLoad { .. }));
    }

    #[test]
    fn query_inside_a_variable_is_one_object() {
        let src = "set p [get_ports {a b}]\nset_input_delay 1 -clock clk $p";
        assert_eq!(
            one(src),
            Cmd::SetIoDelay {
                dir: IoDir::Input,
                value: 1.0,
                clock: Some(nm(src, "-clock ", "clk")),
                clock_fall: false,
                add_delay: false,
                source_latency_included: false,
                network_latency_included: false,
                reference_pin: None,
                rf: RiseFall::Both,
                mm: MinMax::Both,
                ports: vec![ports(src, "[get_ports {a b}]", &["a", "b"])],
            }
        );
    }

    #[test]
    fn top_level_query_has_its_own_message() {
        let d = errs("get_ports x");
        assert_eq!(codes(&d), ["SDC0002"]);
        // The evaluator rejects it first; the message names the rule.
        assert!(d[0].message.contains("object query"), "{}", d[0].message);
        assert!(d[0].message.contains("brackets"), "{}", d[0].message);
        let d = errs("expr 1");
        assert_eq!(codes(&d), ["SDC0002"]);
    }

    #[test]
    fn diagnostics_come_in_source_order() {
        let src =
            "current_design\nbogus\ncreate_clock -period $nope\nset_max_area 1\ncurrent_design a b";
        let d = errs(src);
        assert_eq!(
            codes(&d),
            ["SDC0010", "SDC0004", "SDC0007", "SDC0003", "SDC0014"]
        );
        let starts: Vec<u64> = d.iter().filter_map(span_start).collect();
        assert!(starts.windows(2).all(|w| w[0] <= w[1]), "{starts:?}");
    }

    fn span_start(d: &Diagnostic) -> Option<u64> {
        match d.locations.first() {
            Some(Location::Span { start, .. }) => Some(*start),
            _ => None,
        }
    }

    #[test]
    fn example_file_reads_clean() {
        let src = craft_testdata::EXAMPLE_SDC;
        let (c, d) = run(src).unwrap();
        assert!(d.is_empty(), "{d:?}");
        assert!(c.len() > 10);
        // Every supported (command, option) pair appears on one line of the file.
        for row in CONSTRUCTS
            .iter()
            .filter(|r| r.support == Support::Supported)
        {
            let cmd = row.context.strip_suffix(" argument").unwrap_or(row.context);
            if row.context == "top" {
                if PARSED.contains(&row.name) {
                    assert!(
                        src.lines()
                            .any(|l| l.split_whitespace().next() == Some(row.name)),
                        "{}",
                        row.name
                    );
                }
            } else if PARSED.contains(&cmd) && row.name.starts_with('-') {
                let found = src.lines().any(|l| {
                    let mut w = l.split_whitespace();
                    w.next() == Some(cmd) && w.any(|w| w == row.name)
                });
                assert!(found, "{} {}", row.context, row.name);
            }
        }
        let kinds: BTreeSet<&str> = c
            .iter()
            .map(|c| match c.cmd {
                Cmd::CreateClock { .. } => "create_clock",
                Cmd::CreateGeneratedClock { .. } => "create_generated_clock",
                Cmd::SetClockLatency { .. } => "set_clock_latency",
                Cmd::SetClockTransition { .. } => "set_clock_transition",
                Cmd::SetClockUncertainty { .. } => "set_clock_uncertainty",
                Cmd::SetClockGroups { .. } => "set_clock_groups",
                Cmd::SetIoDelay {
                    dir: IoDir::Input, ..
                } => "set_input_delay",
                Cmd::SetIoDelay {
                    dir: IoDir::Output, ..
                } => "set_output_delay",
                Cmd::SetLoad { .. } | Cmd::SetLoadOf { .. } => "set_load",
                Cmd::SetSense { .. } => "set_sense",
                Cmd::SetDisableClockGatingCheck { .. } => "set_disable_clock_gating_check",
                Cmd::SetDontTouch { .. } => "set_dont_touch",
                Cmd::SetDrivingCell { .. } => "set_driving_cell",
                Cmd::SetInputTransition { .. } => "set_input_transition",
                Cmd::SetCaseAnalysis { .. } => "set_case_analysis",
                Cmd::SetIdealNetwork { .. } => "set_ideal_network",
                Cmd::SetPropagatedClock { .. } => "set_propagated_clock",
                Cmd::SetMaxTransition { .. } => "set_max_transition",
                Cmd::SetMaxCapacitance { .. } => "set_max_capacitance",
                Cmd::SetMaxFanout { .. } => "set_max_fanout",
                Cmd::SetFalsePath { .. } => "set_false_path",
                Cmd::SetMulticyclePath { .. } => "set_multicycle_path",
                Cmd::SetMaxDelay { .. } => "set_max_delay",
                Cmd::SetUnits { .. } => "set_units",
                Cmd::CurrentDesign { .. } => "current_design",
                Cmd::SetIoLatency { .. } | Cmd::KnownMissing { .. } => {
                    unreachable!("the reader never makes it")
                }
            })
            .collect();
        assert_eq!(kinds, PARSED.iter().copied().collect());
    }

    #[test]
    fn hostile_sdc_inputs() {
        // A variable that names itself is undefined at the use, not a loop.
        let src = "set a $a";
        let d = errs(src);
        assert_eq!(codes(&d), ["SDC0007"]);
        assert_eq!(text(src, &d[0]), "$a");

        // 100,000 queries and uses: one stored query per use.
        let n = 100_000;
        let src = "set x [get_ports *]\nset_load 1 $x\n".repeat(n);
        let (c, d) = run(&src).unwrap();
        assert!(d.is_empty(), "{:?}", d.first());
        assert_eq!(c.len(), n);
        let queries: usize = c
            .iter()
            .map(|c| match &c.cmd {
                Cmd::SetLoad { objects, .. } => objects.len(),
                other => panic!("{other:?}"),
            })
            .sum();
        assert_eq!(queries, n);

        // An unclosed brace at the start of 1 MiB: one error at the brace.
        let src = format!("{{{}", "a ".repeat(1 << 19));
        let d = errs(&src);
        assert_eq!(codes(&d), ["SDC0001"]);
        assert_eq!(text(&src, &d[0]), "{");

        // One element too many in a list.
        let src = format!("set_load 1 [get_ports {{{}}}]", "a ".repeat((1 << 20) + 1));
        let d = errs(&src);
        assert_eq!(codes(&d), ["SDC0009"]);
        let (start, end) = match &d[0].locations[..] {
            [Location::Span { start, end, .. }] => (
                craft_api::diag::text_index(*start),
                craft_api::diag::text_index(*end),
            ),
            other => panic!("{other:?}"),
        };
        assert!(start < end && end <= src.len(), "{start}..{end}");

        // Exactly the limit is fine.
        let src = format!("set_load 1 [get_ports {{{}}}]", "a ".repeat(1 << 20));
        let (c, d) = run(&src).unwrap();
        assert!(d.is_empty() && c.len() == 1);

        // Invalid UTF-8 in a pattern: the span is the bad byte.
        let src = b"set_load 1 [get_ports {a\xff}]";
        let Err(d) = read(src, "t.sdc") else {
            panic!("no error")
        };
        assert_eq!(codes(&d), ["SDC0001"]);
        assert!(matches!(
            &d[0].locations[..],
            [Location::Span {
                start: 24,
                end: 25,
                ..
            }]
        ));
    }

    #[test]
    fn mixed_file_reports_every_error() {
        let src = "create_clock\nbogus\nset_load x\ncurrent_design t\n";
        let d = errs(src);
        assert_eq!(codes(&d), ["SDC0010", "SDC0004", "SDC0005"]);
    }

    #[test]
    fn queries_follow_the_separator_and_bare_names_are_refused() {
        let src = "set_hierarchy_separator .\nset_false_path -from [get_cells {u1.a}] -to [get_pins {u2.D}]";
        let Cmd::SetFalsePath { path, .. } = one(src) else {
            panic!()
        };
        assert_eq!(
            path.from,
            vec![query(
                src,
                "",
                "[get_cells {u1.a}]",
                QueryKind::Cells,
                &["u1/a"]
            )]
        );
        assert_eq!(
            path.to,
            vec![query(
                src,
                "",
                "[get_pins {u2.D}]",
                QueryKind::Pins,
                &["u2/D"]
            )]
        );
        // A bare name has no kind, so `.` may be part of a port or clock name: never rewritten.
        let src = "set_hierarchy_separator .\nset_false_path -from u1.a";
        let d = errs(src);
        assert_eq!(codes(&d), ["SDC0017"]);
        assert_eq!(text(src, &d[0]), "u1.a");
        // The name of a clock is not an object reference.
        let src = "set_hierarchy_separator .\ncreate_clock -name core.clk -period 1\nset_false_path -from core.clk";
        let d = errs(src);
        assert_eq!(codes(&d), ["SDC0017"]);
        assert_eq!(text(src, &d[0]), "core.clk");
        assert!(d[0].message.contains("core.clk"), "{}", d[0].message);
        let src = "set_hierarchy_separator .\nset_clock_latency 0.1 clk.a";
        let d = errs(src);
        assert_eq!(codes(&d), ["SDC0017"]);
        assert_eq!(text(src, &d[0]), "clk.a");
        let src = "set_hierarchy_separator .\nset_false_path -from {a\\.b}";
        let d = errs(src);
        assert_eq!(codes(&d), ["SDC0017"]);
        assert!(d[0].message.contains("backslash"), "{}", d[0].message);
    }

    #[test]
    fn current_instance_rewrites_cell_pin_and_net_queries_only() {
        let src = "current_instance u1\nset_false_path -from [get_cells r*] -to [get_pins {x/D}]";
        let Cmd::SetFalsePath { path, .. } = one(src) else {
            panic!()
        };
        assert_eq!(
            path.from,
            vec![query(
                src,
                "",
                "[get_cells r*]",
                QueryKind::Cells,
                &["u1/r*"]
            )]
        );
        assert_eq!(
            path.to,
            vec![query(
                src,
                "",
                "[get_pins {x/D}]",
                QueryKind::Pins,
                &["u1/x/D"]
            )]
        );
        // Back at the top, names are as written.
        let src = "current_instance u1\ncurrent_instance\nset_false_path -from r";
        let Cmd::SetFalsePath { path, .. } = one(src) else {
            panic!()
        };
        assert_eq!(path.from, vec![nm(src, "-from ", "r")]);
    }

    #[test]
    fn bare_name_below_the_top_is_unresolved() {
        let src = "current_instance u1\nset_false_path -from r";
        let d = errs(src);
        assert_eq!(codes(&d), ["SDC0016"]);
        assert_eq!(text(src, &d[0]), "r");
        assert!(d[0].message.contains("`r`"), "{}", d[0].message);
        assert!(d[0].message.contains("u1"), "{}", d[0].message);
    }

    #[test]
    fn clock_name_below_the_top_is_unresolved() {
        let src = "current_instance u1\nset_clock_uncertainty -from clk 0.1 [get_cells x]";
        let d = errs(src);
        assert_eq!(codes(&d), ["SDC0016"]);
        assert_eq!(text(src, &d[0]), "clk");
        assert!(d[0].message.contains("`clk`"), "{}", d[0].message);
        assert!(d[0].message.contains("`u1`"), "{}", d[0].message);
    }

    #[test]
    fn bare_name_with_a_slash_under_another_separator_is_unrepresentable() {
        let src = "set_hierarchy_separator .\nset_false_path -from {a/b.c}";
        let d = errs(src);
        assert_eq!(codes(&d), ["SDC0017"]);
        assert_eq!(text(src, &d[0]), "a/b.c");
    }

    #[test]
    fn clock_names_are_not_rewritten_and_refuse_separators() {
        let src = "set_hierarchy_separator .\nset_clock_latency -clock a.b 0.1 [get_pins {u.p}]";
        let d = errs(src);
        assert_eq!(codes(&d), ["SDC0017"]);
        assert_eq!(text(src, &d[0]), "a.b");
        // A clock name with neither separator is read as written.
        let src = "set_hierarchy_separator .\nset_clock_latency -clock clk 0.1 [get_pins {u.p}]";
        let Cmd::SetClockLatency {
            clocks, objects, ..
        } = one(src)
        else {
            panic!()
        };
        assert_eq!(clocks, vec![nm(src, "-clock ", "clk")]);
        assert_eq!(
            objects,
            vec![query(
                src,
                "",
                "[get_pins {u.p}]",
                QueryKind::Pins,
                &["u/p"]
            )]
        );
    }

    #[test]
    fn scope_applies_when_the_command_is_read_not_when_a_variable_is_used() {
        // The text of a variable is a plain string; it is judged where it is used.
        let src = "set n u1.a\nset_false_path -from $n\nset_hierarchy_separator .\nset_false_path -from $n";
        let d = errs(src);
        assert_eq!(codes(&d), ["SDC0017"]);
        assert_eq!(text(src, &d[0]), "$n");
        assert!(d[0].message.contains("u1.a"), "{}", d[0].message);
        let second = src.rfind("$n").unwrap() as u64;
        assert!(matches!(&d[0].locations[..], [Location::Span { start, .. }] if *start == second));
    }

    #[test]
    fn current_design_below_the_top_is_unresolved() {
        let src = "current_instance u1\ncurrent_design top";
        let d = errs(src);
        assert_eq!(codes(&d), ["SDC0016"]);
        assert_eq!(text(src, &d[0]), "current_design");
        let _ = one("current_instance u1\ncurrent_instance\ncurrent_design top");
    }

    #[test]
    fn disable_timing_is_refused() {
        let src = "set_disable_timing -from A [get_cells m]";
        let d = errs(src);
        assert_eq!(codes(&d), ["SDC0002"]);
        assert_eq!(text(src, &d[0]), "set_disable_timing");
        assert!(d[0].message.contains("loop"), "{}", d[0].message);
    }

    fn notes(src: &str) -> (Vec<Cmd>, Vec<(String, String)>) {
        let (c, d) = run(src).unwrap();
        (
            c.into_iter().map(|c| c.cmd).collect(),
            d.iter()
                .map(|d| (d.code().as_str().to_owned(), d.message.clone()))
                .collect(),
        )
    }

    #[test]
    fn set_sense_and_its_spelling() {
        let src = "set_sense -type clock -negative -clock_leaf -clocks clk [get_pins u1/Y]";
        assert_eq!(
            one(src),
            Cmd::SetSense {
                kind: SenseKind::Negative,
                path: PathClass::Clock,
                clocks: vec![nm(src, "-clocks ", "clk")],
                clock_leaf: true,
                pins: vec![query(
                    src,
                    "",
                    "[get_pins u1/Y]",
                    QueryKind::Pins,
                    &["u1/Y"]
                )],
            }
        );
        let src = "set_clock_sense -stop_propagation -clocks [get_clocks c] top/q_reg*/Q";
        assert_eq!(
            one(src),
            Cmd::SetSense {
                kind: SenseKind::Stop,
                path: PathClass::Both,
                clocks: vec![query(src, "", "[get_clocks c]", QueryKind::Clocks, &["c"])],
                clock_leaf: false,
                pins: vec![nm(src, "[get_clocks c] ", "top/q_reg*/Q")],
            }
        );
        let c = one("set_sense -positive p");
        assert!(matches!(
            c,
            Cmd::SetSense {
                kind: SenseKind::Positive,
                ..
            }
        ));
    }

    #[test]
    fn set_sense_errors() {
        let cases = [
            ("set_sense p", "SDC0010", "needs one of"),
            ("set_sense -positive", "SDC0010", "needs the pins"),
            (
                "set_sense -positive -negative p",
                "SDC0011",
                "exclude each other",
            ),
            (
                "set_sense -positive -clocks a -clock b p",
                "SDC0026",
                "option `-clock` of `set_sense` is not clear",
            ),
            (
                "set_sense -type bad -positive p",
                "SDC0005",
                "takes `clock` or `data`, not `bad`",
            ),
            ("set_sense -non_unate p", "SDC0002", "not applied"),
            // `-clock` starts both `-clocks` and `-clock_leaf`, and no held reference has it.
            (
                "set_sense -stop_propagation -clock c p",
                "SDC0026",
                "option `-clock` of `set_sense` is not clear: it starts `-clock_leaf`, `-clocks`",
            ),
            (
                "set_clock_sense -stop_propagation -clock c p",
                "SDC0026",
                "option `-clock` of `set_sense` is not clear",
            ),
            ("set_sense -pulse p", "SDC0002", "not applied"),
            (
                "set_sense -logical_stop_propagation p",
                "SDC0002",
                "no held reference defines it",
            ),
            ("set_sense -positive p q", "SDC0014", "takes no argument"),
        ];
        for (src, code, msg) in cases {
            let d = errs(src);
            assert_eq!(codes(&d), [code], "{src}");
            assert!(d[0].message.contains(msg), "{src}: {}", d[0].message);
        }
    }

    #[test]
    fn disable_clock_gating_check_is_stored() {
        let src = "set_disable_clock_gating_check [get_cells -of_objects [get_pins u/Y]]";
        let Cmd::SetDisableClockGatingCheck { objects } = one(src) else {
            panic!();
        };
        let ObjSpec::Query(q) = &objects[0] else {
            panic!("{objects:?}");
        };
        assert_eq!(q.kind, QueryKind::Cells);
        let ObjSpec::Query(inner) = &q.of_objects[0] else {
            panic!("{q:?}");
        };
        assert_eq!(inner.kind, QueryKind::Pins);
        assert_eq!(codes(&errs("set_disable_clock_gating_check")), ["SDC0010"]);
        assert_eq!(
            codes(&errs("set_disable_clock_gating_check a b")),
            ["SDC0014"]
        );
        assert_eq!(
            codes(&errs("set_disable_clock_gating_check -x a")),
            ["SDC0006"]
        );
    }

    #[test]
    fn through_points_keep_their_transitions_in_order() {
        let Cmd::SetFalsePath { path, .. } =
            one("set_false_path -through a -fall_through b -rise_through c -through d -hold")
        else {
            panic!();
        };
        assert_eq!(path.through.len(), 4);
        assert_eq!(
            path.through_rf,
            [
                RiseFall::Both,
                RiseFall::Fall,
                RiseFall::Rise,
                RiseFall::Both
            ]
        );
        let Cmd::SetFalsePath { sh, path, .. } =
            one("set_false_path -hold -fall_through [get_pins u/OE]")
        else {
            panic!();
        };
        assert_eq!(sh, SetupHold::Hold);
        assert_eq!(path.through_rf, [RiseFall::Fall]);
        assert!(path.from.is_empty() && path.to.is_empty());
        let Cmd::SetMulticyclePath { path, .. } =
            one("set_multicycle_path 2 -rise_through a -to b")
        else {
            panic!();
        };
        assert_eq!(path.through_rf, [RiseFall::Rise]);
        let Cmd::SetMaxDelay { path, .. } = one("set_max_delay 3 -fall_through a -fall_through b")
        else {
            panic!();
        };
        assert_eq!(path.through_rf, [RiseFall::Fall, RiseFall::Fall]);
        // The start and the whole command keep their errors.
        let d = errs("set_false_path -rise_from a");
        assert_eq!(codes(&d), ["SDC0002"]);
        assert!(
            d[0].message.contains("transition at the start"),
            "{}",
            d[0].message
        );
        let d = errs("set_min_delay 1 -fall_through a");
        assert_eq!(codes(&d), ["SDC0002"]);
        assert!(d[0].message.contains("not checked"), "{}", d[0].message);
    }

    #[test]
    fn load_of_is_a_library_pin_load() {
        let src = "set_load -pin_load -max [load_of lib/cell/A] [get_ports o]";
        assert_eq!(
            one(src),
            Cmd::SetLoadOf {
                lib_pin: "lib/cell/A".to_owned(),
                mm: MinMax::Max,
                kind: LoadKind::Pin,
                objects: vec![ports(src, "[get_ports o]", &["o"])],
            }
        );
        assert_eq!(codes(&errs("set_load [load_of lib/cell/A]")), ["SDC0010"]);
        let d = errs("set_load [get_ports a] [get_ports o]");
        assert_eq!(codes(&d), ["SDC0005"]);
        assert!(
            d[0].message.contains("must be a finite number"),
            "{}",
            d[0].message
        );
    }

    #[test]
    fn puts_and_size_only_are_ignored_with_a_note() {
        let src = "puts \"Applying\"\nset_size_only -all_instances [get_cells -h *u_size_only*] true\nset_size_only [get_cells *y*]";
        let (c, n) = notes(src);
        assert!(c.is_empty(), "{c:?}");
        let got: Vec<&str> = n.iter().map(|n| n.0.as_str()).collect();
        assert_eq!(got, ["SDC0003", "SDC0003", "SDC0022"]);
        assert!(
            n[0].1.contains("ignored `puts` in `top` (1 time)"),
            "{}",
            n[0].1
        );
        assert!(
            n[0].1.contains("printing has no effect on timing"),
            "{}",
            n[0].1
        );
        assert!(
            n[1].1.contains("`set_size_only` in `top` (2 times)"),
            "{}",
            n[1].1
        );
    }

    #[test]
    #[allow(clippy::many_single_char_names, reason = "test code")]
    fn dont_touch_is_stored_with_its_value() {
        let (c, n) = notes(
            "set_dont_touch [get_cells *x*]\nset_dont_touch [get_nets n1] false\nset_dont_touch u1 1",
        );
        assert!(n.is_empty(), "{n:?}");
        let [
            Cmd::SetDontTouch {
                value: true,
                objects: a,
            },
            Cmd::SetDontTouch {
                value: false,
                objects: b,
            },
            Cmd::SetDontTouch {
                value: true,
                objects: _,
            },
        ] = &c[..]
        else {
            panic!("{c:?}");
        };
        let (ObjSpec::Query(a), ObjSpec::Query(b)) = (&a[0], &b[0]) else {
            panic!();
        };
        assert_eq!((a.kind, b.kind), (QueryKind::Cells, QueryKind::Nets));
        assert_eq!(codes(&errs("set_dont_touch")), ["SDC0010"]);
        assert_eq!(codes(&errs("set_dont_touch a true b")), ["SDC0014"]);
        assert_eq!(codes(&errs("set_dont_touch -x a")), ["SDC0006"]);
        let d = errs("set_dont_touch a maybe");
        assert_eq!(codes(&d), ["SDC0020"]);
        assert!(
            d[0].message.contains("must be true, false, 1 or 0"),
            "{}",
            d[0].message
        );
    }

    #[test]
    fn a_repeated_flag_is_read_once_with_a_note() {
        let (c, n) = notes("create_clock -name c -add -period 5 p -add");
        assert!(matches!(&c[..], [Cmd::CreateClock { add: true, .. }]));
        assert_eq!(n.len(), 1, "{n:?}");
        assert_eq!(n[0].0, "SDC0023");
        assert!(
            n[0].1
                .contains("flag `-add` of `create_clock` is given more than once"),
            "{}",
            n[0].1
        );
        // An option with a value is not a flag.
        let d = errs("create_clock -period 1 -period 2 p");
        assert_eq!(codes(&d), ["SDC0014"]);
        assert!(d[0].message.contains("`-period`"), "{}", d[0].message);
    }

    #[test]
    fn a_short_option_of_a_command_is_read_with_a_note() {
        let (c, n) = notes("set_clock_groups -async -group a -group b");
        assert!(matches!(
            &c[..],
            [Cmd::SetClockGroups {
                kind: GroupKind::Asynchronous,
                ..
            }]
        ));
        assert_eq!(n[0].0, "SDC0022");
        assert!(
            n[0].1
                .contains("`-async` of `set_clock_groups` is read as `-asynchronous`"),
            "{}",
            n[0].1
        );
        let (c, n) = notes("create_generated_clock -name g -source p -master c -divide_by 2 q");
        assert!(matches!(
            &c[..],
            [Cmd::CreateGeneratedClock {
                master: Some(_),
                ..
            }]
        ));
        assert_eq!(n.len(), 1, "{n:?}");
        let d = errs("set_clock_groups -a -group x -group y");
        assert_eq!(codes(&d), ["SDC0026"]);
        assert!(
            d[0].message
                .contains("not clear: it starts `-allow_paths`, `-asynchronous`"),
            "{}",
            d[0].message
        );
        // The whole name wins, and a name that no option starts is unknown.
        assert_eq!(codes(&errs("set_load -bogus 1 a")), ["SDC0006"]);
    }

    #[test]
    fn no_design_rule_takes_no_value() {
        let (c, n) = notes("set_driving_cell -no_design_rule -lib_cell BUF -pin X [get_ports i]");
        let [Cmd::SetDrivingCell { lib_cell, pin, .. }] = &c[..] else {
            panic!("{c:?}");
        };
        assert_eq!((lib_cell.as_str(), pin.as_deref()), ("BUF", Some("X")));
        assert_eq!(n.len(), 1, "{n:?}");
        assert!(n[0].1.contains("`-no_design_rule`"), "{}", n[0].1);
    }
}
