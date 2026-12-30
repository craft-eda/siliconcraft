#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::pedantic,
    reason = "tests"
)]

//! The hierarchy mapping on the recorded worker output (`tests/ast/hier_*.json`, written by
//! `cargo xtask equiv record` from `tests/rtl/hier_*.sv`).

use std::path::PathBuf;

use sc_api::diag::Diagnostic;
use sc_equiv_model::cells::{BlackBoxEntry, CellInfo, CellLib};
use sc_equiv_model::ir::{Bits4, Dir, InstTarget, Model, Module, Op, RegName};
use sc_equiv_model::rules::Rules;
use sc_equiv_model::verify::verify;
use sc_equiv_rtl::codes::{
    EQV0101, EQV0104, EQV0112, EQV0113, EQV0141, EQV0142, EQV0146, EQV0160, EQV0161, EQV0162,
    EQV0163, EQV0193,
};
use sc_equiv_rtl::json::read;
use sc_equiv_rtl::map::expr::{ExprCtx, name_piece};
use sc_equiv_rtl::map::hier::SUPPORTED;

type J = serde_json::Value;

/// What the worker with `isSigned` and `conversionKind` would add to a recorded file.
fn augment(v: &mut J) {
    match v {
        J::Object(o) => {
            match o.get("kind").and_then(J::as_str) {
                Some("PredefinedIntegerType") => {
                    let signed = o.get("name") != Some(&J::from("time"));
                    o.insert("isSigned".into(), J::Bool(signed));
                }
                Some("PackedStructType" | "PackedUnionType") => {
                    o.insert("isSigned".into(), J::Bool(false));
                }
                Some("Conversion") => {
                    o.insert("conversionKind".into(), J::from("Propagated"));
                }
                _ => {}
            }
            o.values_mut().for_each(augment);
        }
        J::Array(a) => a.iter_mut().for_each(augment),
        _ => {}
    }
}

fn bytes(name: &str) -> Vec<u8> {
    let p = PathBuf::from(crate::manifest_dir())
        .join("tests/ast")
        .join(format!("{name}.json"));
    let mut v: J = serde_json::from_slice(&std::fs::read(&p).unwrap()).unwrap();
    augment(&mut v);
    serde_json::to_vec(&v).unwrap()
}

fn map(name: &str) -> Result<Model, Vec<Diagnostic>> {
    let (ast, _) = read(&bytes(name)).unwrap();
    sc_equiv_rtl::map::map(&ast, name, None, &Rules::exact())
}

fn ok(name: &str) -> Model {
    let m = map(name).unwrap_or_else(|d| panic!("{name}: {d:?}"));
    verify(&m).unwrap_or_else(|d| panic!("{name}: {d:?}"));
    m
}

fn err(name: &str) -> Vec<Diagnostic> {
    map(name).expect_err(name)
}

fn top(m: &Model) -> &Module {
    &m.modules[m.top.index()]
}

fn port<'a>(m: &'a Module, name: &str) -> &'a sc_equiv_model::ir::Port {
    m.ports
        .iter()
        .find(|p| p.name.pieces[0].prefix == name)
        .unwrap_or_else(|| panic!("no port {name}"))
}

#[test]
fn port_bits_lsb_first_for_ascending_range() {
    let m = ok("hier_ports");
    let p = port(top(&m), "asc");
    assert_eq!(p.name.to_string(), "asc[0:3]");
    assert_eq!(p.name.bit(0), "asc[3]");
    assert_eq!(p.name.bit(3), "asc[0]");
    assert_eq!(p.dir, Dir::In);
}

#[test]
fn port_bits_descending_range() {
    let m = ok("hier_ports");
    let p = port(top(&m), "d");
    assert_eq!(p.name.to_string(), "d[3:0]");
    assert_eq!(p.name.bit(0), "d[0]");
    assert_eq!(p.name.bit(3), "d[3]");
    let one = port(top(&m), "one");
    assert_eq!(one.name.to_string(), "one");
    assert_eq!(top(&m).sigs[one.sig.index()].width, 1);
}

#[test]
fn offset_range() {
    let m = ok("hier_ports");
    let p = port(top(&m), "off");
    assert_eq!(p.name.to_string(), "off[7:4]");
    assert_eq!(p.name.bit(0), "off[4]");
    assert_eq!(p.name.bit(3), "off[7]");
}

#[test]
fn packed_2d_port_name_pieces() {
    let m = ok("hier_ports");
    let p = port(top(&m), "p2");
    assert_eq!(p.name.to_string(), "p2[1:0][3:0]");
    assert_eq!(p.name.bit(0), "p2[0][0]");
    assert_eq!(p.name.bit(4), "p2[1][0]");
    assert_eq!(top(&m).sigs[p.sig.index()].width, 8);
}

