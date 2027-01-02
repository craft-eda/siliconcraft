//! Power states, transitions, groups, expressions and the legacy PST commands (Task 5).

use craft_api::diag::{Diagnostic, Severity};
use craft_core::hier_name::{Form, HierPath};
use sc_upf::expr::{self, Edge, Expr, Literal, Name, Rel, TimeUnit};
use sc_upf::model::{
    LegacyPst, LegacyPstState, Legality, PowerStateGroup, PowerStates, Real, Ref, Simstate,
    StateObject, StateTransition, StateTransitions,
};
use sc_upf::{CommandKind, Scope};

use crate::{View, run_in};

fn p(text: &str) -> HierPath {
    HierPath::parse(Form::Flat, text).unwrap()
}

fn r(path: &str, handle: &[&str]) -> Ref {
    Ref {
        path: p(path),
        handle: handle.iter().map(|h| (*h).to_owned()).collect(),
    }
}

fn v(x: f64) -> Real {
    Real::new(x).unwrap()
}

// ---- expressions ------------------------------------------------------------------------------------

fn name(path: &str) -> Expr {
    Expr::Name(Name {
        target: r(path, &[]),
        simple: !path.contains('/'),
        selects: Vec::new(),
    })
}

fn rel(op: Rel, a: Expr, b: Expr) -> Expr {
    Expr::Rel(op, Box::new(a), Box::new(b))
}

fn at_root(text: &str) -> Expr {
    expr::parse_in(text, &Scope::root("top")).unwrap_or_else(|e| panic!("{text}: {e:?}"))
}

fn fault(text: &str) -> expr::ExprError {
    expr::parse_in(text, &Scope::root("top")).unwrap_err()
}

#[test]
fn every_operator_of_table_3_parses() {
    assert_eq!(at_root("!a"), Expr::Not(Box::new(name("a"))));
    assert_eq!(at_root("~a"), Expr::BitNot(Box::new(name("a"))));
    for (text, op) in [
        ("a < b", Rel::Lt),
        ("a <= b", Rel::Le),
        ("a > b", Rel::Gt),
        ("a >= b", Rel::Ge),
        ("a == b", Rel::Eq),
        ("a != b", Rel::Ne),
    ] {
        assert_eq!(at_root(text), rel(op, name("a"), name("b")), "{text}");
        assert_eq!(op.symbol(), text.split(' ').nth(1).unwrap());
    }
    assert_eq!(at_root("a & b"), Expr::BitAnd(vec![name("a"), name("b")]));
    assert_eq!(at_root("a ^ b"), Expr::BitXor(vec![name("a"), name("b")]));
    assert_eq!(at_root("a | b"), Expr::BitOr(vec![name("a"), name("b")]));
    assert_eq!(at_root("a && b"), Expr::And(vec![name("a"), name("b")]));
    assert_eq!(at_root("a || b"), Expr::Or(vec![name("a"), name("b")]));
    // A chain of one operator is one flat node.
    assert_eq!(
        at_root("a || b || c"),
        Expr::Or(vec![name("a"), name("b"), name("c")])
    );
}

#[test]
fn precedence_follows_5_4() {
    // Logical lowest, then bit-wise, then relational, negation highest.
    assert_eq!(
        at_root("a || b && c"),
        Expr::Or(vec![name("a"), Expr::And(vec![name("b"), name("c")])])
    );
    assert_eq!(
        at_root("a && b | c"),
        Expr::And(vec![name("a"), Expr::BitOr(vec![name("b"), name("c")])])
    );
    assert_eq!(
        at_root("a | b ^ c & d"),
        Expr::BitOr(vec![
            name("a"),
            Expr::BitXor(vec![name("b"), Expr::BitAnd(vec![name("c"), name("d")])])
        ])
    );
    assert_eq!(
        at_root("a & b == c"),
        Expr::BitAnd(vec![name("a"), rel(Rel::Eq, name("b"), name("c"))])
    );
    assert_eq!(
        at_root("a == b < c"),
        rel(Rel::Eq, name("a"), rel(Rel::Lt, name("b"), name("c")))
    );
    assert_eq!(
        at_root("!a == b"),
        rel(Rel::Eq, Expr::Not(Box::new(name("a"))), name("b"))
    );
    assert_eq!(
        at_root("(a || b) && c"),
        Expr::And(vec![Expr::Or(vec![name("a"), name("b")]), name("c")])
    );
}

