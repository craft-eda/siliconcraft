//! Power models: `define_power_model`, `begin_power_model` and `end_power_model`,
//! `apply_power_model`, `add_parameter` and `load_upf_protected` (Task 6b), and the
//! `-power_expr` that is valid only inside a power model (Task 5 open item).

use craft_api::diag::Severity;
use craft_core::hier_name::{Form, HierPath};
use sc_upf::CommandKind;
use sc_upf::model::{Direction, ParamType, PowerExpr};

use crate::{View, codes, run_in};

fn p(text: &str) -> HierPath {
    HierPath::parse(Form::Flat, text).unwrap()
}

fn design() -> View {
    View::new(
        "top",
        &[("u1", "mod_a"), ("u2", "mod_a"), ("u3", "mod_b")],
        &[],
    )
    .port("", "clk", Some(Direction::In))
    .net("", "n1")
}

const PRE: &str = "create_supply_net vdd; create_supply_net vss; create_supply_set SS -function {power vdd} -function {ground vss};\n";

fn read(text: &str) -> crate::Run {
    run_in(&format!("{PRE}{text}"), &[], design())
}

fn fails(text: &str, code: &str) -> String {
    let run = read(text);
    let d = run.errs();
    let first = d.iter().find(|d| d.severity() == Severity::Error).unwrap();
    assert_eq!(first.code().as_str(), code, "{d:#?}");
    first.message.clone()
}

fn cmds(run: &crate::Run) -> &[sc_upf::Recorded] {
    &run.ok().0.commands
}

#[test]
fn a_power_model_runs_in_the_scope_of_each_instance() {
    let run = read(
        "define_power_model mod_a {\n create_power_domain PDm -elements {.} -supply {ssh}\n add_parameter N -default 5\n create_logic_net n_$N\n}\napply_power_model mod_a -elements {u1} -parameters {{N 9}}\ncreate_logic_net after\n",
    );
    let c = cmds(&run);
    let def = c
        .iter()
        .find_map(|c| match &c.kind {
            CommandKind::DefinePowerModel(d) => Some(d.clone()),
            _ => None,
        })
        .unwrap();
    assert_eq!(def.name, "mod_a");
    assert!(
        def.body.contains("create_power_domain PDm") && def.body.contains("$N"),
        "{}",
        def.body
    );
    assert_eq!(def.models(), ["mod_a"]);
    // The commands ran in the scope of u1, `.` is u1 (6.9, 8.3.1 a), and the parameter was
    // set from `-parameters` (9), not from the default (5).
    let dom = c
        .iter()
        .find(|c| matches!(c.kind, CommandKind::CreateDomain(_)))
        .unwrap();
    assert_eq!(dom.scope, p("u1"));
    assert_eq!(dom.model.as_deref(), Some("mod_a"));
    let CommandKind::CreateDomain(d) = &dom.kind else {
        panic!()
    };
    assert_eq!(d.name, p("u1/PDm"));
    assert_eq!(d.elements, Some(vec![p("u1")]));
    let net = c
        .iter()
        .find(|c| matches!(&c.kind, CommandKind::CreateLogicNet { name } if name == "n_9"))
        .unwrap();
    assert_eq!(net.scope, p("u1"));
    let par = c
        .iter()
        .find_map(|c| match &c.kind {
            CommandKind::AddParameter(p) => Some(p.clone()),
            _ => None,
        })
        .unwrap();
    assert_eq!(
        (par.name.as_str(), par.default.as_str(), par.param_type),
        ("N", "5", None)
    );
    let ap = c
        .iter()
        .find_map(|c| match &c.kind {
            CommandKind::ApplyPowerModel(a) => Some(a.clone()),
            _ => None,
        })
        .unwrap();
    assert_eq!(ap.instances, [p("u1")]);
    assert!(ap.elements_given);
    assert_eq!(ap.parameters, [("N".to_owned(), "9".to_owned())]);
    // The scope is back where it was.
    let after = c
        .iter()
        .find(|c| matches!(&c.kind, CommandKind::CreateLogicNet { name } if name == "after"))
        .unwrap();
    assert_eq!(after.scope, HierPath::root());
    assert_eq!(after.model, None);
    // The default is used without `-parameters`.
    let run = read(
        "define_power_model mod_a {\n add_parameter N -default 5\n create_logic_net n_$N\n}\napply_power_model mod_a -elements {u2}\n",
    );
    assert!(
        cmds(&run)
            .iter()
            .any(|c| matches!(&c.kind, CommandKind::CreateLogicNet { name } if name == "n_5"))
    );
}