#[test]
fn struct_member_names() {
    let m = ok("hier_ports");
    let p = port(top(&m), "s");
    assert_eq!(p.name.to_string(), "s[5:0]");
    let (ast, _) = read(&bytes("hier_ports")).unwrap();
    let node = ast
        .nodes()
        .iter()
        .find(|n| n.kind == "Port" && n.name == "s")
        .unwrap();
    let mut ctx = ExprCtx::new(&ast, top(&m).clone());
    let names = ctx.reg_name(node, &[name_piece("s", vec![])]).unwrap();
    assert_eq!(names, RegName::parse("s.a[3:0],s.b[1:0]").unwrap());
    assert_eq!(names.bit(0), "s.b[0]");
    assert_eq!(names.bit(2), "s.a[0]");
}

fn sig_named(m: &Module, name: &str) -> Option<usize> {
    m.sigs
        .iter()
        .position(|s| s.name.as_ref().is_some_and(|n| n.to_string() == name))
}

#[test]
fn generate_block_names() {
    let m = ok("hier_gen");
    let t = top(&m);
    for n in ["g[0].w", "g[3].w", "blk.t", "genblk3.u"] {
        assert!(sig_named(t, n).is_some(), "{n}");
    }
    assert!(sig_named(t, "off.dead").is_none());
    let names: Vec<&str> = t.insts.iter().map(|i| i.name.as_flat()).collect();
    assert_eq!(names, ["g[0].u", "g[1].u", "g[2].u", "g[3].u"]);
}

#[test]
fn param_override_specialises_body() {
    let m = ok("hier_param");
    assert_eq!(m.modules.len(), 3);
    let t = top(&m);
    let targets: Vec<_> = t
        .insts
        .iter()
        .map(|i| match &i.target {
            InstTarget::Module(id) => *id,
            InstTarget::Cell(_) => panic!(),
        })
        .collect();
    assert_eq!(targets.len(), 3);
    assert_eq!(targets[0], targets[2]);
    assert_ne!(targets[0], targets[1]);
    let width = |id: sc_equiv_model::ir::ModuleId| {
        let c = &m.modules[id.index()];
        c.sigs[port(c, "x").sig.index()].width
    };
    assert_eq!((width(targets[0]), width(targets[1])), (4, 2));
}

fn driver_args(m: &Module, out: sc_equiv_model::ir::SigId) -> Vec<sc_equiv_model::ir::SigId> {
    let n = m.nodes.iter().find(|n| n.out == out).unwrap();
    assert_eq!(n.op, Op::Concat);
    n.args.clone()
}

#[test]
fn local_generate_reference_is_mapped() {
    let m = ok("hier_gen");
    let t = top(&m);
    let z = port(t, "z").sig;
    let w2 = sig_named(t, "g[2].w").unwrap();
    assert_eq!(driver_args(t, z)[0].index(), w2);
}

#[test]
fn named_block_reference_is_mapped() {
    let m = ok("hier_gen");
    let t = top(&m);
    let q = port(t, "q").sig;
    let blk = sig_named(t, "blk.t").unwrap();
    assert_eq!(driver_args(t, q)[0].index(), blk);
}

#[test]
fn cross_instance_reference_is_eqv0113() {
    let d = err("hier_cross");
    assert_eq!(*d[0].code(), EQV0113);
    assert!(d[0].message.contains("`q`"), "{}", d[0].message);
}

#[test]
fn two_drivers_is_eqv0112() {
    let d = err("hier_two_drivers");
    assert_eq!(*d[0].code(), EQV0112);
    assert!(
        d[0].message.contains("bits 0..0 of `y`"),
        "{}",
        d[0].message
    );
}

#[test]
fn disjoint_parts_are_not_two_drivers() {
    let m = ok("hier_partial");
    assert_eq!(top(&m).ports.len(), 4);
}

#[test]
fn udp_is_eqv0101() {
    let d = err("hier_udp");
    assert_eq!(*d[0].code(), EQV0101);
    assert!(d[0].message.contains("Primitive"), "{}", d[0].message);
}

#[test]
fn combinational_block_is_mapped() {
    ok("hier_proc");
}

#[test]
fn unknown_module_without_liberty_is_eqv0115() {
    let d = err("hier_cell");
    assert_eq!(*d[0].code(), sc_equiv_rtl::codes::EQV0115);
    assert!(d[0].message.contains("HIER_CELL_INV"), "{}", d[0].message);
}

#[test]
fn unknown_top_is_eqv0141() {
    let (ast, _) = read(&bytes("hier_ports")).unwrap();
    let d = sc_equiv_rtl::map::map(&ast, "nope", None, &Rules::exact()).unwrap_err();
    assert_eq!(*d[0].code(), EQV0141);
}

#[test]
fn connection_forms() {
    let m = ok("hier_conn");
    let t = top(&m);
    assert_eq!(t.insts.len(), 3);
    assert!(t.insts.iter().all(|i| i.conns.len() == 4));
    let names: Vec<&str> = t.insts[0].conns.iter().map(|c| c.port.as_str()).collect();
    assert_eq!(names, ["x[3:0]", "en", "y[3:0]", "v"]);
}

#[test]
fn definedness_reaches_wires_read_early_and_inputs_of_children() {
    ok("hier_def");
}

#[test]
fn a_conversion_in_the_callee_of_an_instance_output_is_the_identity() {
    // The conversion keeps the x: no `TwoState`, no obligation.
    let m = ok("hier_undef");
    assert!(!has_two_state(&m, "hier_undef_leaf"));
}

