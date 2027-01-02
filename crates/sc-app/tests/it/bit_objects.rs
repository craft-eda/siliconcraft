//! The object index of the Bit IR against the netlist source: the names that a constraint finds
//! the ports and the boundary buffers by before the mapping are the names it finds them by after.
#![allow(clippy::unwrap_used, reason = "tests")]

use craft_bit::{BIT, BitIr};
use craft_text::glob::Pattern;
use craft_word::{OpKind, OpSpec, ValueId, WModuleId, WordIr};
use sc_synth::bit_objects::BitObjects;
use sc_timing::source::netlist::NetlistSource;
use sc_timing::source::{ObjectIndex, QueryKind};

use crate::synth_blocks::{call, ctx_of, nary, read_sdc, registry, steps};

/// `leaf(a, b) = a & b`; `top` has the scalar `clk`, the one-bit vector `v` (`input [0:0] v`),
/// the bus `a` of two bits, two instances of `leaf` (`u0` and `u1`) and the outputs `y0`, `y1`
/// and `o` (the bus).
fn design() -> (WordIr, WModuleId) {
    let mut ir = WordIr::new();
    let leaf = ir.add_module("leaf").unwrap();
    let port = |ir: &mut WordIr, m, name: &str, width| {
        let op = ir
            .add_op(m, OpSpec::Input { name, width }, None, None)
            .unwrap();
        (op, ValueId::new(ir.op_results(op).start))
    };
    let (_, in_a) = port(&mut ir, leaf, "a", 1);
    let (_, in_b) = port(&mut ir, leaf, "b", 1);
    let and = nary(&mut ir, leaf, OpKind::And, &[in_a, in_b]);
    ir.add_op(
        leaf,
        OpSpec::Output {
            name: "y",
            value: and,
        },
        None,
        None,
    )
    .unwrap();
    let top = ir.add_module("top").unwrap();
    let (_, clk) = port(&mut ir, top, "clk", 1);
    let (v_op, v) = port(&mut ir, top, "v", 1);
    ir.set_port_vector(v_op).unwrap();
    let (_, bus) = port(&mut ir, top, "a", 2);
    for k in 0..2 {
        let name = format!("u{k}");
        let u = ir
            .add_op(
                top,
                OpSpec::Inst {
                    callee: leaf,
                    name: &name,
                    args: &[clk, v],
                },
                None,
                None,
            )
            .unwrap();
        let y = ValueId::new(ir.op_results(u).start);
        let out = format!("y{k}");
        ir.add_op(
            top,
            OpSpec::Output {
                name: &out,
                value: y,
            },
            None,
            None,
        )
        .unwrap();
    }
    ir.add_op(
        top,
        OpSpec::Output {
            name: "o",
            value: bus,
        },
        None,
        None,
    )
    .unwrap();
    (ir, top)
}

fn names(ix: &dyn ObjectIndex, kind: QueryKind) -> Vec<(String, Vec<String>)> {
    let mut budget = 1 << 20;
    let mut out: Vec<(String, Vec<String>)> = ix
        .find(kind, &Pattern::parse("*"), &mut budget)
        .unwrap()
        .into_iter()
        .map(|o| (ix.name(o), ix.all_names(o)))
        .collect();
    out.sort();
    out
}