#[test]
fn literals_intervals_and_states_parse() {
    let lit = Expr::Literal;
    assert_eq!(
        at_root("1'b1"),
        lit(Literal::Based {
            size: Some(1),
            base: 'b',
            digits: "1".into()
        })
    );
    assert_eq!(
        at_root("4'hF"),
        lit(Literal::Based {
            size: Some(4),
            base: 'h',
            digits: "f".into()
        })
    );
    assert_eq!(at_root("'0'"), lit(Literal::Char('0')));
    assert_eq!(at_root("'X"), lit(Literal::Char('x')));
    assert_eq!(at_root("0.8"), lit(Literal::Number(v(0.8))));
    assert_eq!(
        at_root("5ps"),
        lit(Literal::Time {
            value: v(5.0),
            unit: TimeUnit::Ps
        })
    );
    let Expr::Rel(Rel::Ge, a, b) = at_root("interval(clk posedge negedge) >= 100ns") else {
        panic!()
    };
    let Expr::Interval { signal, edges } = *a else {
        panic!()
    };
    assert_eq!(signal.target, r("clk", &[]));
    assert_eq!(edges, [Edge::Posedge, Edge::Negedge]);
    assert_eq!(
        *b,
        lit(Literal::Time {
            value: v(100.0),
            unit: TimeUnit::Ns
        })
    );
    // The published defaults of 6.5.2 b and c.
    assert_eq!(Expr::interval_edges(&[]), (Edge::Posedge, Edge::Posedge));
    assert_eq!(
        Expr::interval_edges(&[Edge::Negedge]),
        (Edge::Negedge, Edge::Negedge)
    );
    let Expr::Interval { edges, .. } = at_root("interval(clk negedge)") else {
        panic!()
    };
    assert_eq!(edges, [Edge::Negedge]);
    assert_eq!(
        at_root("power == {FULL_ON 1.0}"),
        rel(
            Rel::Eq,
            name("power"),
            Expr::State {
                state: "FULL_ON".into(),
                voltage: Some(v(1.0))
            }
        )
    );
    assert_eq!(
        at_root("power != {OFF}"),
        rel(
            Rel::Ne,
            name("power"),
            Expr::State {
                state: "OFF".into(),
                voltage: None
            }
        )
    );
}

#[test]
fn names_are_rooted_against_the_scope_with_handles_and_selects() {
    let scope = Scope {
        current: p("u1"),
        top_instance: HierPath::root(),
        top_module: "top".into(),
    };
    let parse = |t: &str| match expr::parse_in(t, &scope).unwrap() {
        Expr::Name(n) => n,
        other => panic!("{other:?}"),
    };
    let n = parse("x");
    assert_eq!(n.target, r("u1/x", &[]));
    assert!(n.simple);
    assert_eq!(n.state_name().as_deref(), Some("x"));
    let n = parse("/x");
    assert_eq!(n.target, r("x", &[]));
    assert!(!n.simple);
    let n = parse("./x");
    assert_eq!(n.target, r("u1/x", &[]));
    assert!(!n.simple, "./ names the object in the scope");
    let n = parse("a/b/PD.primary");
    assert_eq!(n.target, r("u1/a/b/PD", &["primary"]));
    let n = parse("PD.primary.power");
    assert_eq!(n.target, r("u1/PD", &["primary", "power"]));
    let n = parse("ON.TURBO");
    assert_eq!(n.state_name().as_deref(), Some("ON.TURBO"));
    let n = parse("wall.supply[0]");
    assert_eq!(n.selects, [0]);
    let n = parse("battery.supply(1)");
    assert_eq!(n.selects, [1]);
    assert_eq!(n.target, r("u1/battery", &["supply"]));
}

#[test]
fn a_malformed_expression_has_a_position() {
    let cases: &[(&str, usize, &str)] = &[
        ("", 1, "empty"),
        ("a +b", 3, "`+`"),
        ("a &&", 5, "ends where an operand"),
        ("a && && b", 6, "`&`"),
        ("(a || b", 8, "not closed"),
        ("a)", 2, "`)`"),
        ("a = b", 3, "`=`"),
        ("a === b", 5, "`=`"),
        ("1'q1", 3, "base"),
        ("5xs", 2, "time unit"),
        ("a == {X Y Z}", 6, "braced state"),
        ("{ON}", 1, "right of"),
        ("a < {ON}", 5, "right of"),
        ("x[a]", 2, "`[`"),
        ("a//b", 1, "empty part"),
        ("interval(clk up)", 14, "posedge"),
        ("a ? b : c", 3, "`?`"),
        ("a << 1", 4, "`<`"),
        ("'q'", 1, "logic value"),
    ];
    for (text, col, what) in cases {
        let e = fault(text);
        assert!(!e.too_deep, "{text}");
        assert_eq!(e.pos, *col, "{text}: {e:?}");
        assert!(e.message.contains(what), "{text}: {e:?}");
    }
}

#[test]
fn nesting_is_limited_and_long_chains_are_not() {
    let deep = format!("{}a{}", "(".repeat(65), ")".repeat(65));
    assert!(fault(&deep).too_deep);
    let ok = format!("{}a{}", "(".repeat(60), ")".repeat(60));
    at_root(&ok);
    assert!(fault(&"!".repeat(100_000)).too_deep);
    assert!(fault(&format!("a{}", " == a".repeat(100))).too_deep);
    // A long flat chain is not nesting.
    let chain = vec!["a"; 50_000].join(" || ");
    let Expr::Or(v) = at_root(&chain) else {
        panic!()
    };
    assert_eq!(v.len(), 50_000);
    // Hostile text does not panic.
    for t in [
        "\u{1f980}",
        "a\\",
        "'",
        "9'",
        "\\",
        "1e",
        "1e+",
        "interval(",
        "{",
        "a[",
        "x(9999999999)",
    ] {
        let _ = expr::parse_in(t, &Scope::root("top"));
    }
}

