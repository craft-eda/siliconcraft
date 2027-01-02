//! The object index of the flat Bit IR for the constraint lookup: one test for each kind of
//! object, the budget, and the same index at any thread count. The names against those of the
//! netlist source on a mapped design are in `sc-app` (`tests/it/bit_objects.rs`).
#![allow(clippy::unwrap_used, reason = "tests")]

use craft_bit::{BModuleId, BitIr, Lit, NodeKind};
use craft_core::id::LibCellId;
use craft_text::glob::Pattern;
use sc_synth::bit_objects::{BitObjects, IndexTestSwitch};
use sc_timing::source::{HierDir, ObjRef, ObjectIndex, PinKind, QueryKind, SrcPin};

use super::map::libs;

fn cell(name: &str) -> LibCellId {
    libs().cell(&format!("sky130_fd_sc_hd__{name}")).unwrap()
}

fn pin(cell: LibCellId, name: &str) -> u16 {
    let m = libs().master(cell);
    u16::try_from(m.pins.iter().position(|p| p.name == name).unwrap()).unwrap()
}

struct Fix {
    ir: BitIr,
    top: BModuleId,
    clk: Lit,
    vec1: Lit,
    ha_sum: Lit,
    ha_cout: Lit,
    buf_in: Lit,
    buf_out: Lit,
    leaf_x: Lit,
    leaf_y: Lit,
}

/// A top with a scalar `clk`, a one-bit vector `v[0]`, a two-bit vector `a`, a half adder cell
/// `u_ha` (outputs asked as SUM then COUT), a scalar boundary buffer `u0/y$pin` and a vector one
/// `u0/z[3]$pin` of the scopes `u0`, and a kept block `u_leaf` (input `x`, output `y`).
fn fix() -> Fix {
    let mut ir = BitIr::new();
    let leaf = ir.add_module("leaf");
    let lx = ir.add_input(leaf, "x", 0).unwrap();
    ir.add_output(leaf, "y", 0, lx.not()).unwrap();
    let top = ir.add_module("top");
    ir.set_module_scopes(top, 3).unwrap();
    ir.set_scope_tree(top, &[u32::MAX, 0, 1], &["", "u0", "g"])
        .unwrap();
    let clk = ir.add_input(top, "clk", 0).unwrap();
    let vec1 = ir.add_input(top, "v", 0).unwrap();
    let v = ir.last_port().unwrap();
    ir.set_port_vector(v).unwrap();
    let a0 = ir.add_input(top, "a", 0).unwrap();
    let a1 = ir.add_input(top, "a", 1).unwrap();
    let ha = cell("ha_1");
    let (_, ha_out) = ir
        .fixed_cell(
            top,
            ha,
            "u_ha",
            &[(pin(ha, "A"), a0), (pin(ha, "B"), a1)],
            &[pin(ha, "SUM"), pin(ha, "COUT")],
            None,
        )
        .unwrap();
    let buf = cell("buf_1");
    let (c1, b1) = ir
        .fixed_cell(
            top,
            buf,
            "u0/y$pin",
            &[(pin(buf, "A"), ha_out[0])],
            &[pin(buf, "X")],
            None,
        )
        .unwrap();
    ir.add_pin_cell(c1, 1, "y", None, true);
    let (c2, b2) = ir
        .fixed_cell(
            top,
            buf,
            "u0/z[3]$pin",
            &[(pin(buf, "A"), b1[0])],
            &[pin(buf, "X")],
            None,
        )
        .unwrap();
    ir.add_pin_cell(c2, 1, "z", Some(3), true);
    // A boundary buffer whose input is the constant 0.
    let (c3, _) = ir
        .fixed_cell(
            top,
            buf,
            "u0/k$pin",
            &[(pin(buf, "A"), Lit::FALSE)],
            &[pin(buf, "X")],
            None,
        )
        .unwrap();
    ir.add_pin_cell(c3, 1, "k", None, true);
    let (_, inst) = ir.inst(top, leaf, "u_leaf", &[clk]).unwrap();
    ir.add_output(top, "k", 0, Lit::TRUE).unwrap();
    ir.add_output(top, "n", 0, a1.not()).unwrap();
    ir.add_output(top, "o", 0, b2[0]).unwrap();
    ir.add_output(top, "p", 0, inst[0]).unwrap();
    let leaf_x = Lit::from_raw(ir.port_info(ir.ports_of(leaf)[0]).driver);
    Fix {
        ir,
        top,
        clk,
        vec1,
        ha_sum: ha_out[0],
        ha_cout: ha_out[1],
        buf_in: ha_out[0],
        buf_out: b1[0],
        leaf_x,
        leaf_y: inst[0],
    }
}