#[test]
fn the_names_before_the_mapping_are_the_names_of_the_netlist_source_after_it() {
    let reg = registry();
    let mut c = ctx_of(&reg, &[], design());
    read_sdc(
        &reg,
        &mut c,
        "create_clock -name clk -period 10 [get_ports clk]\n\
         create_generated_clock -name g -source [get_ports clk] -divide_by 1 [get_pins u0/y]\n",
    );
    call(&reg, &mut c, "lower", serde_json::json!({})).unwrap();
    let snap = c.db.snapshot();
    let ir: BitIr = snap.design.ext::<BitIr>(&BIT).unwrap().clone();
    drop(snap);
    let top = ir
        .modules()
        .into_iter()
        .find(|&m| ir.module_name(m) == "top")
        .unwrap();
    let before = BitObjects::new(&ir, top, crate::synth_lower::sky130(), None).unwrap();
    steps(&reg, &mut c, &["map"]);
    let snap = c.db.snapshot();
    let after = NetlistSource::new(&snap).unwrap();

    // The ports: scalar `clk`, the one-bit vector `v[0]` (also `v`), the bus bits.
    let ports = names(&before, QueryKind::Port);
    assert_eq!(ports, names(&after, QueryKind::Port));
    assert!(
        ports
            .iter()
            .any(|(n, all)| n == "v[0]" && all == &["v[0]", "v"]),
        "{ports:?}"
    );
    assert!(ports.iter().any(|(n, _)| n == "clk"), "{ports:?}");

    // The boundary buffer of the pin `u0/y`: its output pin by the cell and by the scope.
    let pin = |ix: &dyn ObjectIndex, text: &str| {
        let mut budget = 1 << 20;
        let hits = ix
            .find(QueryKind::Pin, &Pattern::parse(text), &mut budget)
            .unwrap();
        assert_eq!(hits.len(), 1, "{text}");
        (ix.name(hits[0]), ix.all_names(hits[0]))
    };
    let want = pin(&after, "u0/y");
    assert_eq!(want.1.len(), 2, "{want:?}");
    assert_eq!(pin(&before, "u0/y"), want);
    assert_eq!(pin(&before, &want.0), want);
    // The same pin of the other instance has no buffer.
    let mut budget = 1 << 20;
    assert_eq!(
        before
            .find(QueryKind::Pin, &Pattern::parse("u1/y"), &mut budget)
            .unwrap()
            .len(),
        0
    );
    // The cell has the name of the netlist cell.
    let cell = |ix: &dyn ObjectIndex| {
        let mut budget = 1 << 20;
        ix.find(QueryKind::Cell, &Pattern::parse("u0/y$pin"), &mut budget)
            .unwrap()
            .into_iter()
            .map(|o| ix.name(o))
            .collect::<Vec<_>>()
    };
    assert_eq!(cell(&before), ["u0/y$pin"]);
    assert_eq!(cell(&after), ["u0/y$pin"]);
}

// ---- the clock sources the stage `clock_gating` reads, against the timer on the netlist ----------

/// A clock definition as the test compares it: name, generated, the names of its objects sorted.
type Def = (String, bool, Vec<String>);

fn named(ix: &dyn ObjectIndex, found: &sc_timing::cons::ClockSources) -> Vec<Def> {
    found
        .defs
        .iter()
        .map(|d| {
            let mut names: Vec<String> = d.objects.iter().map(|&o| ix.name(o)).collect();
            names.sort();
            (d.name.clone(), d.generated, names)
        })
        .collect()
}

/// `design()` and a black box: the library cell `ha_1` as `u_bb` with `clk` and the bus bit as
/// inputs, its `SUM` read by the output `bb`, its `COUT` by `bc`.
fn design_with_black_box() -> (WordIr, WModuleId) {
    let (mut ir, top) = design();
    let cell = ir.add_library_module("sky130_fd_sc_hd__ha_1").unwrap();
    let port = |ir: &mut WordIr, m, name: &str| {
        let op = ir
            .add_op(m, OpSpec::Input { name, width: 1 }, None, None)
            .unwrap();
        ValueId::new(ir.op_results(op).start)
    };
    let ca = port(&mut ir, cell, "A");
    let cb = port(&mut ir, cell, "B");
    for name in ["COUT", "SUM"] {
        ir.add_op(
            cell,
            OpSpec::LibraryOutput {
                name,
                width: 1,
                deps: &[ca, cb],
            },
            None,
            None,
        )
        .unwrap();
    }
    let a = port(&mut ir, top, "bb_a");
    let b = port(&mut ir, top, "bb_b");
    let u = ir
        .add_op(
            top,
            OpSpec::Inst {
                callee: cell,
                name: "u_bb",
                args: &[a, b],
            },
            None,
            None,
        )
        .unwrap();
    let results = ir.op_results(u);
    for (k, name) in ["bc", "bb"].into_iter().enumerate() {
        ir.add_op(
            top,
            OpSpec::Output {
                name,
                value: ValueId::new(results.start + u32::try_from(k).unwrap()),
            },
            None,
            None,
        )
        .unwrap();
    }
    (ir, top)
}

/// The sorted names of the nets that the sources of `found` drive in the timer's netlist.
fn driven_nets(
    src: &NetlistSource,
    input: &sc_timing::source::GraphInput,
    found: &sc_timing::cons::ClockSources,
) -> Vec<String> {
    use sc_timing::source::{ObjRef, TimingSource as _};
    let mut out = Vec::new();
    for d in &found.defs {
        for &o in &d.objects {
            let (ObjRef::Port(p) | ObjRef::Pin(p)) = o else {
                panic!("a source that is no pin: {o:?}");
            };
            let net = input
                .nets
                .iter()
                .find(|n| n.driver == Some(p))
                .unwrap_or_else(|| panic!("no net is driven by {}", src.objects().name(o)));
            out.push(src.names().net(net.name_id));
        }
    }
    out.sort();
    out.dedup();
    out
}