// ---- the commands ---------------------------------------------------------------------------------------

fn design() -> View {
    View::new("top", &[("u1", "mod_a"), ("u2", "mod_a")], &[("", "leaf1")])
}

/// Domains, supply nets, sets and a group to name.
const SETUP: &str = "create_power_domain PD -elements {u1}; create_power_domain PD2 -elements {u2}; create_supply_net VDD; create_supply_net VSS; create_supply_set SS -function {power VDD} -function {ground VSS}; create_supply_set SS2 -function {power VDD}; create_power_state_group G; ";

fn read(text: &str) -> crate::Run {
    run_in(&format!("{SETUP}{text}"), &[], design())
}

fn power(run: &crate::Run) -> Vec<PowerStates> {
    run.ok()
        .0
        .commands
        .iter()
        .filter_map(|c| match &c.kind {
            CommandKind::AddPowerState(s) => Some(s.clone()),
            _ => None,
        })
        .collect()
}

fn transitions(run: &crate::Run) -> Vec<StateTransitions> {
    run.ok()
        .0
        .commands
        .iter()
        .filter_map(|c| match &c.kind {
            CommandKind::AddStateTransition(s) => Some(s.clone()),
            _ => None,
        })
        .collect()
}

fn fails(text: &str, code: &str) -> String {
    let run = read(text);
    let d = run.errs();
    let first = d
        .iter()
        .find(|d| d.severity() == Severity::Error)
        .expect("an error");
    assert_eq!(first.code().as_str(), code, "{d:#?}");
    first.message.clone()
}

#[test]
fn add_power_state_records_its_options() {
    let run = read(
        "add_power_state -supply SS -state {ON -supply_expr {power == {FULL_ON 0.8} && ground == FULL_ON} -simstate NORMAL -logic_expr {en == 1'b1}} -state {OFF -supply_expr {power == {OFF}} -simstate CORRUPT -illegal} -complete\n",
    );
    let s = power(&run);
    assert_eq!(s.len(), 1);
    assert_eq!(s[0].kind, StateObject::Supply);
    assert_eq!(s[0].object, r("SS", &[]));
    assert!(!s[0].update);
    assert!(s[0].complete);
    let on = &s[0].states[0];
    assert_eq!(on.name, "ON");
    assert_eq!(on.simstate, Some(Simstate::Normal));
    assert_eq!(on.legality, None);
    assert_eq!(on.legality(), Legality::Legal, "the default of 6.5");
    assert_eq!(
        on.logic,
        Some(rel(
            Rel::Eq,
            name("en"),
            Expr::Literal(Literal::Based {
                size: Some(1),
                base: 'b',
                digits: "1".into()
            })
        ))
    );
    assert_eq!(
        on.supply,
        Some(Expr::And(vec![
            rel(
                Rel::Eq,
                name("power"),
                Expr::State {
                    state: "FULL_ON".into(),
                    voltage: Some(v(0.8))
                }
            ),
            rel(Rel::Eq, name("ground"), name("FULL_ON")),
        ]))
    );
    let off = &s[0].states[1];
    assert_eq!(off.legality, Some(Legality::Illegal));
    assert_eq!(off.simstate, Some(Simstate::Corrupt));
}

#[test]
fn the_kind_comes_from_the_option_or_the_object() {
    let run = read(
        "add_power_state PD -domain -state {A}\nadd_power_state PD2 -state {B}\nadd_power_state SS -state {C}\nadd_power_state PD.primary -state {D}\nadd_power_state G -state {E}\nadd_power_state u1 -state {F}\nadd_power_state u2 -instance -state {G}\nadd_power_state SomeModel -model -state {H}\n",
    );
    let kinds: Vec<StateObject> = power(&run).iter().map(|s| s.kind).collect();
    assert_eq!(
        kinds,
        [
            StateObject::Domain,
            StateObject::Domain,
            StateObject::Supply,
            StateObject::Supply,
            StateObject::Group,
            StateObject::Instance,
            StateObject::Instance,
            StateObject::Model
        ]
    );
    let m = fails("add_power_state PD -supply -state {A}\n", "UPF0058");
    assert!(
        m.contains("`/PD` with `-supply`") && m.contains("supply set"),
        "{m}"
    );
    let m = fails("add_power_state VDD -state {A}\n", "UPF0058");
    assert!(m.contains("`/VDD`"), "{m}");
    fails("add_power_state nothing -state {A}\n", "UPF0058");
    fails("add_power_state SS.power -supply -state {A}\n", "UPF0058");
    let m = fails("add_power_state SS -supply -domain -state {A}\n", "UPF0034");
    assert!(m.contains("-supply and -domain"), "{m}");
}

