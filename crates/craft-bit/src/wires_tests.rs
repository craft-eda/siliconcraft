//! Tests of the wires: the builder, the verifier rules, the text form, the checkpoint and the
//! flat copy.
#![allow(
    clippy::many_single_char_names,
    reason = "literals and ids read best as a, b, c, m, n"
)]

use std::sync::Arc;

use craft_api::fact::FactSet;
use craft_core::id::LibCellId;
use craft_db::checkpoint::{CheckpointHash, read_owned, write};
use craft_db::{Db, SectionRegistry};

use crate::flat::{FlatError, FlatRefusal, inline_all};
use crate::text::{parse, print};
use crate::*;

const LIB: u32 = 7;

struct Model {
    ir: BitIr,
    top: BModuleId,
    mid: BModuleId,
    pad: CellId,
    drv: CellId,
    adc: CellId,
    inst: BInstId,
    drive_node: NodeId,
}

/// `mid` has the inout `p` and a pad cell `c` (the inout master pin 1). `top` has the input `a`,
/// the inout `io`, an instance `m` of `mid`, a pad cell `u_pad` (inout master pin 1), a driver
/// cell `u_drv` (output master pin 2) and a load cell `u_adc` (input master pin 3). One wire
/// joins `io`, the pin of `m`, the pin of `u_pad`, the driver and the load; `mid` has one wire.
fn model() -> Model {
    let mut ir = BitIr::new();
    let mid = ir.add_module("mid");
    let p = ir.add_inout(mid, "p", 0).unwrap();
    let (c, _) = ir
        .fixed_cell(mid, LibCellId::new(LIB), "c", &[(0, Lit::FALSE)], &[], None)
        .unwrap();
    ir.add_wire(
        mid,
        "p",
        &[WireMember::Port(p), WireMember::CellPin { cell: c, pin: 1 }],
    )
    .unwrap();
    let top = ir.add_module("top");
    let a = ir.add_input(top, "a", 0).unwrap();
    let io = ir.add_inout(top, "io", 0).unwrap();
    let (inst, _) = ir.inst(top, mid, "m", &[]).unwrap();
    let (pad, _) = ir
        .fixed_cell(top, LibCellId::new(LIB), "u_pad", &[(0, a)], &[], None)
        .unwrap();
    let (drv, outs) = ir
        .fixed_cell(top, LibCellId::new(LIB), "u_drv", &[(0, a)], &[2], None)
        .unwrap();
    let (adc, _) = ir
        .fixed_cell(
            top,
            LibCellId::new(LIB),
            "u_adc",
            &[(3, Lit::FALSE)],
            &[],
            None,
        )
        .unwrap();
    let drive_node = outs[0].node();
    ir.add_wire(
        top,
        "io",
        &[
            WireMember::Port(io),
            WireMember::InstPin {
                inst,
                port: ir.inouts_of(mid)[0],
            },
            WireMember::CellPin { cell: pad, pin: 1 },
            WireMember::Drive(drive_node),
            WireMember::Load {
                cell: adc,
                input: 0,
            },
        ],
    )
    .unwrap();
    Model {
        ir,
        top,
        mid,
        pad,
        drv,
        adc,
        inst,
        drive_node,
    }
}

fn faults(ir: &BitIr) -> Vec<(String, String)> {
    verify(ir, &craft_db::DpRegionTable::default())
        .diags
        .into_iter()
        .map(|d| (d.code().as_str().to_owned(), d.message))
        .collect()
}

#[test]
fn an_inout_is_no_input_or_output_and_the_model_verifies() {
    let m = model();
    assert_eq!(faults(&m.ir), Vec::<(String, String)>::new());
    // The inout port is in the rows of its module, not among its ports.
    assert_eq!(m.ir.inouts_of(m.top).len(), 1);
    assert_eq!(m.ir.ports_of(m.top).len(), 1);
    assert_eq!(m.ir.ports_of(m.mid).len(), 0);
    // `mid` has no input: its instance has no operand.
    assert_eq!(m.ir.inst_inputs(m.inst).len(), 0);
    let wires = m.ir.wires_of(m.top);
    assert_eq!(wires.len(), 1);
    assert_eq!(wires[0].name, "io");
    assert_eq!(wires[0].members.len(), 5);
    // A bit of an inout name goes up like the bits of the other ports.
    let mut ir = m.ir.clone();
    let e = ir.add_inout(m.top, "io", 0).unwrap_err();
    assert_eq!(e.code().as_str(), "BIT0104");
}