fn index(f: &Fix) -> BitObjects {
    BitObjects::new(&f.ir, f.top, libs(), Some(1)).unwrap()
}

fn find(ix: &BitObjects, kind: QueryKind, pattern: &str) -> Vec<ObjRef> {
    let mut budget = 10_000;
    ix.find(kind, &Pattern::parse(pattern), &mut budget)
        .unwrap()
}

fn one(ix: &BitObjects, kind: QueryKind, pattern: &str) -> ObjRef {
    let hits = find(ix, kind, pattern);
    assert_eq!(hits.len(), 1, "{pattern}: {hits:?}");
    hits[0]
}

#[test]
fn a_port_has_the_name_the_mapper_writes_for_it() {
    let f = fix();
    let ix = index(&f);
    // A scalar is `clk`; a vector of one bit is `v[0]` and also `v`; every bit of a vector is
    // found by the name of the vector.
    let clk = one(&ix, QueryKind::Port, "clk");
    assert_eq!(ix.name(clk), "clk");
    assert_eq!(find(&ix, QueryKind::Port, "clk[0]").len(), 0);
    let v = one(&ix, QueryKind::Port, "v[0]");
    assert_eq!(one(&ix, QueryKind::Port, "v"), v);
    assert_eq!(ix.name(v), "v[0]");
    assert_eq!(ix.all_names(v), ["v[0]", "v"]);
    assert_eq!(find(&ix, QueryKind::Port, "a").len(), 2);
    assert_eq!(find(&ix, QueryKind::Port, "a[1]").len(), 1);
    // The root of a port is its input node; an output port stands for its driver.
    assert_eq!(ix.root(clk), Some(f.clk));
    assert_eq!(ix.root(v), Some(f.vec1));
    let ObjRef::Port(p) = clk else { panic!() };
    assert_eq!(ix.port_kind(p), Some(PinKind::InPort));
    let o = one(&ix, QueryKind::Port, "o");
    let ObjRef::Port(po) = o else { panic!() };
    assert_eq!(ix.port_kind(po), Some(PinKind::OutPort));
    // An output port stands for no node: a clock on it reaches no register. A port tied to a
    // constant, and a port that reads a complemented signal, have none either.
    assert_eq!(ix.root(o), None);
    assert_eq!(ix.root(one(&ix, QueryKind::Port, "k")), None);
    assert_eq!(ix.root(one(&ix, QueryKind::Port, "n")), None);
}

#[test]
fn an_output_pin_of_a_fixed_cell_is_its_own_node_and_no_other_pin_is_an_object() {
    let f = fix();
    let ix = index(&f);
    let sum = one(&ix, QueryKind::Pin, "u_ha/SUM");
    let cout = one(&ix, QueryKind::Pin, "u_ha/COUT");
    assert_eq!(ix.root(sum), Some(f.ha_sum));
    assert_eq!(ix.root(cout), Some(f.ha_cout));
    assert_ne!(ix.root(sum), ix.root(cout));
    assert_eq!(
        ix.root(sum).map(|l| f.ir.node_kind(l.node())),
        Some(NodeKind::CellOut)
    );
    // An input pin does not exist before the mapping.
    assert_eq!(find(&ix, QueryKind::Pin, "u_ha/A").len(), 0);
    // The cell is an object of its own, with its library cell.
    let ObjRef::Cell(c) = one(&ix, QueryKind::Cell, "u_ha") else {
        panic!()
    };
    assert_eq!(ix.lib_cell(c), Some(cell("ha_1")));
    assert_eq!(ix.root(ObjRef::Cell(c)), None);
    assert_eq!(find(&ix, QueryKind::Cell, "u0/*").len(), 3);
}