#[test]
fn update_follows_5_10() {
    let m = fails("add_power_state SS -update -state {A}\n", "UPF0029");
    assert!(m.contains("`/SS`"), "{m}");
    let m = fails(
        "add_power_state SS -state {A}\nadd_power_state SS -state {B}\n",
        "UPF0030",
    );
    assert!(m.contains("-update"), "{m}");
    // An update adds states and details.
    let run = read(
        "add_power_state SS -state {A -supply_expr {power == FULL_ON}}\nadd_power_state SS -update -state {A -simstate NORMAL -supply_expr {power == {FULL_ON 1.0}}} -state {B}\n",
    );
    let s = power(&run);
    assert!(s[1].update);
    assert_eq!(s[1].states.len(), 2);
    // Another scope is another command.
    let m = fails(
        "add_power_state SS -state {A}\nset_scope u1\nadd_power_state /SS -update -state {B}\n",
        "UPF0072",
    );
    assert!(m.contains("another scope"), "{m}");
    // A conflicting value.
    let m = fails(
        "add_power_state SS -state {A -supply_expr {power == FULL_ON}}\nadd_power_state SS -update -state {A -supply_expr {power == PARTIAL}}\n",
        "UPF0031",
    );
    assert!(m.contains("`A`"), "{m}");
    fails(
        "add_power_state G -state {A -logic_expr {x == 1'b1}}\nadd_power_state G -update -state {A -logic_expr {x == 1'b0}}\n",
        "UPF0031",
    );
    fails(
        "add_power_state G -state {A -illegal}\nadd_power_state G -update -state {A -legal}\n",
        "UPF0031",
    );
    // Legal becomes illegal.
    let run = read("add_power_state G -state {A}\nadd_power_state G -update -state {A -illegal}\n");
    assert_eq!(power(&run)[1].states[0].legality, Some(Legality::Illegal));
    let m = fails("add_power_state G -state {A} -state {A}\n", "UPF0070");
    assert!(m.contains("`A`"), "{m}");
}

#[test]
fn simstates_follow_6_5_6() {
    let m = fails(
        "add_power_state SS -state {A -simstate NORMAL}\nadd_power_state SS -update -state {A -simstate CORRUPT}\n",
        "UPF0062",
    );
    assert!(m.contains("NORMAL") && m.contains("CORRUPT"), "{m}");
    // NOT_NORMAL is refined to any simstate but NORMAL.
    let run = read(
        "add_power_state SS -state {A -simstate NOT_NORMAL}\nadd_power_state SS -update -state {A -simstate CORRUPT_ON_CHANGE}\n",
    );
    assert_eq!(power(&run).len(), 2);
    fails(
        "add_power_state SS -state {A -simstate NOT_NORMAL}\nadd_power_state SS -update -state {A -simstate NORMAL}\n",
        "UPF0062",
    );
    // Predefined: ON is NORMAL, OFF is CORRUPT.
    fails(
        "add_power_state SS -state {ON -simstate CORRUPT}\n",
        "UPF0062",
    );
    fails(
        "add_power_state SS -state {OFF -simstate NORMAL}\n",
        "UPF0062",
    );
    read("add_power_state SS -state {ON -simstate NORMAL}\n").ok();
    let m = fails("add_power_state SS -state {A -simstate FAST}\n", "UPF0033");
    assert!(m.contains("FAST"), "{m}");
}

#[test]
fn hierarchical_states_refine_a_defined_state() {
    let run = read(
        "add_power_state SS -state {ON.TURBO} -state {ON.TURBO.P1}\nadd_power_state G -state {X}\nadd_power_state G -update -state {X.Y}\n",
    );
    assert_eq!(power(&run)[0].states[1].name, "ON.TURBO.P1");
    let m = fails("add_power_state G -state {X.Y}\n", "UPF0064");
    assert!(m.contains("`X`"), "{m}");
    fails("add_power_state SS -state {UNDEFINED.Y}\n", "UPF0064");
    fails("add_power_state SS -state {A..B}\n", "UPF0027");
}

#[test]
fn complete_stops_new_fundamental_states() {
    let m = fails(
        "add_power_state SS -state {A} -complete\nadd_power_state SS -update -state {B}\n",
        "UPF0063",
    );
    assert!(m.contains("`B`"), "{m}");
    // A refinement is fine, and so is an update of a defined state.
    let run = read(
        "add_power_state SS -state {A} -complete\nadd_power_state SS -update -state {A.R} -state {A -illegal}\n",
    );
    assert_eq!(power(&run).len(), 2);
}