#[test]
fn the_builder_names_a_member_that_is_not_there_and_refuses_to_kill_a_member() {
    let m = model();
    let mut ir = m.ir.clone();
    let e = ir
        .add_wire(
            m.top,
            "bad",
            &[WireMember::CellPin {
                cell: m.pad,
                pin: 0,
            }],
        )
        .unwrap_err();
    assert_eq!(e.code().as_str(), "BIT0116");
    assert!(
        e.message.contains("is an input or output pin"),
        "{}",
        e.message
    );
    let e = ir
        .add_wire(
            m.top,
            "bad",
            &[WireMember::Load {
                cell: m.adc,
                input: 5,
            }],
        )
        .unwrap_err();
    assert_eq!(e.code().as_str(), "BIT0116");
    assert!(e.message.contains("has no input 5"), "{}", e.message);
    // Removing a cell or an instance that a wire names is refused, not done silently.
    for (name, e) in [
        ("cell", ir.kill_cell(m.pad).unwrap_err()),
        ("driver cell", ir.kill_cell(m.drv).unwrap_err()),
        ("instance", ir.kill_inst(m.inst).unwrap_err()),
    ] {
        assert_eq!(e.code().as_str(), "BIT0006", "{name}");
        assert!(
            e.message.contains("member of the wire \"io\""),
            "{name}: {}",
            e.message
        );
    }
    assert_eq!(faults(&ir), Vec::<(String, String)>::new());
}

fn only(ir: &BitIr) -> (String, String) {
    let f = faults(ir);
    assert_eq!(f.len(), 1, "{f:?}");
    f.into_iter().next().unwrap()
}

#[test]
fn logic_that_reads_a_driver_is_bit0117() {
    let mut m = model();
    m.ir.add_output(m.top, "y", 0, Lit::new(m.drive_node, false))
        .unwrap();
    let (code, msg) = only(&m.ir);
    assert_eq!(code, "BIT0117");
    assert!(
        msg.contains("drives the wire \"io\"")
            && msg.contains("a bit is in the graph or on a wire"),
        "{msg}"
    );
}

#[test]
fn a_second_driver_is_bit0118() {
    let mut m = model();
    let (_, outs) =
        m.ir.fixed_cell(
            m.top,
            LibCellId::new(LIB),
            "u_drv2",
            &[(0, Lit::FALSE)],
            &[2],
            None,
        )
        .unwrap();
    let io = m.ir.inouts_of(m.top)[0];
    m.ir.add_wire(
        m.top,
        "two",
        &[
            WireMember::Drive(outs[0].node()),
            WireMember::Drive(m.drive_node),
        ],
    )
    .unwrap();
    let _ = io;
    let f = faults(&m.ir);
    let codes: Vec<&str> = f.iter().map(|x| x.0.as_str()).collect();
    assert!(codes.contains(&"BIT0118"), "{f:?}");
    let msg = &f.iter().find(|x| x.0 == "BIT0118").unwrap().1;
    assert!(msg.starts_with("the wire \"two\" has 2 drivers"), "{msg}");
}

#[test]
fn an_inout_bit_on_no_wire_is_bit0119() {
    let mut m = model();
    m.ir.add_inout(m.top, "lonely", 3).unwrap();
    let (code, msg) = only(&m.ir);
    assert_eq!(code, "BIT0119");
    assert!(msg.contains("is on no wire"), "{msg}");
}

#[test]
fn a_member_on_two_wires_is_bit0120() {
    let mut m = model();
    let io = m.ir.inouts_of(m.top)[0];
    m.ir.add_wire(m.top, "again", &[WireMember::Port(io)])
        .unwrap();
    let (code, msg) = only(&m.ir);
    assert_eq!(code, "BIT0120");
    assert!(
        msg.contains("the wire \"again\" is already on the wire \"io\""),
        "{msg}"
    );
}

#[test]
fn a_load_that_reads_the_graph_is_bit0121() {
    let mut m = model();
    let a = m.ir.nodes_of(m.top)[0];
    // The load input holds a node of the graph.
    let [start, _] = *m.ir.cells.pins.get(m.adc.raw());
    m.ir.cells.pin_lit.set(start, Lit::new(a, false).raw());
    let (code, msg) = only(&m.ir);
    assert_eq!(code, "BIT0121");
    assert!(
        msg.contains("on the wire \"io\" reads literal") && msg.contains("not the constant 0"),
        "{msg}"
    );
}

