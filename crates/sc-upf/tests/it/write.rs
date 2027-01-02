//! The writer: read, write, read gives the same record.

use std::path::PathBuf;
use std::sync::Arc;

use proptest::prelude::*;
use sc_upf::intent::{Intent, Place};
use sc_upf::{Model, ReadOpts, read, resolve, write};

use super::{Fs, View, run_in};

fn no_place() -> Place {
    Place { file: 0, line: 0 }
}

/// The record without what is provenance: the files, the loads and every file and line.
pub fn normalized(i: &Intent) -> Intent {
    let mut i = i.clone();
    i.files.clear();
    i.loads.clear();
    // A legacy command may update from another scope, which the written form cannot.
    for t in &mut i.transitions {
        t.scope = craft_core::hier_name::HierPath::root();
    }
    macro_rules! strip {
        ($($f:ident),*) => {$(for p in &mut i.$f { p.at = no_place(); })*};
    }
    strip!(
        versions,
        supply_ports,
        supply_nets,
        supply_sets,
        associations,
        net_connections,
        set_connections,
        equivalences,
        correlations,
        variations,
        supply_states,
        logic_ports,
        logic_nets,
        logic_connections,
        power_states,
        transitions,
        groups,
        psts,
        switches,
        switch_maps,
        retention_lists,
        repeater_maps,
        retention_maps,
        interface_cells,
        cells,
        power_models,
        applications,
        parameters
    );
    for d in &mut i.domains {
        d.domain.at = (0, 0);
    }
    for s in &mut i.strategies {
        s.strategy.at = (0, 0);
    }
    for a in &mut i.design_attrs {
        a.at = a.at.map(|_| no_place());
    }
    for a in &mut i.port_attrs {
        a.at = a.at.map(|_| no_place());
    }
    i
}

fn intent_of(model: &Model, view: &Arc<View>) -> Option<Intent> {
    resolve(model, &**view, 1).ok().map(|(i, _)| i)
}

/// Writes the record of `model`, reads the text and resolves it again: the same record.
pub fn check_round_trip(model: &Model, view: &Arc<View>) {
    if model.files.len() != 1 {
        // A loaded file is written after the commands of its loader (see the writer).
        return;
    }
    let Some(first) = intent_of(model, view) else {
        return;
    };
    let text = match write(&first) {
        Ok(t) => t,
        // A model that a caught Tcl error stopped leaves entries no application explains.
        Err(e) if e.what.contains("did not finish") => return,
        Err(e) => panic!("{e}\nfrom {first:#?}"),
    };
    let (fs, _) = Fs::new(&[("/upf/out.upf", &text)]);
    let paths = [PathBuf::from("/upf/out.upf")];
    let again = match read(&paths, Box::new(fs), view.clone(), &ReadOpts::default()) {
        Ok((m, _)) => m,
        Err(d) => panic!("the written file does not read: {d:#?}\n{text}"),
    };
    let second = intent_of(&again, view).unwrap_or_else(|| panic!("does not resolve\n{text}"));
    assert_eq!(normalized(&first), normalized(&second), "{text}");
    // The text is the same when written twice.
    assert_eq!(write(&second).unwrap(), text, "the text is not stable");
}

fn two_domain_view() -> View {
    View::new(
        "top",
        &[("u_sw", "sw")],
        &[("", "u_iso_y0"), ("", "u_iso_y1"), ("", "u_ls_y0")],
    )
    .port("", "sw_en", Some(sc_upf::model::Direction::In))
    .port("", "iso_en_n", Some(sc_upf::model::Direction::In))
    .port("u_sw", "y0", Some(sc_upf::model::Direction::Out))
    .port("u_sw", "y1", Some(sc_upf::model::Direction::Out))
}