#[test]
fn expressions_follow_the_restrictions_of_6_5_6() {
    let m = fails(
        "add_power_state PD -domain -state {A -supply_expr {power == FULL_ON}}\n",
        "UPF0059",
    );
    assert!(m.contains("supply expression"), "{m}");
    fails("add_power_state G -state {A -simstate NORMAL}\n", "UPF0059");
    fails(
        "add_power_state SS -state {A -power_expr {1mW 2mW}}\n",
        "UPF0059",
    );
    let m = fails(
        "add_power_state PD -domain -state {A -power_expr {1mW 2mW}}\n",
        "UPF0068",
    );
    assert!(m.contains("power model"), "{m}");
    // A logic expression of a domain does not use supply nets.
    let m = fails(
        "add_power_state PD -domain -state {A -logic_expr {VDD == 1'b1}}\n",
        "UPF0060",
    );
    assert!(m.contains("`/VDD`"), "{m}");
    fails(
        "add_power_state PD -domain -state {A -logic_expr {SS.power == X}}\n",
        "UPF0060",
    );
    // A logic expression of a supply set: own states only.
    fails(
        "add_power_state SS -state {A -logic_expr {SS2 == ON}}\n",
        "UPF0060",
    );
    fails(
        "add_power_state SS -state {A -logic_expr {PD == ON}}\n",
        "UPF0060",
    );
    read("add_power_state SS -state {A -logic_expr {en && SS == ON}}\n").ok();
    // A supply expression uses the functions of its own set.
    let m = fails(
        "add_power_state SS -state {A -supply_expr {SS2.power == FULL_ON}}\n",
        "UPF0060",
    );
    assert!(m.contains("another supply set"), "{m}");
    let m = fails(
        "add_power_state SS -state {A -supply_expr {x == FULL_ON}}\n",
        "UPF0060",
    );
    assert!(m.contains("neither the power nor the ground"), "{m}");
    read("add_power_state SS -state {A -supply_expr {SS.power == FULL_ON}} -state {B -supply_expr {VSS == OFF}}\n").ok();
    // A direct reference to the state itself.
    let m = fails(
        "add_power_state G -state {A -logic_expr {G == A}}\n",
        "UPF0061",
    );
    assert!(m.contains("`A`"), "{m}");
    fails(
        "add_power_state G -state {A -logic_expr {en && G != A}}\n",
        "UPF0061",
    );
    read("add_power_state G -state {A} -state {B -logic_expr {G == A}}\n").ok();
}

#[test]
fn group_composite_and_indirect_rules_of_6_5_6() {
    // e: a group state refers to no supply port, net or function.
    let m = fails(
        "add_power_state G -state {A -logic_expr {VDD == 1'b1}}\n",
        "UPF0076",
    );
    assert!(m.contains("`/VDD`") && m.contains("6.5.6 e"), "{m}");
    fails(
        "add_power_state G -state {A -logic_expr {SS.power == X}}\n",
        "UPF0076",
    );
    read("add_power_state G -state {A -logic_expr {en && PD == ON && SS == ON}}\n").ok();
    // d: a composite domain state refers to the power states of its subdomains only.
    let comp = "create_composite_domain C -subdomains {PD}\n";
    let m = fails(
        &format!("{comp}add_power_state C -domain -state {{A -logic_expr {{PD2 == ON}}}}\n"),
        "UPF0077",
    );
    assert!(m.contains("`/PD2`") && m.contains("6.5.6 d"), "{m}");
    read(&format!(
        "{comp}add_power_state C -domain -state {{A -logic_expr {{PD == ON}}}}\n"
    ))
    .ok();
    // The subdomains of an update count, and a plain domain may name any domain (c).
    read(&format!(
        "{comp}create_composite_domain C -update -subdomains {{PD2}}\nadd_power_state C -domain -state {{A -logic_expr {{PD2 == ON}}}}\n"
    ))
    .ok();
    read("add_power_state PD -domain -state {A -logic_expr {PD2 == ON}}\n").ok();
    // q: a reference through other states, in one command, in two, or across objects.
    let m = fails(
        "add_power_state G -state {A -logic_expr {G == B}} -state {B -logic_expr {G == A}}\n",
        "UPF0078",
    );
    assert!(m.contains("`B`") && m.contains("6.5.6 q"), "{m}");
    fails(
        "add_power_state G -state {A -logic_expr {G == B}} -state {B}\nadd_power_state G -update -state {B -logic_expr {G == A}}\n",
        "UPF0078",
    );
    fails(
        "add_power_state G -state {A -logic_expr {PD == X}}\nadd_power_state PD -domain -state {X -logic_expr {G == A}}\n",
        "UPF0078",
    );
    read("add_power_state G -state {A -logic_expr {G == B}} -state {B -logic_expr {en}}\n").ok();
}