fn has_two_state(m: &Model, module: &str) -> bool {
    m.modules
        .iter()
        .find(|m| m.name == module)
        .unwrap()
        .nodes
        .iter()
        .any(|n| n.op == Op::TwoState)
}

#[test]
fn a_count_of_a_register_through_an_instance_converts_to_two_state_without_a_node() {
    let m = ok("hier_xr_ok");
    assert!(!has_two_state(&m, "hier_xr_ok"));
}

#[test]
fn an_x_source_on_the_enable_of_a_register_no_longer_refuses_the_conversion() {
    ok("hier_xr_en");
}

#[test]
fn an_x_source_inside_the_instance_no_longer_refuses_the_conversion() {
    let m = ok("hier_xr_div");
    assert!(!has_two_state(&m, "hier_xr_div"));
}

#[test]
fn a_body_with_one_instance_reached_by_an_x_source_maps() {
    ok("hier_defmix_x");
}

#[test]
fn supported_rows_have_the_hierarchy_kinds() {
    for k in [
        "Port",
        "Net",
        "ContinuousAssign",
        "GenerateBlock",
        "HierarchicalValue",
    ] {
        assert!(SUPPORTED.iter().any(|c| c.name == k), "{k}");
    }
}

fn map_edited(name: &str, edit: impl FnOnce(&mut J)) -> Result<Model, Vec<Diagnostic>> {
    let p = PathBuf::from(crate::manifest_dir())
        .join("tests/ast")
        .join(format!("{name}.json"));
    let mut v: J = serde_json::from_slice(&std::fs::read(&p).unwrap()).unwrap();
    augment(&mut v);
    edit(&mut v);
    let (ast, _) = read(&serde_json::to_vec(&v).unwrap()).unwrap();
    sc_equiv_rtl::map::map(&ast, name, None, &Rules::exact())
}

fn body_members(v: &mut J) -> &mut Vec<J> {
    v["design"]["members"][1]["body"]["members"]
        .as_array_mut()
        .unwrap()
}

#[test]
fn a_net_nobody_drives_is_undriven() {
    let m = ok("hier_undriven");
    let t = top(&m);
    let y = port(t, "y").sig;
    let args = driver_args(t, y);
    let hi = t.nodes.iter().find(|n| n.out == args[0]).unwrap();
    assert_eq!(hi.op, Op::Undriven);
    assert!(hi.args.is_empty());
}

#[test]
fn an_undriven_bit_of_a_two_state_variable_is_a_defined_zero() {
    // `p` converts the net `w`, which reads `y`: the conversion needs `y` defined, so the zero
    // fill of the undriven bit must be defined.
    let m = ok("hier_twostate");
    let t = top(&m);
    let y = sig_named(t, "y[1:0]").unwrap();
    let args = driver_args(t, sig_id(t, y));
    let c = t.nodes.iter().find(|n| n.out == args[0]).unwrap();
    assert_eq!(c.op, Op::Const(Bits4::from_u64(1, 0)));
}

fn sig_id(_t: &Module, i: usize) -> sc_equiv_model::ir::SigId {
    sc_equiv_model::ir::SigId(u32::try_from(i).unwrap())
}

#[test]
fn an_undriven_bit_of_a_four_state_variable_converts_without_a_refusal() {
    ok("hier_gap");
}

#[test]
fn overlapping_parts_are_eqv0112() {
    let d = err("hier_overlap");
    assert_eq!(*d[0].code(), EQV0112);
    assert!(
        d[0].message.contains("bits 1..1 of `y`"),
        "{}",
        d[0].message
    );
}

#[test]
fn driving_an_input_port_is_eqv0112() {
    let d = err("hier_inport");
    assert_eq!(*d[0].code(), EQV0112);
    assert!(
        d[0].message.contains("`a`") && d[0].message.contains("input port"),
        "{}",
        d[0].message
    );
}

#[test]
fn a_body_whose_instances_are_all_free_of_x_converts_without_a_node() {
    let m = ok("hier_defmix");
    assert!(!has_two_state(&m, "hier_defmix_leaf"));
}

#[test]
fn an_unconnected_input_converts_without_a_refusal() {
    ok("hier_unconn");
}

#[test]
fn a_second_port_on_one_symbol_is_eqv0142() {
    let d = map_edited("hier_ports", |v| {
        let members = body_members(v);
        let ports: Vec<usize> = (0..members.len())
            .filter(|i| members[*i]["kind"] == "Port")
            .collect();
        let first = members[ports[0]]["internalSymbol"].clone();
        members[ports[1]]["internalSymbol"] = first;
    })
    .unwrap_err();
    assert_eq!(*d[0].code(), EQV0142);
    assert!(d[0].message.contains("another port"), "{}", d[0].message);
}