#[test]
fn a_boundary_buffer_is_found_by_its_cell_pin_and_by_its_scope_pin() {
    let f = fix();
    let ix = index(&f);
    let by_cell = one(&ix, QueryKind::Pin, "u0/y$pin/X");
    assert_eq!(one(&ix, QueryKind::Pin, "u0/y"), by_cell);
    assert_eq!(ix.all_names(by_cell), ["u0/y$pin/X", "u0/y"]);
    // A vector bit keeps its bit in the pin of the scope.
    let z = one(&ix, QueryKind::Pin, "u0/z[3]");
    assert_eq!(one(&ix, QueryKind::Pin, "u0/z[3]$pin/X"), z);
    assert_eq!(find(&ix, QueryKind::Pin, "u0/z").len(), 0);
    let ObjRef::Pin(out) = by_cell else { panic!() };
    assert_eq!(ix.root(by_cell), Some(f.buf_out));
    assert_eq!(ix.boundary_input_net(out), Some(Some(f.buf_in.raw())));
    assert_eq!(ix.boundary_output_net(out), Some(f.buf_out.raw()));
    // A pin that is no boundary buffer says nothing.
    let ObjRef::Pin(sum) = one(&ix, QueryKind::Pin, "u_ha/SUM") else {
        panic!()
    };
    assert_eq!(ix.boundary_input_net(sum), None);
    assert_eq!(ix.boundary_output_net(sum), None);
    assert!(!ix.pins_chosen_before(0));
    assert!(ix.pins_chosen_before(1));
}

#[test]
fn a_pin_of_a_kept_block_is_a_hierarchy_pin_with_its_far_side() {
    let f = fix();
    let ix = index(&f);
    let mut budget = 10_000;
    let all = ix
        .hier_pins(&Pattern::parse("u_leaf/*"), &mut budget)
        .unwrap();
    assert_eq!(
        all.iter()
            .map(|h| (h.name.as_str(), h.dir))
            .collect::<Vec<_>>(),
        [("u_leaf/x", HierDir::Input), ("u_leaf/y", HierDir::Output)]
    );
    let (x, y) = (&all[0], &all[1]);
    // An input pin leads into the block: the input node of the callee. An output pin leads out:
    // the output node of the instance in the parent.
    assert_eq!(ix.hier_root(x), Some(f.leaf_x));
    assert_ne!(f.ir.node_module(f.leaf_x.node()), Some(f.top));
    assert_eq!(ix.hier_root(y), Some(f.leaf_y));
    assert_eq!(f.ir.node_kind(f.leaf_y.node()), NodeKind::InstOut);
    assert_eq!(x.net, f.clk.raw());
    let far = ix.hier_far(x).unwrap();
    assert_eq!(far.pins, [SrcPin(x.pin)]);
    assert_eq!(ix.root(ObjRef::Pin(far.pins[0])), Some(f.leaf_x));
    // The far side is no object of the name tables.
    assert_eq!(find(&ix, QueryKind::Pin, "u_leaf/x").len(), 0);
    assert_eq!(ix.roots(&[], &all), {
        let mut v = vec![f.leaf_x.node(), f.leaf_y.node()];
        v.sort_unstable();
        v
    });
    assert!(
        ix.hier_far(&sc_timing::source::HierPin {
            name: "bad".into(),
            net: 0,
            pin: u32::MAX,
            record: u32::MAX,
            dir: HierDir::Input,
        })
        .is_err()
    );
}