#[test]
fn a_member_that_is_dead_or_missing_is_bit0116() {
    let mut m = model();
    m.ir.raw_wire(
        m.top,
        "ghost",
        &[WireMember::CellPin {
            cell: CellId::new(NONE),
            pin: 1,
        }],
    );
    let (code, msg) = only(&m.ir);
    assert_eq!(code, "BIT0116");
    assert!(
        msg.contains("wire \"ghost\"") && msg.contains("is not a live fixed cell"),
        "{msg}"
    );
}

fn read(text: &str) -> Result<BitIr, Vec<craft_api::diag::Diagnostic>> {
    let mut db = Db::new();
    let mut t = db.begin();
    parse(text, "t.bit", &mut t)
}

#[test]
fn the_text_form_writes_inouts_and_wires_and_reads_them_back() {
    let m = model();
    let text = print(&m.ir, &Db::new().snapshot().design);
    assert!(
        text.contains(
            "  wire \"io\" port \"io\" 0, instpin \"m\" \"p\" 0, cellpin \"u_pad\" 1, drive %2, load \"u_adc\" 0\n"
        ),
        "{text}"
    );
    assert!(text.contains("  inout \"io\" 0\n"), "{text}");
    let back = read(&text).unwrap_or_else(|d| panic!("{d:#?}\n{text}"));
    assert_eq!(print(&back, &Db::new().snapshot().design), text);
    assert_eq!(back.wires_of(back.modules()[1]).len(), 1);
    // A name that is not there.
    let bad = text.replace("cellpin \"u_pad\" 1", "cellpin \"nope\" 1");
    let e = read(&bad).unwrap_err();
    assert_eq!(e[0].code().as_str(), "BIT0602", "{e:?}");
    assert!(
        e[0].message.contains("has no fixed cell \"nope\""),
        "{}",
        e[0].message
    );
}

fn reg() -> SectionRegistry {
    let mut r = SectionRegistry::core();
    r.register(&BIT).unwrap();
    r
}

#[test]
fn the_checkpoint_round_trips_the_wires_byte_for_byte() {
    let m = model();
    let mut db = Db::new();
    let mut t = db.begin();
    t.set_extension(Arc::new(m.ir.clone())).unwrap();
    let _ = t.commit("bit");
    let dir = tempfile::tempdir().unwrap();
    let a = write(
        &db,
        CheckpointHash::root(b"bit"),
        "t",
        FactSet::new(),
        &dir.path().join("a"),
    )
    .unwrap();
    let (loaded, _) = read_owned(&a.file, &reg()).unwrap();
    let snap = loaded.snapshot();
    let got = snap.design.ext::<BitIr>(&BIT).unwrap();
    assert!(got.content_eq(&m.ir));
    assert_eq!(got.wires_of(m.top), m.ir.wires_of(m.top));
    assert_eq!(got.inouts_of(m.top), m.ir.inouts_of(m.top));
    write(
        &loaded,
        CheckpointHash::root(b"bit"),
        "t",
        FactSet::new(),
        &dir.path().join("b"),
    )
    .unwrap();
    assert_eq!(
        std::fs::read(dir.path().join("a")).unwrap(),
        std::fs::read(dir.path().join("b")).unwrap()
    );
    // A wire that differs is not content equal.
    let mut other = m.ir.clone();
    let lonely = other.add_inout(m.top, "z", 0).unwrap();
    other
        .add_wire(m.top, "z", &[WireMember::Port(lonely)])
        .unwrap();
    assert!(!other.content_eq(&m.ir));
}

/// The name of a master pin: pin 1 is `PAD[0]`, pin 2 `Y[0]`, pin 3 `A[0]`.
fn pin_name(_: LibCellId, pin: u16) -> String {
    match pin {
        1 => "PAD[0]".to_owned(),
        2 => "Y[0]".to_owned(),
        3 => "A[0]".to_owned(),
        _ => format!("pin{pin}"),
    }
}

#[test]
fn the_flat_wires_of_the_tree_merge_through_the_inout_ports_of_a_child() {
    let m = model();
    let want = m.ir.flat_wires(m.top, &pin_name);
    assert_eq!(want.len(), 1);
    assert_eq!(
        want[0],
        vec![
            "io[0]".to_owned(),
            "m.c.PAD[0]".to_owned(),
            "u_adc.A[0]".to_owned(),
            "u_drv.Y[0]".to_owned(),
            "u_pad.PAD[0]".to_owned(),
        ]
    );
}