#[test]
fn malformed_members_and_connections_are_eqv0104() {
    let d = map_edited("hier_ports", |v| body_members(v).push(J::from(7))).unwrap_err();
    assert_eq!(*d[0].code(), EQV0104);
    assert!(d[0].message.contains("members"), "{}", d[0].message);
    let inst = |v: &mut J| {
        body_members(v)
            .iter_mut()
            .find(|m| m["kind"] == "Instance")
            .unwrap()
            .clone()
    };
    let _ = inst;
    let d = map_edited("hier_conn", |v| {
        let m = body_members(v)
            .iter_mut()
            .find(|m| m["kind"] == "Instance")
            .unwrap();
        m["connections"] = J::from(5);
    })
    .unwrap_err();
    assert_eq!(*d[0].code(), EQV0104);
    assert!(d[0].message.contains("connections"), "{}", d[0].message);
    let d = map_edited("hier_conn", |v| {
        let m = body_members(v)
            .iter_mut()
            .find(|m| m["kind"] == "Instance")
            .unwrap();
        m["connections"][0]["expr"] = J::from(5);
    })
    .unwrap_err();
    assert_eq!(*d[0].code(), EQV0104);
    assert!(d[0].message.contains("connections"), "{}", d[0].message);
}

#[test]
fn an_instance_name_with_the_separator_is_eqv0353() {
    // `\a/b ` is one name in SystemVerilog and two parts of a path in a netlist: refused.
    let d = map_edited("hier_conn", |v| {
        let m = body_members(v)
            .iter_mut()
            .find(|m| m["kind"] == "Instance")
            .unwrap();
        m["name"] = J::from("a/b");
    })
    .unwrap_err();
    assert_eq!(d.len(), 1, "{d:?}");
    assert_eq!(d[0].code().as_str(), "EQV0353");
    assert!(d[0].message.contains("`a/b`"), "{}", d[0].message);
}

fn nested_blocks(depth: u32) -> J {
    let mut node = serde_json::json!({
        "name": "leaf", "kind": "GenerateBlock", "addr": 900_000, "members": [],
        "isUninstantiated": false, "constructIndex": 0, "branchKind": "IfTrue"
    });
    for k in 1..depth {
        node = serde_json::json!({
            "name": "b", "kind": "GenerateBlock", "addr": 900_000 + k, "members": [node],
            "isUninstantiated": false, "constructIndex": 0, "branchKind": "IfTrue"
        });
    }
    node
}

fn on_small_stack(depth: u32) -> Result<Model, Vec<Diagnostic>> {
    std::thread::Builder::new()
        .stack_size(2 << 20)
        .spawn(move || map_edited("hier_ports", |v| body_members(v).push(nested_blocks(depth))))
        .unwrap()
        .join()
        .unwrap()
}

#[test]
fn generate_nesting_is_capped_and_fits_a_small_stack() {
    assert!(on_small_stack(200).is_ok());
    let d = on_small_stack(300).unwrap_err();
    assert_eq!(*d[0].code(), EQV0146);
    assert!(d[0].message.contains("generate"), "{}", d[0].message);
}

#[test]
fn an_undriven_bit_between_two_parts_converts_without_a_refusal() {
    ok("hier_gap_mid");
}

#[test]
fn an_unconnected_input_is_undriven() {
    let m = ok("hier_conn");
    let t = top(&m);
    let u2 = t.insts.iter().find(|i| i.name.as_flat() == "u2").unwrap();
    let en = u2.conns.iter().find(|c| c.port == "en").unwrap();
    let n = t.nodes.iter().find(|n| n.out == en.sig).unwrap();
    assert_eq!(n.op, Op::Undriven);
}

#[test]
fn enum_type_declared_in_body_maps_with_its_values() {
    let m = ok("hier_enum_decl");
    let p = port(top(&m), "y");
    assert_eq!(top(&m).sigs[p.sig.index()].width, 1);
    // The enum type, its values and the alias are declaration-only members of the body.
    let (ast, _) = read(&bytes("hier_enum_decl")).unwrap();
    assert!(
        ast.nodes().iter().any(|n| n.kind == "EnumType"),
        "the fixture declares an enum type in the body"
    );
}

/// A power in a declared range and in the index of a select in a loop generate block.
#[test]
fn power_in_ranges_and_generate_indices() {
    let m = ok("hier_power");
    let t = top(&m);
    assert_eq!(t.sigs[port(t, "a").sig.index()].width, 4);
    assert_eq!(t.sigs[port(t, "y").sig.index()].width, 4);
}

/// A type parameter: each instance body gives its own type to the declarations that use it,
/// through the alias that slang links to and does not write.
#[test]
fn type_parameter_gives_each_instance_its_type() {
    let m = ok("hier_type_param");
    let t = top(&m);
    let width = |inst: &str, p: &str| {
        let i = t.insts.iter().find(|i| i.name.as_flat() == inst).unwrap();
        let InstTarget::Module(id) = i.target else {
            panic!("{inst} is a cell")
        };
        let c = &m.modules[id.index()];
        c.sigs[port(c, p).sig.index()].width
    };
    assert_eq!((width("inner", "a"), width("inner", "y")), (1, 1));
    assert_eq!((width("wide", "a"), width("wide", "y")), (4, 4));
    assert_eq!(t.sigs[port(t, "z").sig.index()].width, 4);
}