#[test]
fn the_clock_sources_before_the_mapping_are_those_of_the_timer_after_it() {
    use sc_timing::source::TimingSource as _;
    let reg = registry();
    let mut c = ctx_of(&reg, &[], design_with_black_box());
    read_sdc(
        &reg,
        &mut c,
        "set_units -time ps -capacitance fF\n\
         create_clock -name clk -period 10 [get_ports clk]\n\
         create_clock -name vv -period 10 [get_ports {v[0]}]\n\
         create_clock -name bb -period 10 [get_pins u_bb/SUM]\n\
         create_generated_clock -name g -source [get_ports clk] -divide_by 1 [get_pins u0/y]\n",
    );
    call(&reg, &mut c, "lower", serde_json::json!({})).unwrap();
    let snap = c.db.snapshot();
    let ir: BitIr = snap.design.ext::<BitIr>(&BIT).unwrap().clone();
    let libs = crate::synth_lower::sky130();
    let job = craft_kernel::Job::new(None);
    let top = ir.roots()[0];
    let ix = BitObjects::new(&ir, top, libs, None).unwrap();
    let (packed, _) = sc_timing::delay::PackedLib::build(libs).unwrap();
    let cons = snap.design.constraints.clone();
    let before = sc_timing::cons::clock_sources(
        &cons,
        &ix,
        &ix,
        None,
        &packed,
        Some(libs),
        sc_timing::cons::lookup_budget(1000),
    );
    assert!(before.issues.is_empty(), "{:?}", before.issues);
    // The roots the stage hands to the pass are the nodes of those objects: the clock port, the
    // vector port bit, the `SUM` pin of the black box (its `COUT` is none) and the pin buffer.
    let roots = sc_synth::roots_of_design(&ir, &cons, libs, None, &job, None).unwrap();
    assert!(roots.notes.is_empty(), "{:?}", roots.notes);
    assert_eq!(roots.roots.len(), 4, "{:?}", roots.roots);
    drop(snap);

    steps(&reg, &mut c, &["map"]);
    let snap = c.db.snapshot();
    let src = NetlistSource::new(&snap).unwrap();
    let input = src.input(&packed, &job).unwrap();
    let view = sc_timing::cons::InputNets::new(&input, &packed);
    let after = sc_timing::cons::clock_sources(
        &cons,
        src.objects(),
        &view,
        Some(&input),
        &packed,
        Some(libs),
        sc_timing::cons::lookup_budget(1000),
    );
    assert!(after.issues.is_empty(), "{:?}", after.issues);
    assert_eq!(named(&ix, &before), named(src.objects(), &after));

    // The net that each root node becomes after the mapping is the net that the timer's clock
    // source pin drives.
    let stored = snap
        .design
        .ext::<sc_synth::StoredLitNets>(&sc_synth::LIT_NETS)
        .unwrap()
        .lit_nets();
    let nets = stored.module(top).unwrap();
    let mut from_roots: Vec<String> = roots
        .roots
        .iter()
        .map(|&n| {
            let net = nets.net(craft_bit::Lit::new(n, false)).unwrap();
            snap.design.net_name(net).into_owned()
        })
        .collect();
    from_roots.sort();
    from_roots.dedup();
    // The net of a one-bit vector port is `v` in the database and `v[0]` in the flat netlist of
    // the timer (the two readings of a bus bit), the same net.
    let from_timer: Vec<String> = driven_nets(&src, &input, &after)
        .into_iter()
        .map(|n| match n.strip_suffix("[0]") {
            Some(base) if from_roots.iter().any(|r| r == base) => base.to_owned(),
            _ => n,
        })
        .collect();
    assert_eq!(from_roots, from_timer);
    assert_eq!(from_roots.len(), 4, "{from_roots:?}");
}