const TWO_DOMAIN: &str = "
upf_version 3.1
create_power_domain PD_TOP -elements {.} -exclude_elements {u_sw}
create_power_domain PD_SW -elements {u_sw}
create_supply_port VDD -domain PD_TOP -direction in
create_supply_port VDD_LOW -domain PD_TOP -direction in
create_supply_port VSS -domain PD_TOP -direction in
create_supply_net VDD
create_supply_net VDD_LOW
create_supply_net VSS
create_supply_net VDD_SW
connect_supply_net VDD -ports VDD
connect_supply_net VDD_LOW -ports VDD_LOW
connect_supply_net VSS -ports VSS
create_supply_set SS_TOP -function {power VDD} -function {ground VSS}
create_supply_set SS_SW -function {power VDD_SW} -function {ground VSS}
associate_supply_set SS_TOP -handle PD_TOP.primary
associate_supply_set SS_SW -handle PD_SW.primary
create_power_switch sw_sw -domain PD_SW -input_supply_port {vin VDD_LOW} -output_supply_port {vout VDD_SW} -control_port {ctrl sw_en} -on_state {on vin {ctrl}} -off_state {off {!ctrl}}
set_isolation iso_sw -domain PD_SW -applies_to outputs -clamp_value 0 -isolation_signal iso_en_n -isolation_sense low -isolation_supply SS_TOP -location parent -instance {{u_iso_y0 u_sw/y0} {u_iso_y1 u_sw/y1}}
set_level_shifter ls_sw -domain PD_SW -elements {u_sw/y0} -applies_to outputs -rule low_to_high -location parent -input_supply SS_SW -output_supply SS_TOP -instance {{u_ls_y0 u_sw/y0}}
add_power_state -supply PD_TOP.primary -state {ON -supply_expr {power == {FULL_ON 1.8} && ground == {FULL_ON 0.0}}}
add_power_state -supply PD_SW.primary -state {ON -supply_expr {power == {FULL_ON 1.2} && ground == {FULL_ON 0.0}}} -state {OFF -supply_expr {power == OFF && ground == {FULL_ON 0.0}}}
add_power_state -domain PD_TOP -state {RUN -logic_expr {PD_TOP.primary == ON}}
add_power_state -domain PD_SW -state {RUN -logic_expr {PD_SW.primary == ON && sw_en == 1'b1}} -state {SHUT -logic_expr {PD_SW.primary == OFF && sw_en == 1'b0}}
";

#[test]
fn read_write_read_gives_the_same_record() {
    // `run_in` checks the round trip of every successful read.
    let r = run_in(TWO_DOMAIN, &[], two_domain_view());
    let (m, _) = r.ok();
    let view = Arc::new(two_domain_view());
    check_round_trip(m, &view);
    let i = intent_of(m, &view).unwrap();
    let text = write(&i).unwrap();
    assert!(
        text.contains("create_power_domain PD_SW -elements /u_sw"),
        "{text}"
    );
    assert!(text.contains("-isolation_sense low"), "{text}");
}

#[test]
fn legacy_forms_write_in_current_form() {
    let upf = "
create_power_domain PD -elements {.}
create_supply_net VDD
create_supply_net VSS
create_supply_net VDD2
create_supply_net VSS2
set_domain_supply_net PD -primary_power_net VDD -primary_ground_net VSS
create_pst T -supplies {VDD VDD2}
add_pst_state S1 -pst T -state {ON OFF}
add_pst_state S2 -pst T -state {* ON}
";
    let r = run_in(upf, &[], View::flat());
    let (m, _) = r.ok();
    let view = Arc::new(View::flat());
    let i = intent_of(m, &view).unwrap();
    let text = write(&i).unwrap();
    assert!(!text.contains("set_domain_supply_net"), "{text}");
    assert!(text.contains("create_supply_set"), "{text}");
    assert!(text.contains("associate_supply_set"), "{text}");
    // The table has no current form: it is written as it was read.
    assert!(
        text.contains("create_pst T -supplies {/VDD /VDD2}"),
        "{text}"
    );
    assert!(
        text.contains("add_pst_state S2 -pst T -state {* ON}"),
        "{text}"
    );
    check_round_trip(m, &view);
}

#[test]
fn a_record_upf_cannot_express_is_refused() {
    let r = run_in(
        "create_supply_net VDD\ncreate_supply_port P\nadd_port_state P -state {S {0.8 1.2}}\n",
        &[],
        View::flat(),
    );
    let (m, _) = r.ok();
    let view = Arc::new(View::flat());
    let mut i = intent_of(m, &view).unwrap();
    // A state with a minimum and a maximum is written as `add_port_state`.
    assert!(
        write(&i)
            .unwrap()
            .contains("add_port_state /P -state {S {0.8 1.2}}")
    );
    // One with a net state as well has no form.
    if let sc_upf::model::StateValue::On { net_state, .. } =
        &mut i.supply_states[0].item.states[0].value
    {
        *net_state = Some(sc_upf::model::NetState::FullOn);
    }
    let e = write(&i).unwrap_err();
    assert!(e.what.contains("net state and a minimum or maximum"), "{e}");
}