#[test]
fn a_type_parameter_passed_on_in_a_struct_keeps_its_type() {
    let m = ok("hier_type_param_pass");
    let t = top(&m);
    let i = t.insts.iter().find(|i| i.name.as_flat() == "mid").unwrap();
    let InstTarget::Module(id) = i.target else {
        panic!("mid is a cell")
    };
    let mid = &m.modules[id.index()];
    let i = mid
        .insts
        .iter()
        .find(|i| i.name.as_flat() == "leaf")
        .unwrap();
    let InstTarget::Module(id) = i.target else {
        panic!("leaf is a cell")
    };
    let leaf = &m.modules[id.index()];
    assert_eq!(leaf.sigs[port(leaf, "a").sig.index()].width, 4);
    assert_eq!(leaf.sigs[port(leaf, "y").sig.index()].width, 4);
}

#[test]
fn a_shared_body_gives_the_connections_its_type_parameter() {
    let m = ok("hier_type_param_shared");
    let t = top(&m);
    for inst in ["one", "two"] {
        let i = t.insts.iter().find(|i| i.name.as_flat() == inst).unwrap();
        let InstTarget::Module(id) = i.target else {
            panic!("{inst} is a cell")
        };
        let c = &m.modules[id.index()];
        assert_eq!(c.sigs[port(c, "a").sig.index()].width, 3, "{inst}");
        assert_eq!(c.sigs[port(c, "y").sig.index()].width, 3, "{inst}");
    }
}

/// A type parameter given on to instances inside a generate block and a generate loop.
#[test]
fn a_type_parameter_passed_on_inside_generate_blocks_resolves() {
    let m = ok("hier_type_param_gen");
    let t = top(&m);
    assert_eq!(t.sigs[port(t, "q_o").sig.index()].width, 4);
}

#[test]
fn an_empty_member_carries_no_hardware() {
    let m = ok("hier_empty_member");
    let t = top(&m);
    assert_eq!(t.sigs[port(t, "y").sig.index()].width, 2);
    assert!(t.insts.is_empty());
}

#[test]
fn loop_generate_without_iteration_is_empty() {
    let m = ok("hier_gen_empty");
    let t = top(&m);
    assert!(sig_named(t, "none[0].w").is_none());
    assert_eq!(t.sigs[port(t, "y").sig.index()].width, 4);
}

#[test]
fn loop_variable_declared_outside_the_loop() {
    let m = ok("hier_gen_outer");
    let t = top(&m);
    assert!(sig_named(t, "inv[0].w").is_some());
    assert!(sig_named(t, "inv[3].w").is_some());
    assert!(sig_named(t, "inv[4].w").is_none());
}

fn inst<'a>(m: &'a Module, name: &str) -> &'a sc_equiv_model::ir::Inst {
    m.insts
        .iter()
        .find(|i| i.name.as_flat() == name)
        .unwrap_or_else(|| panic!("no instance {name}"))
}

fn callee<'a>(m: &'a Model, i: &sc_equiv_model::ir::Inst) -> &'a Module {
    let InstTarget::Module(id) = i.target else {
        panic!("{} is a cell", i.name.as_flat())
    };
    &m.modules[id.index()]
}

fn conn<'a>(i: &'a sc_equiv_model::ir::Inst, port: &str) -> &'a sc_equiv_model::ir::Conn {
    i.conns
        .iter()
        .find(|c| c.port == port)
        .unwrap_or_else(|| panic!("no connection {port}"))
}

fn port_str<'a>(m: &'a Module, name: &str) -> &'a sc_equiv_model::ir::Port {
    m.ports
        .iter()
        .find(|p| p.name.to_string() == name)
        .unwrap_or_else(|| panic!("no port {name}"))
}

fn port_names(m: &Module) -> Vec<(String, Dir)> {
    m.ports
        .iter()
        .map(|q| (q.name.to_string(), q.dir))
        .collect()
}

#[test]
fn modport_ports_become_ports_of_the_module() {
    let m = ok("hier_modport");
    let t = top(&m);
    // The signals of the interface instance are signals of the module that instantiates it.
    for (n, w) in [("bus.data[3:0]", 4), ("bus.valid", 1), ("bus.clk", 1)] {
        let s = sig_named(t, n).unwrap_or_else(|| panic!("{n}"));
        assert_eq!(t.sigs[s].width, w, "{n}");
    }
    // The module that drives the members through `src` has them as outputs; the clock is an
    // input of the modport.
    let p = inst(t, "p");
    assert_eq!(
        port_names(callee(&m, p)),
        [
            ("b.data[3:0]".to_owned(), Dir::Out),
            ("b.valid".to_owned(), Dir::Out),
            ("b.clk".to_owned(), Dir::In),
            ("a[3:0]".to_owned(), Dir::In)
        ]
    );
    // The reader of the members has them as inputs.
    let c = inst(t, "c");
    assert_eq!(
        port_names(callee(&m, c)),
        [
            ("b.data[3:0]".to_owned(), Dir::In),
            ("b.valid".to_owned(), Dir::In),
            ("y[3:0]".to_owned(), Dir::Out),
            ("v".to_owned(), Dir::Out)
        ]
    );
    // The reader is connected to the signal of the interface, the driver to a fresh signal that
    // is joined into it.
    let bus_data = sig_named(t, "bus.data[3:0]").unwrap();
    assert_eq!(conn(c, "b.data[3:0]").sig.index(), bus_data);
    assert_ne!(conn(p, "b.data[3:0]").sig.index(), bus_data);
}