#[test]
fn the_lookup_budget_is_spent_by_the_scan() {
    let f = fix();
    let ix = index(&f);
    let mut budget = 1;
    let e = ix
        .find(QueryKind::Port, &Pattern::parse("*"), &mut budget)
        .unwrap_err();
    assert_eq!(e.code().as_str(), "TIM0107");
    let mut budget = 0;
    let e = ix
        .hier_pins(&Pattern::parse("u_leaf/x"), &mut budget)
        .unwrap_err();
    assert_eq!(e.code().as_str(), "TIM0107");
    assert_eq!(
        ix.find(QueryKind::Net, &Pattern::parse("*"), &mut 10)
            .unwrap()
            .len(),
        0
    );
}

/// Many ports, cells and instances, so that the build has several chunks.
fn wide() -> (BitIr, BModuleId) {
    let mut ir = BitIr::new();
    let leaf = ir.add_module("leaf");
    let lx = ir.add_input(leaf, "x", 0).unwrap();
    ir.add_output(leaf, "y", 0, lx).unwrap();
    let top = ir.add_module("top");
    let mut last = ir.add_input(top, "i", 0).unwrap();
    for k in 1..300 {
        last = ir.add_input(top, "i", k).unwrap();
    }
    let buf = cell("buf_1");
    let mut prev = last;
    for k in 0..700 {
        let (_, o) = ir
            .fixed_cell(
                top,
                buf,
                &format!("b{k}"),
                &[(pin(buf, "A"), prev)],
                &[pin(buf, "X")],
                None,
            )
            .unwrap();
        prev = o[0];
        let (_, inst) = ir.inst(top, leaf, &format!("l{k}"), &[prev]).unwrap();
        prev = inst[0];
    }
    ir.add_output(top, "o", 0, prev).unwrap();
    (ir, top)
}

#[test]
fn the_index_is_the_same_at_any_thread_count() {
    let (ir, top) = wide();
    let build = || BitObjects::new(&ir, top, libs(), None).unwrap();
    let one = craft_kernel::run_at(1, build).unwrap();
    assert!(one.len() > 1500, "{}", one.len());
    let want = format!("{one:?}");
    for threads in [2, 8, 16] {
        let n = craft_kernel::run_at(threads, build).unwrap();
        assert!(want == format!("{n:?}"), "{threads} threads");
    }
}

// ---- through the lookup of the timer ----------------------------------------------------------

use craft_db::constraints::Constraints;
use sc_timing::cons::{ClockSources, IssueKind, clock_sources, lookup_budget};
use sc_timing::delay::PackedLib;

fn packed() -> &'static PackedLib {
    static P: std::sync::OnceLock<PackedLib> = std::sync::OnceLock::new();
    P.get_or_init(|| PackedLib::build(libs()).unwrap().0)
}

/// The constraints of the files, as `Txn::add_constraints` stores them.
fn cons_of(files: &[&str]) -> Constraints {
    let mut c = Constraints::default();
    for (i, text) in files.iter().enumerate() {
        let name = format!("f{i}.sdc");
        let text = format!("set_units -time ps -capacitance fF\n{text}");
        let (cmds, _) = sc_io::sdc::read(text.as_bytes(), &name).unwrap();
        c.files.push(name);
        c.file_modes.push("default".to_owned());
        for mut k in cmds {
            k.file = u32::try_from(i).unwrap();
            c.cmds.push(k);
        }
    }
    c
}

fn sources(ix: &BitObjects, files: &[&str]) -> ClockSources {
    clock_sources(
        &cons_of(files),
        ix,
        ix,
        None,
        packed(),
        Some(libs()),
        lookup_budget(1000),
    )
}

const CLK: &str = "create_clock -name clk -period 10 [get_ports clk]\n";