#[test]
fn expressions_in_a_command_have_their_errors() {
    let m = fails(
        "add_power_state G -state {A -logic_expr {a && }}\n",
        "UPF0056",
    );
    assert!(m.contains("column 6") && m.contains("-logic_expr"), "{m}");
    let deep = format!("{}a{}", "(".repeat(70), ")".repeat(70));
    let m = fails(
        &format!("add_power_state G -state {{A -logic_expr {{{deep}}}}}\n"),
        "UPF0057",
    );
    assert!(m.contains("64"), "{m}");
    let m = fails("add_power_state G -state {A -wrong x}\n", "UPF0011");
    assert!(m.contains("-wrong"), "{m}");
    fails("add_power_state G -state {A -legal -illegal}\n", "UPF0034");
    fails(
        "add_power_state G -state {A -logic_expr {a} -logic_expr {b}}\n",
        "UPF0012",
    );
}

#[test]
fn add_state_transition_records_its_options() {
    let run = read(
        "add_power_state SS -state {A} -state {B} -state {C}\nadd_state_transition SS -transition {t1 -from A -to B} -transition {t2 -from {A B} -to C -illegal} -transition {t3 -paired {{A B} {B C}}} -transition {t4 -from {} -to A} -complete\n",
    );
    let t = transitions(&run);
    assert_eq!(t.len(), 1);
    assert_eq!(t[0].kind, StateObject::Supply);
    assert!(t[0].complete);
    assert_eq!(
        t[0].transitions,
        vec![
            StateTransition {
                name: "t1".into(),
                from: Some(vec!["A".into()]),
                to: Some(vec!["B".into()]),
                paired: vec![],
                legality: None
            },
            StateTransition {
                name: "t2".into(),
                from: Some(vec!["A".into(), "B".into()]),
                to: Some(vec!["C".into()]),
                paired: vec![],
                legality: Some(Legality::Illegal)
            },
            StateTransition {
                name: "t3".into(),
                from: None,
                to: None,
                paired: vec![("A".into(), "B".into()), ("B".into(), "C".into())],
                legality: None
            },
            StateTransition {
                name: "t4".into(),
                from: Some(vec![]),
                to: Some(vec!["A".into()]),
                paired: vec![],
                legality: None
            },
        ]
    );
    assert_eq!(t[0].transitions[0].legality(), Legality::Legal);
}

#[test]
fn transitions_are_checked_against_the_states() {
    let m = fails(
        "add_power_state SS -state {A}\nadd_state_transition SS -transition {t -from A -to Z}\n",
        "UPF0065",
    );
    assert!(m.contains("`Z`") && m.contains("`/SS`"), "{m}");
    // Predefined states are states.
    read("add_state_transition SS -transition {t -from ON -to OFF}\n").ok();
    let m = fails(
        "add_state_transition PD -domain -transition {t -from ON -to OFF}\n",
        "UPF0065",
    );
    assert!(m.contains("`ON`"), "{m}");
    read("add_state_transition PD -domain -transition {t -from UNDEFINED -to ERROR}\n").ok();
    let m = fails(
        "add_power_state SS -state {A}\nadd_state_transition SS -transition {t -from A -to A}\n",
        "UPF0066",
    );
    assert!(m.contains("`t`") && m.contains("`A`"), "{m}");
    fails(
        "add_state_transition SS -transition {t -paired {{ON ON}}}\n",
        "UPF0066",
    );
    fails(
        "add_state_transition SS -transition {t -from {ON OFF} -to {OFF}}\n",
        "UPF0066",
    );
    fails("add_state_transition SS -transition {t}\n", "UPF0067");
    fails(
        "add_state_transition SS -transition {t -from ON}\n",
        "UPF0035",
    );
    fails(
        "add_state_transition SS -transition {t -to ON}\n",
        "UPF0035",
    );
    // An instance takes the states of its model: not checked.
    read("add_state_transition u1 -transition {t -from RUN -to STOP}\n").ok();
    fails(
        "add_state_transition SS -transition {t -from ON -to OFF} -transition {t -from OFF -to ON}\n",
        "UPF0070",
    );
    fails(
        "add_state_transition SS -transition {t -from ON -to OFF -legal -illegal}\n",
        "UPF0034",
    );
}

#[test]
fn transitions_update_follows_5_10() {
    fails(
        "add_state_transition SS -update -transition {t -from ON -to OFF}\n",
        "UPF0029",
    );
    fails(
        "add_state_transition SS -transition {t -from ON -to OFF}\nadd_state_transition SS -transition {u -from OFF -to ON}\n",
        "UPF0030",
    );
    let run = read(
        "add_state_transition SS -transition {t -from ON -to OFF}\nadd_state_transition SS -update -transition {t -illegal} -transition {u -from OFF -to ON}\nadd_state_transition SS -update -complete\n",
    );
    let t = transitions(&run);
    assert_eq!(t.len(), 3);
    assert!(t[2].complete && t[2].transitions.is_empty());
    fails(
        "add_state_transition SS -transition {t -from ON -to OFF}\nadd_state_transition SS -update -transition {t -from OFF -to ON}\n",
        "UPF0031",
    );
    fails(
        "add_state_transition SS -transition {t -from ON -to OFF -illegal}\nadd_state_transition SS -update -transition {t -legal}\n",
        "UPF0031",
    );
}