#[test]
fn the_flat_copy_merges_the_wires_through_the_inout_ports_of_a_child() {
    let m = model();
    let (flat, _) = inline_all(&m.ir, m.top).unwrap();
    assert_eq!(faults(&flat), Vec::<(String, String)>::new());
    let ft = flat.modules()[0];
    assert_eq!(flat.insts_of(ft), []);
    assert_eq!(flat.inouts_of(ft).len(), 1);
    let wires = flat.wires_of(ft);
    assert_eq!(wires.len(), 1);
    // The port, two pins (the pad of the top and the pad of the child), the driver and the load.
    assert_eq!(wires[0].name, "io[0]");
    assert_eq!(wires[0].members.len(), 5, "{:?}", wires[0].members);
    // The flat wires agree with the wires of the tree.
    let want = m.ir.flat_wires(m.top, &pin_name);
    // The flat names of the cells join the path with `/`; the tree names join it with `.`.
    let dotted: Vec<Vec<String>> = flat
        .flat_wires(ft, &pin_name)
        .into_iter()
        .map(|g| g.into_iter().map(|n| n.replace('/', ".")).collect())
        .collect();
    assert_eq!(dotted, want);
    assert_eq!(want.len(), 1);
}

#[test]
fn the_flat_copy_refuses_a_module_instance_that_drives_a_wire() {
    // `mid2` drives its output `y`; the output of its instance is on a wire.
    let mut ir = BitIr::new();
    let mid = ir.add_module("mid2");
    let a = ir.add_input(mid, "a", 0).unwrap();
    ir.add_output(mid, "y", 0, a).unwrap();
    let top = ir.add_module("top");
    let x = ir.add_input(top, "x", 0).unwrap();
    let io = ir.add_inout(top, "io", 0).unwrap();
    let (_, o) = ir.inst(top, mid, "m", &[x]).unwrap();
    ir.add_wire(
        top,
        "io",
        &[WireMember::Port(io), WireMember::Drive(o[0].node())],
    )
    .unwrap();
    assert_eq!(faults(&ir), Vec::<(String, String)>::new());
    let Err(FlatError::Refused(FlatRefusal::Wire, msg)) = inline_all(&ir, top) else {
        panic!("the copy was not refused");
    };
    assert!(
        msg.contains("the instance m of module top drives the wire \"io\""),
        "{msg}"
    );
}

/// The model of `model()` twice and a pad that no wire names, in a top with a second instance
/// of the module: the flat copy of several occurrences of a module with a wire.
fn two_occurrences() -> (BitIr, BModuleId) {
    let mut ir = BitIr::new();
    let leaf = ir.add_module("leaf");
    let p = ir.add_inout(leaf, "p", 0).unwrap();
    let (c, _) = ir
        .fixed_cell(
            leaf,
            LibCellId::new(LIB),
            "c",
            &[(0, Lit::FALSE)],
            &[],
            None,
        )
        .unwrap();
    ir.add_wire(
        leaf,
        "p",
        &[WireMember::Port(p), WireMember::CellPin { cell: c, pin: 1 }],
    )
    .unwrap();
    let top = ir.add_module("top");
    let a = ir.add_inout(top, "a", 0).unwrap();
    let b = ir.add_inout(top, "b", 0).unwrap();
    for (name, port) in [("u0", a), ("u1", b)] {
        let (inst, _) = ir.inst(top, leaf, name, &[]).unwrap();
        let q = ir.inouts_of(leaf)[0];
        ir.add_wire(
            top,
            &format!("w_{name}"),
            &[
                WireMember::Port(port),
                WireMember::InstPin { inst, port: q },
            ],
        )
        .unwrap();
    }
    (ir, top)
}

#[test]
fn the_flat_copy_has_the_same_wires_at_every_thread_count_and_block_size() {
    use crate::flat::{FlatPlan, Serial};
    use crate::flat_par_tests::Threads;
    let (ir, top) = two_occurrences();
    let plan = FlatPlan::new(&ir, top, &Serial).unwrap();
    let design = Db::new().snapshot().design;
    let reference = print(&plan.build(&Serial, None).unwrap(), &design);
    assert!(reference.contains("wire"), "{reference}");
    for threads in [1, 4, 16] {
        for block in [1, 7, 65_536] {
            let got = plan
                .build_blocks(&Threads(threads), None, block)
                .unwrap_or_else(|e| panic!("{e:?}"));
            assert_eq!(
                print(&got, &design),
                reference,
                "{threads} threads, block {block}"
            );
            assert_eq!(faults(&got), Vec::<(String, String)>::new());
        }
    }
    // Two wires, each with the port of the top and the pad of its own occurrence.
    let flat = plan.build(&Serial, None).unwrap();
    let wires = flat.wires_of(flat.modules()[0]);
    assert_eq!(wires.len(), 2);
    assert!(wires.iter().all(|w| w.members.len() == 2));
}