#[test]
fn a_clock_on_a_kept_block_pin_is_its_far_side_through_the_lookup() {
    let f = fix();
    let ix = index(&f);
    for (pin, want) in [("u_leaf/x", f.leaf_x), ("u_leaf/y", f.leaf_y)] {
        let r = sources(
            &ix,
            &[&format!(
                "{CLK}create_clock -name h -period 5 [get_pins {pin}]\n"
            )],
        );
        assert!(r.issues.is_empty(), "{pin}: {:?}", r.issues);
        let h = r.defs.iter().find(|d| d.name == "h").unwrap();
        assert_eq!(h.objects.len(), 1, "{pin}: {:?}", h.objects);
        assert_eq!(ix.root(h.objects[0]), Some(want), "{pin}");
    }
}

#[test]
fn a_clock_on_a_port_pin_or_a_black_box_pin_is_its_own_node() {
    let f = fix();
    let ix = index(&f);
    let r = sources(
        &ix,
        &[&format!(
            "{CLK}create_generated_clock -name g -source [get_ports clk] -divide_by 1 \
             [get_pins u0/y]\ncreate_clock -name s -period 4 [get_pins u_ha/SUM]\n\
             create_clock -name o -period 4 [get_ports o]\n"
        )],
    );
    assert!(r.issues.is_empty(), "{:?}", r.issues);
    let roots = |name: &str| {
        let d = r.defs.iter().find(|d| d.name == name).unwrap();
        d.objects.iter().map(|&o| ix.root(o)).collect::<Vec<_>>()
    };
    assert_eq!(roots("clk"), [Some(f.clk)]);
    assert_eq!(roots("g"), [Some(f.buf_out)]);
    assert_eq!(roots("s"), [Some(f.ha_sum)]);
    // A clock on an output port has no root.
    assert_eq!(roots("o"), [None]);
}

#[test]
fn a_kept_buffer_that_a_constant_drives_is_the_constant_pin_issue() {
    let f = fix();
    let ix = index(&f);
    let r = sources(
        &ix,
        &[&format!(
            "{CLK}create_generated_clock -name g -source [get_ports clk] -divide_by 1 \
             [get_pins u0/k]\n"
        )],
    );
    assert!(r.defs.iter().all(|d| d.name != "g"), "{:?}", r.defs);
    assert_eq!(r.issues.len(), 1, "{:?}", r.issues);
    assert_eq!(r.issues[0].kind, IssueKind::ConstantPin);
    assert_eq!(r.issues[0].diag.code().as_str(), "TIM0242");
}

#[test]
fn a_pin_of_a_dissolved_scope_is_a_late_file_or_not_kept_not_an_empty_query() {
    let f = fix();
    let named = "create_clock -name d -period 4 [get_pins u0/g/clk]\n";
    // The scope `u0/g` is dissolved and no buffer keeps its pin. The constraint file with index 1
    // was stored after the stage `lower` chose the pins when it saw one file: late.
    let ix = index(&f);
    let late = sources(&ix, &[CLK, named]);
    assert_eq!(late.issues.len(), 1, "{:?}", late.issues);
    assert_eq!(late.issues[0].kind, IssueKind::LateFile);
    assert_eq!(late.issues[0].diag.code().as_str(), "TIM0243");
    // Seen by the stage (two files): the pin is not kept (`TIM0241`).
    let ix2 = BitObjects::new(&f.ir, f.top, libs(), Some(2)).unwrap();
    let r = sources(&ix2, &[CLK, named]);
    assert_eq!(r.issues.len(), 1, "{:?}", r.issues);
    assert_eq!(r.issues[0].diag.code().as_str(), "TIM0241");
    // A scope the top does not have, or a scope that is a kept block, is an empty query.
    for text in [
        "create_clock -name e -period 4 [get_pins nowhere/clk]\n",
        "create_clock -name e -period 4 [get_pins u_leaf/nothing]\n",
    ] {
        let r = sources(&ix, &[CLK, text]);
        assert_eq!(r.issues.len(), 1, "{text}: {:?}", r.issues);
        assert_eq!(r.issues[0].kind, IssueKind::Empty, "{text}");
    }
}