#[test]
fn the_interface_port_is_driven_by_its_connection() {
    let m = ok("hier_modport");
    let t = top(&m);
    let bus_clk = sig_named(t, "bus.clk").unwrap();
    let clk = port(t, "clk").sig;
    assert!(
        bus_clk == clk.index()
            || t.nodes
                .iter()
                .any(|n| n.out.index() == bus_clk && n.args == [clk]),
        "bus.clk is not driven by the port clk"
    );
    // The clock of the modport `src` is connected to it.
    assert_eq!(conn(inst(t, "p"), "b.clk").sig.index(), bus_clk);
}

#[test]
fn an_interface_port_passed_on_reaches_the_inner_module() {
    let m = ok("hier_modport_fwd");
    let t = top(&m);
    let req = sig_named(t, "bus.req[1:0]").unwrap();
    let ack = sig_named(t, "bus.ack").unwrap();
    let mid = inst(t, "mid");
    assert_eq!(conn(mid, "b.ack").sig.index(), ack);
    let midm = callee(&m, mid);
    assert_eq!(port_str(midm, "b.req[1:0]").dir, Dir::Out);
    let leaf = inst(midm, "leaf");
    // The middle module hands its own ports to the inner module.
    assert_eq!(conn(leaf, "b.ack").sig, port_str(midm, "b.ack").sig);
    assert_eq!(port_str(callee(&m, leaf), "b.req[1:0]").dir, Dir::Out);
    // The top module reads the member the middle module drives.
    let r = port(t, "r").sig;
    assert_eq!(driver_args(t, r)[0].index(), req);
}

#[test]
fn an_interface_port_without_a_modport_is_eqv0160() {
    let d = err("hier_modport_nomp");
    assert_eq!(*d[0].code(), EQV0160, "{d:?}");
    assert!(
        d[0].message.contains("`b` names no modport"),
        "{}",
        d[0].message
    );
}

#[test]
fn an_inout_modport_member_is_eqv0161() {
    let d = err("hier_modport_inout");
    assert_eq!(*d[0].code(), EQV0161, "{d:?}");
    assert!(d[0].message.contains("member `d`"), "{}", d[0].message);
    assert!(d[0].message.contains("modport `p`"), "{}", d[0].message);
}

#[test]
fn two_interface_instances_of_one_body_have_their_own_signals() {
    let m = ok("hier_modport_two");
    let t = top(&m);
    let d1 = sig_named(t, "b1.d[1:0]").unwrap();
    let d2 = sig_named(t, "b2.d[1:0]").unwrap();
    assert_ne!(d1, d2);
    // Each reader sees the signal of its own interface; the module bodies are shared.
    assert_eq!(conn(inst(t, "c1"), "b.d[1:0]").sig.index(), d1);
    assert_eq!(conn(inst(t, "c2"), "b.d[1:0]").sig.index(), d2);
    assert_eq!(inst(t, "p1").target, inst(t, "p2").target);
    // Each driver feeds its own interface: p1 reads `a`, p2 reads `c`.
    let join = |s: usize| {
        t.nodes
            .iter()
            .find(|n| n.out.index() == s)
            .unwrap()
            .args
            .clone()
    };
    assert_eq!(join(d1), [conn(inst(t, "p1"), "b.d[1:0]").sig]);
    assert_eq!(join(d2), [conn(inst(t, "p2"), "b.d[1:0]").sig]);
    assert_ne!(join(d1), join(d2));
}

#[test]
fn interfaces_with_a_clock_port_and_a_derived_range() {
    let m = ok("hier_modport_clk");
    let t = top(&m);
    let clk = port(t, "clk").sig;
    for (b, w) in [("s1", 1), ("s2", 1)] {
        let s = sig_named(t, &format!("{b}.clk")).unwrap();
        assert!(
            s == clk.index()
                || t.nodes
                    .iter()
                    .any(|n| n.out.index() == s && n.args == [clk]),
            "{b}.clk"
        );
        assert_eq!(t.sigs[s].width, w);
    }
    for b in ["s1", "s2"] {
        let strb = sig_named(t, &format!("{b}.strb[1:0]")).unwrap();
        assert_eq!(t.sigs[strb].width, 2);
    }
}

#[test]
fn a_repeated_interface_with_logic_is_eqv0163() {
    let d = err("hier_modport_logic");
    assert_eq!(*d[0].code(), EQV0163, "{d:?}");
    assert!(d[0].message.contains("`b2`"), "{}", d[0].message);
    assert!(
        d[0].message.contains("ContinuousAssign"),
        "{}",
        d[0].message
    );
}