// ----- the cost: an index for each module, not a pass over all wires for each row -----

/// The rows that the per-module queries and the wire lookups visited, and the slots that scans
/// visited, while `f` ran on `ir` (and on the values derived from it, which count into the
/// counters of their source): the work, which does not depend on the load of the host.
fn work<T>(ir: &mut BitIr, f: impl FnOnce(&mut BitIr) -> T) -> (u64, T) {
    ir.set_probes(crate::Probes::counting());
    let out = f(ir);
    let p = ir.probes();
    (p.rows.get() + p.slots.get(), out)
}

/// The flat copy of pads on their own wires costs the wires: at most `PER_BIT` rows for each
/// and at most 2.2 times the work for twice as many (a quadratic pass gives 4 times).
#[test]
fn the_flat_copy_of_many_pad_wires_costs_the_wires_not_their_square() {
    const PER_BIT: u64 = 12;
    let run = |n: u32| {
        let (mut ir, mid, _) = many_pad_wires(n, 0);
        let top = ir.add_module("top");
        let (inst, _) = ir.inst(top, mid, "u", &[]).unwrap();
        let ports = ir.inouts_of(mid);
        for k in 0..n {
            let p = ir.add_inout(top, "io", k).unwrap();
            ir.add_wire(
                top,
                &format!("io[{k}]"),
                &[
                    WireMember::Port(p),
                    WireMember::InstPin {
                        inst,
                        port: ports[k as usize],
                    },
                ],
            )
            .unwrap();
        }
        let (rows, r) = work(&mut ir, |ir| {
            inline_all(ir, top).unwrap_or_else(|e| panic!("{e:?}"))
        });
        let flat = r.0;
        assert_eq!(flat.inouts_of(flat.modules()[0]).len(), n as usize);
        assert_eq!(flat.wires_of(flat.modules()[0]).len(), n as usize);
        rows
    };
    let (small, big) = (run(3_000), run(6_000));
    assert!(small > 0, "the copy counted no work");
    assert!(
        small <= PER_BIT * 3_000 && big <= PER_BIT * 6_000,
        "{small} {big}"
    );
    assert!(
        big * 10 <= small * 22,
        "{small} rows for 3000 wires, {big} for 6000"
    );
}

/// A module with `n` pad cells, each on its own wire with its own inout port, and `n` fixed
/// cells that no wire has.
fn many_pad_wires(n: u32, free: u32) -> (BitIr, BModuleId, Vec<CellId>) {
    many_pads(n, free, true)
}

/// [`many_pad_wires`], with the wires and the inout ports left out when `wired` is false.
fn many_pads(n: u32, free: u32, wired: bool) -> (BitIr, BModuleId, Vec<CellId>) {
    let mut ir = BitIr::new();
    let m = ir.add_module("m");
    for k in 0..n {
        let p = wired.then(|| ir.add_inout(m, "io", k).unwrap());
        let (c, _) = ir
            .fixed_cell(
                m,
                LibCellId::new(LIB),
                &format!("pad{k}"),
                &[(0, Lit::FALSE)],
                &[],
                None,
            )
            .unwrap();
        if let Some(p) = p {
            ir.add_wire(
                m,
                &format!("io[{k}]"),
                &[WireMember::Port(p), WireMember::CellPin { cell: c, pin: 1 }],
            )
            .unwrap();
        }
    }
    let free: Vec<CellId> = (0..free)
        .map(|k| {
            ir.fixed_cell(
                m,
                LibCellId::new(LIB),
                &format!("free{k}"),
                &[(0, Lit::FALSE)],
                &[],
                None,
            )
            .unwrap()
            .0
        })
        .collect();
    (ir, m, free)
}

/// The work of killing 3000 cells of a module that has no wire, next to a module of 40000 cells
/// that are on wires or, when `wired` is false, on none.
fn kill_work(wired: bool) -> u64 {
    let (mut ir, _, _) = many_pads(40_000, 0, wired);
    let f = ir.add_module("f");
    let free: Vec<CellId> = (0..3000)
        .map(|k| {
            ir.fixed_cell(
                f,
                LibCellId::new(LIB),
                &format!("free{k}"),
                &[(0, Lit::FALSE)],
                &[],
                None,
            )
            .unwrap()
            .0
        })
        .collect();
    work(&mut ir, |ir| {
        for c in free {
            ir.kill_cell(c).unwrap();
        }
    })
    .0
}