#[test]
fn without_elements_the_model_applies_to_every_instance_of_its_models() {
    let run = read(
        "define_power_model pm -for {mod_a} {\n create_logic_net inside\n}\napply_power_model pm\n",
    );
    let c = cmds(&run);
    let nets: Vec<_> = c
        .iter()
        .filter(|c| matches!(&c.kind, CommandKind::CreateLogicNet { name } if name == "inside"))
        .map(|c| c.scope.clone())
        .collect();
    assert_eq!(nets, [p("u1"), p("u2")]);
    let CommandKind::ApplyPowerModel(a) = &c.last().unwrap().kind else {
        panic!()
    };
    assert!(!a.elements_given);
    assert_eq!(a.instances, [p("u1"), p("u2")]);
    // No instance of the model: a note, the command is kept.
    let run =
        read("define_power_model pm -for {mod_z} { create_logic_net x }\napply_power_model pm\n");
    let (_, notes) = run.ok();
    assert_eq!(codes(notes), ["UPF0145"]);
    assert!(notes[0].message.contains("mod_z"), "{}", notes[0].message);
}

#[test]
fn the_rules_of_6_9_and_6_28() {
    let m = fails("apply_power_model nosuch\n", "UPF0130");
    assert!(m.contains("`nosuch`"), "{m}");
    let m = fails(
        "define_power_model a {}\ndefine_power_model a {}\n",
        "UPF0128",
    );
    assert!(m.contains("`a`"), "{m}");
    let m = fails(
        "define_power_model mod_b { create_logic_net x }\napply_power_model mod_b -elements {u1}\n",
        "UPF0132",
    );
    assert!(
        m.contains("`u1`") && m.contains("mod_a") && m.contains("mod_b"),
        "{m}"
    );
    let m = fails(
        "define_power_model mod_a { create_logic_net x }\napply_power_model mod_a -elements {u1}\napply_power_model mod_a -elements {u1}\n",
        "UPF0131",
    );
    assert!(m.contains("/u1"), "{m}");
    // `load_upf -scope` and `apply_power_model` for one instance, in either order.
    let f = [("/upf/f.upf", "create_logic_net y\n")];
    let run = run_in(
        &format!(
            "{PRE}define_power_model mod_a {{ create_logic_net x }}\napply_power_model mod_a -elements {{u1}}\nload_upf f.upf -scope u1\n"
        ),
        &f,
        design(),
    );
    assert_eq!(codes(run.errs())[0], "UPF0131");
    let run = run_in(
        &format!(
            "{PRE}define_power_model mod_a {{ create_logic_net x }}\nload_upf f.upf -scope u1\napply_power_model mod_a -elements {{u1}}\n"
        ),
        &f,
        design(),
    );
    assert_eq!(codes(run.errs())[0], "UPF0131");
    let m = fails(
        "define_power_model mod_a { create_logic_net x }\napply_power_model mod_a -elements {u1} -parameters {{N 1}}\n",
        "UPF0133",
    );
    assert!(m.contains("`N`") && m.contains("`mod_a`"), "{m}");
    // A definition inside a power model is refused when it runs.
    let m = fails(
        "define_power_model mod_a { define_power_model inner {} }\napply_power_model mod_a -elements {u1}\n",
        "UPF0129",
    );
    assert!(m.contains("define_power_model"), "{m}");
    let m = fails("apply_power_model mod_a -elements {nosuch}\n", "UPF0130");
    assert!(m.contains("mod_a"), "{m}");
}