#[test]
fn a_modport_output_that_names_a_wire_is_a_net() {
    let m = ok("hier_modport_wire");
    let t = top(&m);
    let prod = callee(&m, inst(t, "p"));
    // The bits the producer does not drive are undriven (a missing drive), not x.
    let w = port_str(prod, "b.w[3:0]").sig;
    let join = prod.nodes.iter().find(|n| n.out == w).unwrap();
    assert_eq!(join.op, Op::Concat);
    let hi = prod.nodes.iter().find(|n| n.out == join.args[0]).unwrap();
    assert_eq!(hi.op, Op::Undriven);
    // The interface wire is a net of the top module too, and the consumer reads it.
    let bus = sig_named(t, "bus.w[3:0]").unwrap();
    assert_eq!(conn(inst(t, "c"), "b.w[3:0]").sig.index(), bus);
}

#[test]
fn a_modport_output_never_written_reads_the_initial_value() {
    let m = ok("hier_modport_init_never");
    let prod = callee(&m, inst(top(&m), "p"));
    let v = port_str(prod, "b.v[3:0]").sig;
    let mut n = prod.nodes.iter().find(|n| n.out == v).unwrap();
    if n.op == Op::Concat && n.args.len() == 1 {
        n = prod.nodes.iter().find(|m| m.out == n.args[0]).unwrap();
    }
    // 4'h5, not x (IEEE 1800-2023 6.8).
    assert_eq!(n.op, Op::Const(Bits4::from_u64(4, 5)), "{n:?}");
}

#[test]
fn a_modport_output_partly_written_reads_the_initial_value_in_the_rest() {
    let m = ok("hier_modport_init_part");
    let prod = callee(&m, inst(top(&m), "p"));
    let v = port_str(prod, "b.v[3:0]").sig;
    let join = prod.nodes.iter().find(|n| n.out == v).unwrap();
    assert_eq!(join.op, Op::Concat, "{join:?}");
    // Bits 3:2 of 4'h5 are 2'b01.
    let hi = prod.nodes.iter().find(|n| n.out == join.args[0]).unwrap();
    assert_eq!(hi.op, Op::Const(Bits4::from_u64(2, 1)), "{hi:?}");
}

#[test]
fn an_interface_port_with_no_connection_is_eqv0160() {
    // The worker rejects an unconnected interface port, so the connection is cut from a
    // recorded file: the instance names no interface.
    let mut v: J = serde_json::from_slice(
        &std::fs::read(PathBuf::from(crate::manifest_dir()).join("tests/ast/hier_modport.json"))
            .unwrap(),
    )
    .unwrap();
    fn cut(v: &mut J) {
        match v {
            J::Object(o) => {
                o.remove("ifaceInstance");
                o.remove("iface");
                o.remove("modport");
                o.values_mut().for_each(cut);
            }
            J::Array(a) => a.iter_mut().for_each(cut),
            _ => {}
        }
    }
    fn only_connections(v: &mut J) {
        match v {
            J::Object(o) => {
                if let Some(J::Array(c)) = o.get_mut("connections") {
                    c.iter_mut().for_each(cut);
                }
                o.values_mut().for_each(only_connections);
            }
            J::Array(a) => a.iter_mut().for_each(only_connections),
            _ => {}
        }
    }
    only_connections(&mut v);
    augment(&mut v);
    let (ast, _) = read(&serde_json::to_vec(&v).unwrap()).unwrap();
    let d = sc_equiv_rtl::map::map(&ast, "hier_modport", None, &Rules::exact()).unwrap_err();
    assert_eq!(*d[0].code(), EQV0160, "{d:?}");
    assert!(
        d[0].message.contains("no connected interface instance"),
        "{}",
        d[0].message
    );
}

#[test]
fn an_interface_port_that_is_not_an_input_is_eqv0162() {
    let d = err("hier_modport_outport");
    assert_eq!(*d[0].code(), EQV0162, "{d:?}");
    assert!(d[0].message.contains("port `q`"), "{}", d[0].message);
    assert!(d[0].message.contains("not an input"), "{}", d[0].message);
}

fn noted(name: &str) -> (Model, Vec<Diagnostic>) {
    let (ast, _) = read(&bytes(name)).unwrap();
    let (m, notes) = sc_equiv_rtl::map::map_noted(
        &ast,
        name,
        None,
        &Rules::exact(),
        &sc_equiv_rtl::map::MapOptions::default(),
    )
    .unwrap_or_else(|d| panic!("{name}: {d:?}"));
    verify(&m).unwrap_or_else(|d| panic!("{name}: {d:?}"));
    (m, notes)
}