#[test]
fn a_pin_cell_the_scope_tree_does_not_agree_with_is_syn1021_not_a_dropped_pin() {
    let build = |scope: u32, cell_name: &str| {
        let mut ir = BitIr::new();
        let top = ir.add_module("top");
        ir.set_module_scopes(top, 2).unwrap();
        ir.set_scope_tree(top, &[u32::MAX, 0], &["", "u0"]).unwrap();
        let a = ir.add_input(top, "a", 0).unwrap();
        let buf = cell("buf_1");
        let (c, _) = ir
            .fixed_cell(
                top,
                buf,
                cell_name,
                &[(pin(buf, "A"), a)],
                &[pin(buf, "X")],
                None,
            )
            .unwrap();
        ir.add_pin_cell(c, scope, "y", None, true);
        BitObjects::new(&ir, top, libs(), None)
    };
    assert!(build(1, "u0/y$pin").is_ok());
    // A scope the tree does not have.
    let e = build(5, "u0/y$pin").unwrap_err();
    assert_eq!(e.code().as_str(), "SYN1021");
    assert!(e.message.contains("names scope 5"), "{}", e.message);
    // A cell that is not the one the scope, port and bit name.
    let e = build(1, "u0/other$pin").unwrap_err();
    assert_eq!(e.code().as_str(), "SYN1021");
    assert!(
        e.message
            .contains("u0/other$pin is not the cell y$pin of scope \"u0\""),
        "{}",
        e.message
    );
}

// ---- the roots of the constraints for the clock gating -----------------------------------------

use sc_synth::{ClockGateFault, roots_of_design};

fn roots_of(
    f: &Fix,
    files: &[&str],
    fault: Option<ClockGateFault>,
) -> Result<sc_synth::ConstraintRoots, craft_api::diag::Diagnostic> {
    roots_of_design(
        &f.ir,
        &cons_of(files),
        libs(),
        Some(1),
        &craft_kernel::Job::default(),
        fault,
    )
}

#[test]
fn a_clock_source_the_index_cannot_resolve_is_a_note_with_its_name() {
    let f = fix();
    // File 0 is read before the pins were chosen, file 1 after.
    let r = roots_of(
        &f,
        &[
            &format!(
                "{CLK}create_clock -name a -period 4 [get_pins nope/Y]\n\
                 create_clock -name b -period 4 [get_pins u_ha/A]\n\
                 create_clock -name c -period 4 [get_cells u_ha]\n\
                 create_clock -name d -period 4 [get_pins -of_objects [get_cells u_ha]]\n\
                 set_clock_sense -stop_propagation -clocks clk [get_pins u_ha/SUM]\n\
                 create_clock -name f -period 4 [get_pins u0/early]\n"
            ),
            "create_clock -name e -period 4 [get_pins u0/nope]\n",
        ],
        None,
    )
    .unwrap();
    let by_code = |c: &str| -> Vec<String> {
        r.notes
            .iter()
            .filter(|d| d.code().as_str() == c)
            .map(|d| d.message.clone())
            .collect()
    };
    let one = |c: &str, name: &str| {
        let m = by_code(c);
        assert_eq!(m.len(), 1, "{c}: {:?}", r.notes);
        assert!(m[0].contains(name), "{c}: {}", m[0]);
        assert!(m[0].contains("mode `default`"), "{c}: {}", m[0]);
        assert!(m[0].contains("f0.sdc@") || c == "SYN1236", "{c}: {}", m[0]);
    };
    one("SYN1232", "nope/Y");
    one("SYN1233", "-of_objects");
    one("SYN1235", "u_ha/A");
    one("SYN1236", "u0/nope");
    one("SYN1237", "f0.sdc@");
    // A pin of a dissolved scope in a file that came before the pins were chosen: the timer's
    // own code and message are in the note and its payload.
    one("SYN1238", "TIM0241");
    let lookup = r
        .notes
        .iter()
        .find(|d| d.code().as_str() == "SYN1238")
        .map(|d| d.payload["lookup"][0]["code"].clone());
    assert_eq!(lookup, Some(serde_json::json!("TIM0241")));
    // The cell is no clock source of any kind: its own note.
    assert_eq!(by_code("SYN1234").len(), 1, "{:?}", r.notes);
    // Only `clk` gives a root.
    assert_eq!(r.roots, [f.clk.node()]);
}