/// `wrap(a, b)` has the black box `u_bb` (`ha_1`) and gives its `SUM`; `top` has one instance
/// `u_wrap` of it.
fn design_with_a_black_box_in_a_block() -> (WordIr, WModuleId) {
    let mut ir = WordIr::new();
    let cell = ir.add_library_module("sky130_fd_sc_hd__ha_1").unwrap();
    let port = |ir: &mut WordIr, m, name: &str| {
        let op = ir
            .add_op(m, OpSpec::Input { name, width: 1 }, None, None)
            .unwrap();
        ValueId::new(ir.op_results(op).start)
    };
    let (ca, cb) = (port(&mut ir, cell, "A"), port(&mut ir, cell, "B"));
    for name in ["COUT", "SUM"] {
        ir.add_op(
            cell,
            OpSpec::LibraryOutput {
                name,
                width: 1,
                deps: &[ca, cb],
            },
            None,
            None,
        )
        .unwrap();
    }
    let wrap = ir.add_module("wrap").unwrap();
    let (in_a, in_b) = (port(&mut ir, wrap, "a"), port(&mut ir, wrap, "b"));
    let bb = ir
        .add_op(
            wrap,
            OpSpec::Inst {
                callee: cell,
                name: "u_bb",
                args: &[in_a, in_b],
            },
            None,
            None,
        )
        .unwrap();
    let sum = ValueId::new(ir.op_results(bb).start + 1);
    ir.add_op(
        wrap,
        OpSpec::Output {
            name: "bb",
            value: sum,
        },
        None,
        None,
    )
    .unwrap();
    let top = ir.add_module("top").unwrap();
    let (px, py) = (port(&mut ir, top, "x"), port(&mut ir, top, "y"));
    let inst = ir
        .add_op(
            top,
            OpSpec::Inst {
                callee: wrap,
                name: "u_wrap",
                args: &[px, py],
            },
            None,
            None,
        )
        .unwrap();
    let out = ValueId::new(ir.op_results(inst).start);
    ir.add_op(
        top,
        OpSpec::Output {
            name: "o",
            value: out,
        },
        None,
        None,
    )
    .unwrap();
    (ir, top)
}

#[test]
fn a_pin_inside_a_kept_block_is_a_root_that_the_timer_finds_after_the_mapping() {
    use sc_timing::source::{ObjRef, TimingSource as _};
    let reg = registry();
    let mut c = ctx_of(&reg, &[], design_with_a_black_box_in_a_block());
    call(
        &reg,
        &mut c,
        "design.block",
        serde_json::json!({"module": "wrap"}),
    )
    .unwrap();
    read_sdc(
        &reg,
        &mut c,
        "set_units -time ps -capacitance fF\n\
         create_clock -name bb -period 10 [get_pins u_wrap/u_bb/SUM]\n",
    );
    call(&reg, &mut c, "lower", serde_json::json!({})).unwrap();
    let snap = c.db.snapshot();
    let ir: BitIr = snap.design.ext::<BitIr>(&BIT).unwrap().clone();
    let libs = crate::synth_lower::sky130();
    let job = craft_kernel::Job::new(None);
    let cons = snap.design.constraints.clone();
    let roots = sc_synth::roots_of_design(&ir, &cons, libs, None, &job, None).unwrap();
    assert!(roots.notes.is_empty(), "{:?}", roots.notes);
    assert_eq!(roots.roots.len(), 1, "{:?}", roots.roots);
    let wrap = ir
        .modules()
        .into_iter()
        .find(|&m| ir.module_name(m) == "wrap")
        .unwrap();
    drop(snap);

    steps(&reg, &mut c, &["map"]);
    let snap = c.db.snapshot();
    let stored = snap
        .design
        .ext::<sc_synth::StoredLitNets>(&sc_synth::LIT_NETS)
        .unwrap()
        .lit_nets();
    let local = {
        let net = stored
            .module(wrap)
            .unwrap()
            .net(craft_bit::Lit::new(roots.roots[0], false))
            .unwrap();
        snap.design.net_name(net).into_owned()
    };
    let (packed, _) = sc_timing::delay::PackedLib::build(libs).unwrap();
    let src = NetlistSource::new(&snap).unwrap();
    let input = src.input(&packed, &job).unwrap();
    let view = sc_timing::cons::InputNets::new(&input, &packed);
    let after = sc_timing::cons::clock_sources(
        &cons,
        src.objects(),
        &view,
        Some(&input),
        &packed,
        Some(libs),
        sc_timing::cons::lookup_budget(1000),
    );
    assert!(after.issues.is_empty(), "{:?}", after.issues);
    let [def] = after.defs.as_slice() else {
        panic!("{:?}", after.defs);
    };
    let [ObjRef::Pin(p)] = def.objects.as_slice() else {
        panic!("{:?}", def.objects);
    };
    let at = input
        .nets
        .iter()
        .position(|n| n.driver == Some(*p))
        .unwrap();
    // The net of the block is joined with the net of the top that it drives (`o`): the flat net
    // is found by the name of every member, among them the path of the instance and the local name.
    let names = src
        .objects()
        .all_names(ObjRef::Net(u32::try_from(at).unwrap()));
    assert!(
        names.contains(&format!("u_wrap/{local}")),
        "{local}: {names:?}"
    );
}