#[test]
fn killing_cells_that_are_on_no_wire_does_not_look_at_every_wire() {
    // A kill looks up the wire of its cell in the index of the cell's module. Next to 40000
    // wires it must cost the same as next to none: a pass over the wires for each kill visits
    // 40000 rows for each of the 3000 kills.
    let plain = kill_work(false);
    let wired = kill_work(true);
    assert!(plain > 0, "the kills counted no work");
    assert!(wired <= plain + 3000, "{plain} {wired}");
}

#[test]
fn a_cell_on_a_wire_still_cannot_be_killed() {
    let (mut ir, m, _) = many_pad_wires(3, 0);
    let pad = ir
        .cells_of(m)
        .into_iter()
        .find(|c| ir.str(ir.cell_name(*c)) == "pad1")
        .unwrap();
    let e = ir.kill_cell(pad).unwrap_err();
    assert_eq!(e.code().as_str(), "BIT0006", "{e:?}");
}

#[test]
fn the_flat_wires_of_a_deep_hierarchy_reach_the_bottom() {
    // 100 levels, each with the inout `p` joined to the pin of its instance of the next level;
    // the bottom has a pad cell on it.
    let mut ir = BitIr::new();
    let mut below = {
        let m = ir.add_module("m100");
        let p = ir.add_inout(m, "p", 0).unwrap();
        let (c, _) = ir
            .fixed_cell(m, LibCellId::new(LIB), "u", &[(0, Lit::FALSE)], &[], None)
            .unwrap();
        ir.add_wire(
            m,
            "p",
            &[WireMember::Port(p), WireMember::CellPin { cell: c, pin: 1 }],
        )
        .unwrap();
        m
    };
    for k in (0..100).rev() {
        let m = ir.add_module(&format!("m{k}"));
        let p = ir.add_inout(m, "p", 0).unwrap();
        let (inst, _) = ir.inst(m, below, "x", &[]).unwrap();
        let port = ir.inouts_of(below)[0];
        ir.add_wire(
            m,
            "p",
            &[WireMember::Port(p), WireMember::InstPin { inst, port }],
        )
        .unwrap();
        below = m;
    }
    let flat = ir.flat_wires(below, &|_, pin| format!("pin{pin}"));
    assert_eq!(flat.len(), 1, "{flat:?}");
    assert_eq!(flat[0].len(), 2, "{flat:?}");
    assert!(flat[0].iter().any(|l| l.ends_with("x.u.pin1")), "{flat:?}");
}

#[test]
fn a_body_built_apart_does_not_check_the_port_of_a_kept_instance_pin() {
    // `pad` keeps its `inout` port in the row 2; the port in the row 4 is the `inout` port of
    // `top`. In a part of a flat copy the callee is not in the part, so the row is the one of
    // the Bit IR that the part is spliced into and only the verifier can tell.
    let mut ir = BitIr::new();
    let pad = ir.add_module("pad");
    ir.add_input(pad, "a", 0).unwrap();
    ir.add_input(pad, "b", 0).unwrap();
    let pad_io = ir.add_inout(pad, "io", 0).unwrap();
    let top = ir.add_module("top");
    ir.add_input(top, "a", 0).unwrap();
    let top_io = ir.add_inout(top, "io", 0).unwrap();
    let (inst, _) = ir.inst(top, pad, "p", &[Lit::FALSE, Lit::FALSE]).unwrap();
    let wrong = [
        WireMember::Port(top_io),
        WireMember::InstPin { inst, port: top_io },
    ];
    let e = ir.add_wire(top, "io", &wrong).unwrap_err();
    assert_eq!(e.code().as_str(), "BIT0116");
    assert!(
        e.message.contains("is not an inout port of the callee"),
        "{}",
        e.message
    );
    // The right port passes both ways; the part builder skips only that check.
    let right = [
        WireMember::Port(top_io),
        WireMember::InstPin { inst, port: pad_io },
    ];
    ir.add_wire(top, "io", &right).unwrap();
    ir.add_wire_apart(top, "io2", &wrong).unwrap();
    // The other references are still checked.
    let e = ir
        .add_wire_apart(
            top,
            "bad",
            &[WireMember::InstPin {
                inst: BInstId::new(99),
                port: pad_io,
            }],
        )
        .unwrap_err();
    assert_eq!(e.code().as_str(), "BIT0116");
}