#[test]
fn a_power_model_entry_is_not_written_twice() {
    let upf = "
define_power_model PM {
  create_supply_net N
}
apply_power_model PM -elements {u_sw}
";
    let v = || View::new("top", &[("u_sw", "PM")], &[]);
    let r = run_in(upf, &[], v());
    let (m, _) = r.ok();
    let view = Arc::new(v());
    let i = intent_of(m, &view).unwrap();
    assert_eq!(i.supply_nets.len(), 1);
    let text = write(&i).unwrap();
    assert!(
        !text.lines().any(|l| l.starts_with("create_supply_net")),
        "{text}"
    );
    check_round_trip(m, &view);
}

/// A small UPF program from numbers: domains over a flat design with supplies, states and
/// strategies.
fn program(n: &[u8]) -> String {
    let mut s = String::from("upf_version 3.1\n");
    let k = 1 + usize::from(n[0] % 3);
    s.push_str("create_power_domain PD0 -elements {.}\n");
    for i in 0..k {
        let _ = std::fmt::Write::write_fmt(
            &mut s,
            format_args!(
                "create_supply_net N{i}\ncreate_supply_port P{i} -direction {}\nconnect_supply_net N{i} -ports P{i}\n",
                ["in", "out", "inout"][usize::from(n[i + 1] % 3)]
            ),
        );
        let _ = std::fmt::Write::write_fmt(
            &mut s,
            format_args!("create_supply_set S{i} -function {{power N{i}}}\n"),
        );
    }
    s.push_str("associate_supply_set S0 -handle PD0.primary\n");
    for i in 0..k {
        let v = f64::from(n[i + 4] % 40) / 10.0;
        let _ = std::fmt::Write::write_fmt(
            &mut s,
            format_args!("add_supply_state N{i} -state {{ON {v}}} -state {{OFF off}}\n"),
        );
        if n[i + 7].is_multiple_of(2) {
            let _ = std::fmt::Write::write_fmt(
                &mut s,
                format_args!(
                    "add_power_state -supply S{i} -state {{A -supply_expr {{power == {{FULL_ON {v}}}}}}}\n"
                ),
            );
        }
    }
    if n[10].is_multiple_of(2) {
        s.push_str("set_isolation iso -domain PD0 -clamp_value 1 -isolation_supply S0 -applies_to outputs\n");
    }
    if n[11].is_multiple_of(2) {
        let _ = std::fmt::Write::write_fmt(
            &mut s,
            format_args!("set_variation -supply N0 -range {{0.9 1.{}}}\n", n[11] % 9),
        );
    }
    s
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]
    #[test]
    fn generated_programs_round_trip(n in proptest::collection::vec(any::<u8>(), 12)) {
        let text = program(&n);
        let r = run_in(&text, &[], View::flat());
        // Reading checks the round trip (`run_in`); the program has to be a valid one.
        let _ = r.ok();
    }
}

const PRELUDE: &str = "
create_supply_net VDD
create_supply_net VSS
create_supply_set SS -function {power VDD} -function {ground VSS}
";

/// 5.10 (p. 79): the result of a refinement is as if all arguments had been in the first
/// command, so one merged `create_power_domain` is the written form of a domain that was
/// refined in several commands, and it reads back to the same record.
#[test]
fn a_domain_refined_in_three_commands_is_written_as_one_that_reads_the_same() {
    let refined = format!(
        "{PRELUDE}create_power_domain PD -elements {{.}} -available_supplies {{SS}}\n\
         create_power_domain PD -update -elements {{u_ls_y0}} -supply {{aux SS}}\n\
         create_power_domain PD -update -exclude_elements {{u_sw}}\n"
    );
    let merged = format!(
        "{PRELUDE}create_power_domain PD -elements {{. u_ls_y0}} -supply {{aux SS}} \
         -available_supplies {{SS}} -exclude_elements {{u_sw}}\n"
    );
    let view = Arc::new(two_domain_view());
    let r = run_in(&refined, &[], two_domain_view());
    let (m, _) = r.ok();
    check_round_trip(m, &view);
    let first = intent_of(m, &view).unwrap();
    let text = write(&first).unwrap();
    assert_eq!(
        text.matches("create_power_domain PD").count(),
        1,
        "one command, no update:\n{text}"
    );
    assert!(!text.contains("-update"), "{text}");
    // The same record as the merged command read directly.
    let r = run_in(&merged, &[], two_domain_view());
    let (m, _) = r.ok();
    let direct = intent_of(m, &view).unwrap();
    assert_eq!(normalized(&first), normalized(&direct), "{text}");
}