#[test]
fn continuous_drivers_of_the_same_constant_merge_with_eqv0193() {
    let (m, notes) = noted("hier_same_const");
    let w: Vec<&Diagnostic> = notes.iter().filter(|d| *d.code() == EQV0193).collect();
    assert_eq!(w.len(), 1, "{notes:?}");
    let msg = &w[0].message;
    for part in [
        "module `hier_same_const`",
        "bits 1..0 of `t`",
        "2 continuous assignments",
        "the same constant 2'b00",
        "IEEE 1800-2023 6.5",
        "hier_same_const.sv:7:",
        "`g[0]`",
        "`g[1]`",
    ] {
        assert!(msg.contains(part), "{part}: {msg}");
    }
    // One driver of `t`: the constant 0.
    let t = top(&m);
    let sig = sig_named(t, "t[1:0]").unwrap();
    let args = driver_args(t, sc_equiv_model::ir::SigId(u32::try_from(sig).unwrap()));
    let width: u32 = args.iter().map(|a| t.sigs[a.index()].width).sum();
    assert_eq!(width, 2);
    // The pattern is wiring over constants; its leaves are all 0.
    let mut stack = args;
    let mut leaves = 0;
    while let Some(s) = stack.pop() {
        let k = t.nodes.iter().find(|n| n.out == s).unwrap();
        match &k.op {
            Op::Concat | Op::Slice { .. } | Op::Ext { .. } | Op::Repl(_) => {
                stack.extend(k.args.iter().copied());
            }
            Op::Const(b) => {
                leaves += 1;
                assert_eq!(*b, Bits4::from_u64(b.width(), 0));
            }
            other => panic!("{other:?}"),
        }
    }
    assert!(leaves > 0);
}

/// A net may have several drivers, and drivers of one value resolve to it (6.6.1, Table 6-2): no
/// warning, and the bits have the value.
#[test]
fn continuous_drivers_of_a_net_with_one_constant_are_one_driver() {
    let (m, notes) = noted("hier_same_const_net");
    assert_eq!(notes, [], "{notes:?}");
    let v = crate::map_array::run_flat(&m, &[]);
    assert_eq!((v["y"].as_str(), v["z"].as_str()), ("01", "101"));
}

#[test]
fn continuous_drivers_that_are_not_one_constant_stay_eqv0112() {
    for (name, bits) in [
        ("hier_same_const_diff", "bits 1..0 of `y`"),
        ("hier_same_const_x", "bits 1..0 of `y`"),
        ("hier_same_const_net_diff", "bits 1..0 of `y`"),
        ("hier_same_const_net_x", "bits 1..0 of `y`"),
        ("hier_same_const_part", "bits 1..1 of `y`"),
        ("hier_same_const_proc", "bits 1..0 of `y`"),
        ("hier_same_const_sig", "bits 1..0 of `y`"),
        ("hier_same_const_three", "bits 1..0 of `y`"),
        ("hier_same_const_concat", "bits 1..1 of `y`"),
        ("hier_same_const_and", "bits 1..0 of `y`"),
    ] {
        let d = err(name);
        assert_eq!(*d[0].code(), EQV0112, "{name}: {d:?}");
        assert!(d[0].message.contains(bits), "{name}: {}", d[0].message);
    }
}

/// The refusal names the file, line and column of the driver that comes second: the value of an
/// assignment, or a procedural block.
#[test]
fn two_drivers_name_the_place_of_the_second() {
    for (name, place) in [
        ("hier_two_drivers", " at hier_two_drivers.sv:4:14"),
        ("hier_overlap", " at hier_overlap.sv:4:19"),
        ("hier_same_const_proc", " at hier_same_const_proc.sv:4:3"),
    ] {
        let d = err(name);
        assert_eq!(*d[0].code(), EQV0112, "{name}: {d:?}");
        assert!(d[0].message.ends_with(place), "{name}: {}", d[0].message);
    }
}

/// The seeded fault takes the first of two constants that differ.
#[test]
fn mutation_merges_any_constant_is_caught() {
    let rules = Rules::mutated(sc_equiv_model::rules::Mutation::MergesAnyConstant);
    assert!(crate::map_stream::map_with("hier_same_const_net_diff", &rules).is_ok());
}

/// An instantiated module with an output and no body stands for a cell that nothing binds. A module without an
/// output, one whose output starts from a value, one with an instance and the top are none.
#[test]
fn an_instantiated_module_with_an_output_and_no_body_is_refused() {
    let d = map("hier_no_body").unwrap_err();
    assert_eq!(d.len(), 1, "{d:?}");
    assert_eq!(d[0].code().as_str(), "EQV0184");
    assert!(d[0].message.contains("module `hier_no_body_cell`"), "{d:?}");
    // Bound to a cell, the other modules are read.
    let pin = |n: &str, d: Dir| (n.to_owned(), d);
    let lib = CellLib::from_cells(vec![CellInfo {
        name: "CELL".to_owned(),
        pins: vec![pin("a", Dir::In), pin("y", Dir::Out)],
        inouts: Vec::new(),
        clock_gate: None,
    }])
    .with_black_boxes(vec![BlackBoxEntry {
        module: "hier_no_body_cell".to_owned(),
        parameters: Vec::new(),
        ignore: vec!["N".to_owned()],
        cell: "CELL".to_owned(),
    }]);
    let (ast, _) = read(&bytes("hier_no_body")).unwrap();
    let m = sc_equiv_rtl::map::map(&ast, "hier_no_body", Some(&lib), &Rules::exact());
    let m = m.unwrap_or_else(|d| panic!("{d:?}"));
    let names: Vec<&str> = m.modules.iter().map(|m| m.name.as_str()).collect();
    for want in [
        "hier_no_body_probe",
        "hier_no_body_tie",
        "hier_no_body_wrap",
    ] {
        assert!(names.contains(&want), "{want} in {names:?}");
    }
}