#[test]
fn the_roots_are_the_same_at_one_eight_and_sixteen_threads() {
    let f = fix();
    let files = [&format!(
        "{CLK}create_clock -name s -period 4 [get_pins u_ha/SUM]\n\
         create_clock -name h -period 5 [get_pins u_leaf/x]\n\
         create_clock -name z -period 4 [get_pins nope/Y]\n"
    )[..]];
    let run = |n: usize| {
        craft_kernel::run_at(n, || {
            let r = roots_of(&f, &files, None).unwrap();
            let notes: Vec<String> = r.notes.iter().map(|d| d.message.clone()).collect();
            (r.roots, notes)
        })
        .unwrap()
    };
    let one = run(1);
    assert!(one.0.len() >= 3, "{:?}", one.0);
    assert_eq!(one, run(8));
    assert_eq!(one, run(16));
}

#[test]
fn the_faults_of_the_resolution_change_the_roots() {
    let f = fix();
    let files = [&format!(
        "{CLK}create_generated_clock -name g -source [get_ports clk] -divide_by 1 [get_pins u0/y]\n\
         create_clock -name s -period 4 [get_pins u_ha/SUM]\n\
         create_clock -name h -period 5 [get_pins u_leaf/x]\n\
         create_clock -name v -period 5 [get_ports {{v[0]}}]\n"
    )[..]];
    let base = roots_of(&f, &files, None).unwrap();
    assert!(base.notes.is_empty(), "{:?}", base.notes);
    for fault in [
        ClockGateFault::GeneratedTargetDropped,
        ClockGateFault::HierRootDriverSide,
        ClockGateFault::PortBitName,
    ] {
        let r = roots_of(&f, &files, Some(fault)).unwrap();
        assert_ne!(r.roots, base.roots, "{fault:?}");
    }
}

#[test]
fn a_lookup_over_its_budget_is_the_timer_error() {
    let f = fix();
    let cons = cons_of(&[&format!(
        "{CLK}create_clock -name s -period 4 [get_pins u_*/SUM]\n"
    )]);
    let packed = packed();
    let e = sc_synth::constraint_roots(
        &sc_synth::RootsIn {
            ir: &f.ir,
            top: f.top,
            libs: libs(),
            packed,
            cons: &cons,
            pin_files: Some(1),
            budget: 0,
        },
        None,
    )
    .unwrap_err();
    assert_eq!(e.code().as_str(), "TIM0107", "{}", e.message);
}

// ---- the cells inside kept blocks ---------------------------------------------------------------

/// `leaf` has a fixed buffer `u_pad` on its input `x` and an instance `u_deep` of `deep`, which has
/// a fixed buffer `u_in`; `top` has two instances `u_a` and `u_b` of `leaf`.
fn blocks() -> (BitIr, BModuleId, Lit, Lit) {
    let mut ir = BitIr::new();
    let buf = cell("buf_1");
    let deep = ir.add_module("deep");
    let dx = ir.add_input(deep, "x", 0).unwrap();
    let (_, din) = ir
        .fixed_cell(
            deep,
            buf,
            "u_in",
            &[(pin(buf, "A"), dx)],
            &[pin(buf, "X")],
            None,
        )
        .unwrap();
    ir.add_output(deep, "y", 0, din[0]).unwrap();
    let leaf = ir.add_module("leaf");
    let x = ir.add_input(leaf, "x", 0).unwrap();
    let (_, pad) = ir
        .fixed_cell(
            leaf,
            buf,
            "u_pad",
            &[(pin(buf, "A"), x)],
            &[pin(buf, "X")],
            None,
        )
        .unwrap();
    let (_, d) = ir.inst(leaf, deep, "u_deep", &[pad[0]]).unwrap();
    ir.add_output(leaf, "y", 0, d[0]).unwrap();
    let top = ir.add_module("top");
    let clk = ir.add_input(top, "clk", 0).unwrap();
    let (_, a) = ir.inst(top, leaf, "u_a", &[clk]).unwrap();
    let (_, b) = ir.inst(top, leaf, "u_b", &[a[0]]).unwrap();
    ir.add_output(top, "o", 0, b[0]).unwrap();
    (ir, top, pad[0], din[0])
}