fn kinds_of(run: &crate::Run) -> Vec<CommandKind> {
    run.ok()
        .0
        .commands
        .iter()
        .map(|c| c.kind.clone())
        .filter(|k| {
            matches!(
                k,
                CommandKind::AddPowerState(_)
                    | CommandKind::AddStateTransition(_)
                    | CommandKind::CreatePowerStateGroup(_)
                    | CommandKind::LegacyPst(_)
            )
        })
        .collect()
}

fn notes_of(run: &crate::Run) -> Vec<Diagnostic> {
    run.ok()
        .1
        .iter()
        .filter(|d| d.code().as_str() == "UPF0038")
        .cloned()
        .collect()
}

#[test]
fn describe_state_transition_is_rewritten_with_a_note() {
    let legacy = read(
        "add_power_state PD -domain -state {A} -state {B}\ndescribe_state_transition t1 -object PD -from A -to B\ndescribe_state_transition t2 -object PD -from B -to A -illegal\n",
    );
    let hand = read(
        "add_power_state PD -domain -state {A} -state {B}\nadd_state_transition PD -transition {t1 -from A -to B}\nadd_state_transition PD -update -transition {t2 -from B -to A -illegal}\n",
    );
    assert_eq!(
        kinds_of(&legacy),
        kinds_of(&hand),
        "the rewritten record is the current form"
    );
    let n = notes_of(&legacy);
    assert_eq!(n.len(), 2);
    assert!(
        n[0].message.contains("describe_state_transition")
            && n[0].message.contains("add_state_transition")
            && n[0].message.contains("deprecated"),
        "{}",
        n[0].message
    );
    assert_eq!(notes_of(&hand), [] as [craft_api::diag::Diagnostic; 0]);
    let m = fails("describe_state_transition t -from A -to B\n", "UPF0035");
    assert!(m.contains("-object"), "{m}");
    fails(
        "describe_state_transition t -object nothing -from A -to B\n",
        "UPF0058",
    );
    fails(
        "describe_state_transition t -object SS -from ON -to ON\n",
        "UPF0066",
    );
}