#[test]
fn parameters_follow_6_3() {
    let m = fails("add_parameter N -default 1\n", "UPF0134");
    assert!(m.contains("outside a power model"), "{m}");
    let m = fails(
        "define_power_model mod_a { add_parameter N -default 1\n add_parameter N -default 2 }\napply_power_model mod_a -elements {u1}\n",
        "UPF0135",
    );
    assert!(m.contains("`N`"), "{m}");
    let m = fails(
        "define_power_model mod_a { add_parameter N }\napply_power_model mod_a -elements {u1}\n",
        "UPF0035",
    );
    assert!(m.contains("`-default`"), "{m}");
    let m = fails(
        "define_power_model mod_a { add_parameter N -type fast -default 1 }\napply_power_model mod_a -elements {u1}\n",
        "UPF0033",
    );
    assert!(m.contains("fast"), "{m}");
    // A typed parameter is a parameter of a system-level model, not a Tcl variable.
    let run = read(
        "define_power_model mod_a { add_parameter T -type rate -default 0.02 -description {rate}\n add_parameter V -default 3 }\napply_power_model mod_a -elements {u1} -parameters {{T uCPU/x}}\n",
    );
    let params: Vec<_> = cmds(&run)
        .iter()
        .filter_map(|c| match &c.kind {
            CommandKind::AddParameter(p) => {
                Some((p.name.clone(), p.param_type, p.description.clone()))
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        params,
        [
            (
                "T".to_owned(),
                Some(ParamType::Rate),
                Some("rate".to_owned())
            ),
            ("V".to_owned(), None, None)
        ]
    );
}

#[test]
fn a_power_expression_is_valid_inside_a_power_model_only() {
    let body = "create_power_domain PDm -elements {.}\nadd_power_state PDm -domain -state {A -power_expr {1mW 2mW}}\n";
    let run = read(&format!(
        "define_power_model mod_a {{\n{body}}}\napply_power_model mod_a -elements {{u1}}\n"
    ));
    let st = cmds(&run)
        .iter()
        .find_map(|c| match &c.kind {
            CommandKind::AddPowerState(s) => Some(s.clone()),
            _ => None,
        })
        .unwrap();
    assert_eq!(
        st.states[0].power,
        Some(PowerExpr::Literal {
            static_value: "1mW".to_owned(),
            dynamic_value: "2mW".to_owned()
        })
    );
    // The same commands outside a model are UPF0068, and the flag is off again after the model.
    let m = fails(
        &format!(
            "define_power_model mod_a {{\n{body}}}\napply_power_model mod_a -elements {{u1}}\ncreate_power_domain PD2 -elements {{u2}}\nadd_power_state PD2 -domain -state {{A -power_expr {{1mW 2mW}}}}\n"
        ),
        "UPF0068",
    );
    assert!(m.contains("outside a power model"), "{m}");
    // A model that fails with a Tcl error the file catches restores the scope, the model name
    // and the flag: the next command is in the root scope, outside a model.
    let run = read(
        "define_power_model mod_a { create_logic_net x\n error boom }\ncatch { apply_power_model mod_a -elements {u1} }\ncreate_logic_net z\n",
    );
    let c = cmds(&run);
    let x = c
        .iter()
        .find(|c| matches!(&c.kind, CommandKind::CreateLogicNet { name } if name == "x"))
        .unwrap();
    assert_eq!(x.scope, p("u1"));
    let z = c
        .iter()
        .find(|c| matches!(&c.kind, CommandKind::CreateLogicNet { name } if name == "z"))
        .unwrap();
    assert_eq!((z.scope.clone(), z.model.clone()), (HierPath::root(), None));
}

#[test]
fn the_maps_are_checked_and_kept() {
    let run = read(
        "define_power_model mod_a { create_power_domain PDm -elements {.} -supply {ssh}\n create_logic_port en }\napply_power_model mod_a -elements {u1} -supply_map {{PDm.ssh SS}} -port_map {{en n1}}\n",
    );
    let CommandKind::ApplyPowerModel(a) = &cmds(&run).last().unwrap().kind else {
        panic!()
    };
    assert_eq!(a.supply_map, [("PDm.ssh".to_owned(), "SS".to_owned())]);
    assert_eq!(a.port_map, [("en".to_owned(), "n1".to_owned())]);
    let m = fails(
        "define_power_model mod_a { create_power_domain PDm -elements {.} -supply {ssh} }\napply_power_model mod_a -elements {u1} -supply_map {{PDm.ssh nosuch}}\n",
        "UPF0032",
    );
    assert!(m.contains("nosuch"), "{m}");
    let m = fails(
        "define_power_model mod_a { create_power_domain PDm -elements {.} -supply {ssh} }\napply_power_model mod_a -elements {u1} -supply_map {{PDm.other SS}}\n",
        "UPF0032",
    );
    assert!(m.contains("PDm.other"), "{m}");
    let m = fails(
        "define_power_model mod_a { create_supply_port vp }\napply_power_model mod_a -elements {u1} -port_map {{vp n1}}\n",
        "UPF0136",
    );
    assert!(m.contains("supply port with a logic net"), "{m}");
    let m = fails(
        "define_power_model mod_a { create_logic_port en }\napply_power_model mod_a -elements {u1} -port_map {{en nosuch}}\n",
        "UPF0044",
    );
    assert!(m.contains("nosuch"), "{m}");
}

#[test]
fn the_legacy_form_is_rewritten_into_define_power_model() {
    let run = read(
        "begin_power_model mod_a\n create_logic_net inside\n ;# a comment\nend_power_model\ncreate_logic_net outside\napply_power_model mod_a -elements {u1}\n",
    );
    let (m, notes) = run.ok();
    assert_eq!(codes(notes), ["UPF0038"]);
    assert!(
        notes[0].message.contains("begin_power_model")
            && notes[0].message.contains("define_power_model")
    );
    let def = m
        .commands
        .iter()
        .find_map(|c| match &c.kind {
            CommandKind::DefinePowerModel(d) => Some(d.clone()),
            _ => None,
        })
        .unwrap();
    assert!(
        def.body.contains("create_logic_net inside"),
        "{:?}",
        def.body
    );
    // The commands between the two ran only when the model was applied, in u1.
    let scopes: Vec<_> = m
        .commands
        .iter()
        .filter_map(|c| match &c.kind {
            CommandKind::CreateLogicNet { name } => Some((name.clone(), c.scope.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(
        scopes,
        [
            ("outside".to_owned(), HierPath::root()),
            ("inside".to_owned(), p("u1"))
        ]
    );
    let m = fails("begin_power_model a\ncreate_logic_net x\n", "UPF0138");
    assert!(m.contains("`begin_power_model a`"), "{m}");
    let m = fails("end_power_model\n", "UPF0137");
    assert!(m.contains("without an open"), "{m}");
    let m = fails(
        "begin_power_model a\nbegin_power_model b\nend_power_model\n",
        "UPF0129",
    );
    assert!(m.contains("begin_power_model"), "{m}");
    let m = fails(
        "begin_power_model a\nend_power_model\nbegin_power_model a\nend_power_model\n",
        "UPF0128",
    );
    assert!(m.contains("`a`"), "{m}");
    // The end belongs to the file that began it.
    let f = [("/upf/f.upf", "end_power_model\n")];
    let run = run_in("begin_power_model a\nload_upf f.upf\n", &f, design());
    assert_eq!(codes(run.errs())[0], "UPF0138");
}

#[test]
fn load_upf_protected_is_read_as_load_upf() {
    let f = [("/upf/f.upf", "create_logic_net n_$N\n")];
    let run = run_in(
        &format!("{PRE}load_upf_protected f.upf -scope {{u1}} -params {{{{N 4}}}}\n"),
        &f,
        design(),
    );
    let (m, notes) = run.ok();
    assert_eq!(codes(notes), ["UPF0038"]);
    assert!(
        notes[0].message.contains("load_upf_protected") && notes[0].message.contains("load_upf")
    );
    let CommandKind::LoadUpf {
        scopes, parameters, ..
    } = m
        .commands
        .iter()
        .map(|c| &c.kind)
        .find(|k| matches!(k, CommandKind::LoadUpf { .. }))
        .unwrap()
    else {
        panic!()
    };
    assert_eq!(scopes, &[p("u1")]);
    assert_eq!(parameters, &[("N".to_owned(), "4".to_owned())]);
    assert!(
        m.commands
            .iter()
            .any(|c| matches!(&c.kind, CommandKind::CreateLogicNet { name } if name == "n_4"))
    );
    // `-hide_globals` is as in `load_upf`.
    let run = run_in("load_upf_protected f.upf -hide_globals\n", &f, design());
    assert_eq!(codes(run.errs())[1], "UPF0073");
}

#[test]
fn a_power_model_body_has_a_variable_frame_of_its_own() {
    // The caller's variable is not visible in the body, and the body's is not visible after
    // it (6.28). A leak raises a Tcl error, so the read fails.
    let run = read(
        "set outer 1\ndefine_power_model mod_a {\n if {[info exists outer]} { error leak_in }\n set inner 2\n create_logic_net n_in\n}\napply_power_model mod_a -elements {u1}\nif {[info exists inner]} { error leak_out }\ncreate_logic_net done\n",
    );
    assert!(
        cmds(&run)
            .iter()
            .any(|c| matches!(&c.kind, CommandKind::CreateLogicNet { name } if name == "done"))
    );
    // The parameter of `add_parameter` is a variable of the body only.
    let run = read(
        "define_power_model mod_a {\n add_parameter N -default 5\n}\napply_power_model mod_a -elements {u1}\nif {[info exists N]} { error leak_param }\n",
    );
    run.ok();
}

#[test]
fn begin_power_model_is_read_only_as_a_command_of_a_file() {
    for text in [
        "if {1} {begin_power_model a}\nend_power_model\n",
        "proc f {} {begin_power_model a}\nf\nend_power_model\n",
        "foreach x {1} {begin_power_model a}\nend_power_model\n",
        "catch {begin_power_model a}\nend_power_model\n",
    ] {
        let m = fails(text, "UPF0146");
        assert!(m.contains("begin_power_model"), "{m}");
    }
    // In a loaded file it is a command of that file.
    let f = [(
        "/upf/f.upf",
        "begin_power_model mod_a\n create_logic_net in_loaded\nend_power_model\n",
    )];
    let run = run_in(
        &format!("{PRE}load_upf f.upf\napply_power_model mod_a -elements {{u1}}\n"),
        &f,
        design(),
    );
    assert!(
        cmds(&run).iter().any(
            |c| matches!(&c.kind, CommandKind::CreateLogicNet { name } if name == "in_loaded")
        )
    );
}

#[test]
fn a_definition_inside_a_power_model_body_is_refused_when_it_is_defined() {
    // Never applied: the check is at the definition.
    for inner in [
        "define_power_model b {}",
        "begin_power_model b",
        "create_logic_net x; define_power_model b {}",
    ] {
        let m = fails(
            &format!("define_power_model a {{\n {inner}\n}}\n"),
            "UPF0129",
        );
        assert!(m.contains("nested definition"), "{m}");
    }
}

fn nested_design() -> View {
    View::new(
        "top",
        &[
            ("g", "grp"),
            ("g/m1", "mod_a"),
            ("g/m1/inner", "mod_a"),
            ("g/m2", "mod_a"),
            ("h", "grp"),
            ("h/m3", "mod_a"),
        ],
        &[("g", "l0"), ("h", "l1")],
    )
}

#[test]
fn without_elements_the_instances_are_those_of_the_models_below_the_current_scope() {
    let applied = |text: &str| -> Vec<HierPath> {
        let run = run_in(&format!("{PRE}{text}"), &[], nested_design());
        run.ok()
            .0
            .commands
            .iter()
            .filter_map(|c| match &c.kind {
                CommandKind::ApplyPowerModel(a) => Some(a.instances.clone()),
                _ => None,
            })
            .flatten()
            .collect()
    };
    // From the top: every instance of the model, not the one inside an instance found.
    assert_eq!(
        applied("define_power_model mod_a {}\napply_power_model mod_a\n"),
        [p("g/m1"), p("g/m2"), p("h/m3")]
    );
    // From a scope: its subtree only; a leaf cell instance counts.
    assert_eq!(
        applied("define_power_model mod_a {}\nset_scope g\napply_power_model mod_a\n"),
        [p("g/m1"), p("g/m2")]
    );
    assert_eq!(
        applied("define_power_model m -for {CELL mod_a} {}\nset_scope h\napply_power_model m\n"),
        [p("h/l1"), p("h/m3")]
    );
}