#[test]
fn a_cell_inside_a_kept_block_is_an_object_at_every_occurrence() {
    let (ir, top, pad, deep_in) = blocks();
    let ix = BitObjects::new(&ir, top, libs(), None).unwrap();
    let one = |p: &str| {
        let hits = find(&ix, QueryKind::Pin, p);
        assert_eq!(hits.len(), 1, "{p}");
        ix.root(hits[0])
    };
    // The node of the definition, whichever occurrence names it.
    assert_eq!(one("u_a/u_pad/X"), Some(pad));
    assert_eq!(one("u_b/u_pad/X"), Some(pad));
    assert_eq!(one("u_a/u_deep/u_in/X"), Some(deep_in));
    assert_eq!(one("u_b/u_deep/u_in/X"), Some(deep_in));
    assert_eq!(find(&ix, QueryKind::Cell, "u_a/u_pad").len(), 1);
    // The input pin of the cell and the pin of a cell that is not there are no objects.
    assert_eq!(find(&ix, QueryKind::Pin, "u_a/u_pad/A").len(), 0);
    assert_eq!(find(&ix, QueryKind::Pin, "u_c/u_pad/X").len(), 0);
    // Without the cells of the blocks (the fault) the pins are not found.
    let faulty =
        BitObjects::new_faulty(&ir, top, libs(), None, Some(IndexTestSwitch::NoBlockCells))
            .unwrap();
    assert_eq!(find(&faulty, QueryKind::Pin, "u_a/u_pad/X").len(), 0);
}

#[test]
fn a_file_of_a_mode_is_late_by_its_index_among_all_stored_files() {
    use sc_timing::source::ObjectIndex as _;
    let f = fix();
    let ix = BitObjects::new(&f.ir, f.top, libs(), Some(2)).unwrap();
    // Without a file map the index of the file is the stored one.
    assert!(!ix.pins_chosen_before(1));
    assert!(ix.pins_chosen_before(2));
    // The second mode has one file, the stored file 3: late, though its own index is 0.
    ix.use_files(vec![3]);
    assert!(ix.pins_chosen_before(0));
    ix.use_files(vec![0]);
    assert!(!ix.pins_chosen_before(0));
}

#[test]
fn a_file_of_another_mode_is_late_by_its_stored_index() {
    let f = fix();
    // Two modes with one file each: the file of `m2` is the stored file 1, late for
    // `Some(1)`, though it is the first file of its mode.
    let mut c = cons_of(&[
        "create_clock -name a -period 4 [get_pins u0/nope]\n",
        "create_clock -name b -period 4 [get_pins u0/nope]\n",
    ]);
    c.file_modes[1] = "m2".to_owned();
    let r = roots_of_design(
        &f.ir,
        &c,
        libs(),
        Some(1),
        &craft_kernel::Job::default(),
        None,
    )
    .unwrap();
    let codes: Vec<(String, bool)> = r
        .notes
        .iter()
        .map(|d| {
            (
                d.code().as_str().to_owned(),
                d.message.contains("mode `m2`"),
            )
        })
        .collect();
    // `default` has the stored file 0, before the pins were chosen: the timer's `TIM0241`;
    // `m2` has the stored file 1: late, `SYN1236`.
    assert_eq!(
        codes,
        [("SYN1238".to_owned(), false), ("SYN1236".to_owned(), true)]
    );
}