#[test]
fn a_power_state_group_is_made_in_the_scope() {
    let run = run_in(
        "create_power_state_group G\nset_scope u1\ncreate_power_state_group G\n",
        &[],
        design(),
    );
    let (m, _) = run.ok();
    let groups: Vec<_> = m
        .commands
        .iter()
        .filter_map(|c| match &c.kind {
            CommandKind::CreatePowerStateGroup(g) => Some((g.clone(), c.scope.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(
        groups,
        vec![
            (PowerStateGroup { name: r("G", &[]) }, HierPath::root()),
            (
                PowerStateGroup {
                    name: r("u1/G", &[])
                },
                p("u1")
            ),
        ]
    );
    let m = fails("create_power_state_group G\n", "UPF0069");
    assert!(m.contains("`/G`"), "{m}");
    fails("create_power_state_group PD\n", "UPF0069");
    fails("create_power_state_group VDD\n", "UPF0069");
    fails("create_power_state_group u1\n", "UPF0069");
    fails("create_power_state_group a/b\n", "UPF0027");
}

// ---- the legacy PST ----------------------------------------------------------------------------------------

#[test]
fn a_pst_is_kept_as_a_legacy_table() {
    // Table D.1 (p. 399) replaces the PST commands with a group and `-supply_expr`, but 6.5.6 f
    // gives a group no supply expression and 6.5.6 e no logic expression on supply nets, so no
    // current form holds the table: it is its own record, with a note per command.
    let legacy = read(
        "create_supply_net N1; create_supply_net N2\ncreate_pst pt -supplies {VDD N1 N2}\nadd_pst_state s1 -pst pt -state {on1 on2 off}\nadd_pst_state s2 -pst pt -state {on1 * off}\nadd_pst_state s3 -pst pt -state {* * *}\n",
    );
    let k = kinds_of(&legacy);
    assert_eq!(
        k[1..],
        [CommandKind::LegacyPst(LegacyPst {
            name: r("pt", &[]),
            scope: HierPath::root(),
            supplies: vec![r("VDD", &[]), r("N1", &[]), r("N2", &[])],
            states: vec![
                LegacyPstState {
                    name: "s1".into(),
                    values: vec![Some("on1".into()), Some("on2".into()), Some("off".into())],
                },
                LegacyPstState {
                    name: "s2".into(),
                    values: vec![Some("on1".into()), None, Some("off".into())],
                },
                LegacyPstState {
                    name: "s3".into(),
                    values: vec![None, None, None],
                },
            ],
        })]
    );
    // No group and no power state is made (the table is not a current form).
    assert!(k[1..].iter().all(|c| !matches!(
        c,
        CommandKind::CreatePowerStateGroup(_) | CommandKind::AddPowerState(_)
    )));
    let n: Vec<_> = legacy
        .ok()
        .1
        .iter()
        .filter(|d| d.code().as_str() == "UPF0079")
        .cloned()
        .collect();
    assert_eq!(n.len(), 4, "a note per legacy command: {n:#?}");
    assert_eq!(notes_of(&legacy), [] as [craft_api::diag::Diagnostic; 0]);
    for (note, cmd) in n.iter().zip([
        "create_pst",
        "add_pst_state",
        "add_pst_state",
        "add_pst_state",
    ]) {
        assert_eq!(note.code().as_str(), "UPF0079");
        assert!(
            note.message.contains(cmd)
                && note.message.contains("legacy")
                && note.message.contains("Annex D")
                && note.message.contains("no current form"),
            "{}",
            note.message
        );
    }
    // Rows that overlap through `*` are allowed, with a note that names both rows.
    let overlaps: Vec<_> = legacy
        .ok()
        .1
        .iter()
        .filter(|d| d.code().as_str() == "UPF0075")
        .collect();
    assert_eq!(overlaps.len(), 2, "{overlaps:#?}");
    assert!(
        overlaps[0].message.contains("`s2`") && overlaps[0].message.contains("`s1`"),
        "{}",
        overlaps[0].message
    );
    assert!(
        overlaps[1].message.contains("`s3`") && overlaps[1].message.contains("`s1`"),
        "{}",
        overlaps[1].message
    );
    // Rows that exclude each other have no note.
    let apart = read(
        "create_supply_net N1\ncreate_pst pt -supplies {VDD N1}\nadd_pst_state a -pst pt -state {on1 p}\nadd_pst_state b -pst pt -state {on1 q}\nadd_pst_state c -pst pt -state {off p}\n",
    );
    assert!(apart.ok().1.iter().all(|d| d.code().as_str() != "UPF0075"));
    // A table with no row is a record with no state.
    let none = read("create_pst pt -supplies {VDD}\n");
    let k = kinds_of(&none);
    assert!(matches!(&k[1], CommandKind::LegacyPst(p) if p.states.is_empty()));
}

#[test]
fn pst_commands_are_checked() {
    let m = fails("create_pst pt\n", "UPF0035");
    assert!(m.contains("-supplies"), "{m}");
    let m = fails("create_pst pt -supplies {nothing}\n", "UPF0032");
    assert!(m.contains("`/nothing`"), "{m}");
    fails("create_pst PD -supplies {VDD}\n", "UPF0069");
    fails("create_pst G -supplies {VDD}\n", "UPF0069");
    let m = fails(
        "create_pst pt -supplies {VDD VSS}\nadd_pst_state s -pst pt -state {a}\n",
        "UPF0033",
    );
    assert!(
        m.contains("1 state names") && m.contains("2 supplies"),
        "{m}"
    );
    let m = fails("add_pst_state s -pst nopst -state {a}\n", "UPF0071");
    assert!(m.contains("nopst"), "{m}");
    let m = fails(
        "create_pst pt -supplies {VDD}\nadd_pst_state s -pst pt -state {a}\nadd_pst_state s -pst pt -state {b}\n",
        "UPF0070",
    );
    assert!(m.contains("twice") && m.contains("`s`"), "{m}");
    fails(
        "create_pst pt -supplies {VDD}\nadd_pst_state s -state {a}\n",
        "UPF0035",
    );
    fails(
        "create_pst pt -supplies {VDD}\nadd_pst_state s -pst pt\n",
        "UPF0035",
    );
    fails(
        "create_pst pt -supplies {VDD}\nadd_pst_state s -pst pt -state {a/b}\n",
        "UPF0027",
    );
    // The table is no group: a current-form command for it names no object with power states.
    fails(
        "create_pst pt -supplies {VDD}\nadd_pst_state s -pst pt -state {a}\nadd_power_state pt -group -state {y}\n",
        "UPF0058",
    );
}

#[test]
fn review_fixes_hold() {
    // Operands of a chain keep the depth budget (the tree is never deeper than the limit).
    let t = format!(
        "a == {}",
        format!("{}a{}", "(".repeat(40), ")".repeat(40)).repeat(1)
    );
    at_root(&t);
    let chain = format!("a{}", " == (a".repeat(30) + &")".repeat(30));
    assert!(fault(&format!("{chain}{}", " == (a".repeat(40) + &")".repeat(40))).too_deep);
    // A function of a domain handle has no power states.
    fails("add_power_state PD.primary.power -state {A}\n", "UPF0058");
    // A braced state is refined with its voltage.
    read("add_power_state SS -state {A -supply_expr {power == {FULL_ON}}}\nadd_power_state SS -update -state {A -supply_expr {power == {FULL_ON 1.0}}}\n").ok();
    // A legacy command from another scope is no scope error.
    read("create_pst pt -supplies {VDD}\nadd_pst_state s -pst pt -state {a}\nset_scope u1\nadd_pst_state s2 -pst /pt -state {b}\n").ok();
    read("add_state_transition SS -transition {t -from ON -to OFF}\nset_scope u1\ndescribe_state_transition t2 -object /SS -from OFF -to ON\n").ok();
}
