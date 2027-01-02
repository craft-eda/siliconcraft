//! The edits of `sc-opt` on mapped designs: the import reads a new buffer as logic and
//! `synth.check` (`check_golden`) still passes after a buffer is inserted, also across a
//! module boundary (needs `SC_SKY130_HD`, the fake slang and the fake `abc`).
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::many_single_char_names,
    reason = "test code"
)]

use craft_api::diag::Diagnostic;
use craft_core::id::{ModuleId, NetId};
use craft_core::names::NameLookup;
use craft_db::{Design, LibSet, MasterRef};
use craft_kernel::Ctx;
use sc_opt::{
    BufferPlan, Entry, Hier, Link, Names, NetRef, NewBuffer, PinMove, SegError, Segments,
    buffer_pins, usable_buffers, verify,
};
use sc_synth::DontUse;
use serde_json::json;

use super::synth_check::{call, ctx, flow_of, registry, rig};

fn libs_of(c: &Ctx) -> LibSet {
    (**c.db.snapshot().design.libs.as_ref().unwrap()).clone()
}

/// The nets of `d` in ID order whose flat net has the shape `want` asks for.
fn find_net(d: &Design, libs: &LibSet, want: impl Fn(&Segments) -> bool) -> (NetId, Segments) {
    let hier = Hier::new(d, libs).unwrap();
    (0..d.nets.len())
        .map(NetId::new)
        .filter(|n| d.nets.is_alive(*n) && d.nets.constant_of(*n).is_none())
        .find_map(|n| match hier.segments(n) {
            Ok(s) if want(&s) => Some((n, s)),
            Ok(_) | Err(SegError::NoDriver(_) | SegError::MultiDriver(_)) => None,
            Err(e) => panic!("{e:?}"),
        })
        .expect("a net of the wanted shape")
}

/// What the edit does: `Down` puts a buffer in the root segment and moves its sinks and child
/// pins; `Up` puts the buffer between the driver and the port net of a driver in a child.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Shape {
    Down,
    Up,
}

/// Edits the design of `c` at `segs`, verifies the edit and commits it. With `name` the buffer is
/// added by hand under that name and the edit is not verified (the control of the naming test).
fn edit(c: &mut Ctx, segs: &Segments, shape: Shape, name: Option<&str>) -> Result<(), Diagnostic> {
    let snap = c.db.snapshot();
    let libs = libs_of(c);
    let hier = Hier::new(&snap.design, &libs).unwrap();
    let buf = usable_buffers(&libs, &[], &DontUse::none()).unwrap()[0];
    let root = &segs.segs[0];
    let mut moves = Vec::new();
    let plan = match shape {
        Shape::Down => {
            moves.extend(root.sinks.iter().map(|&pin| PinMove {
                pin,
                to: NetRef::New(0),
            }));
            moves.extend(root.pins.iter().filter(|e| e.movable()).map(|e| PinMove {
                pin: e.pin,
                to: NetRef::New(0),
            }));
            NewBuffer {
                module: root.module,
                cell: buf,
                at: craft_core::geom::Point { x: 0, y: 0 },
                input: NetRef::Existing(root.net),
                output: NetRef::New(0),
            }
        }
        Shape::Up => {
            let Entry::Driver(y) = root.entry else {
                panic!("the root is not a driver pin")
            };
            moves.push(PinMove {
                pin: y,
                to: NetRef::New(0),
            });
            moves.extend(root.sinks.iter().map(|&pin| PinMove {
                pin,
                to: NetRef::New(0),
            }));
            NewBuffer {
                module: root.module,
                cell: buf,
                at: craft_core::geom::Point { x: 0, y: 0 },
                input: NetRef::New(0),
                output: NetRef::Existing(root.net),
            }
        }
    };
    let plan = BufferPlan {
        net: None,
        punches: Vec::new(),
        port_moves: Vec::new(),
        nets: vec![root.module],
        buffers: vec![plan],
        moves,
    };
    let mut names = Names::scan(&snap.design, &[root.module]);
    let mut t = c.db.begin();
    if let Some(name) = name {
        // By hand, with a name that the import does not read as logic.
        let m = libs.master(buf);
        let (pin_in, pin_out) = buffer_pins(m).unwrap();
        let net = t
            .add_net(craft_db::ROOT_SCOPE, "sc_hfn0", root.module)
            .unwrap();
        let i = t
            .add_inst(
                craft_db::ROOT_SCOPE,
                name,
                root.module,
                MasterRef::LibCell(buf),
            )
            .unwrap();
        let (pi, po) = (
            t.add_pin(i, pin_in).unwrap(),
            t.add_pin(i, pin_out).unwrap(),
        );
        let (a, b) = match shape {
            Shape::Down => (root.net, net),
            Shape::Up => (net, root.net),
        };
        t.connect(pi, Some(a)).unwrap();
        t.connect(po, Some(b)).unwrap();
        for mv in &plan.moves {
            t.connect(mv.pin, Some(net)).unwrap();
        }
    } else {
        sc_opt::apply(
            &mut t,
            &libs,
            &mut names,
            &[plan],
            &[],
            craft_db::InstOrigin::Repair,
            &craft_db::dont_touch::DontTouch::none(),
        )?;
        verify(&hier, &t)?;
    }
    let _ = t.commit("buffer");
    Ok(())
}

/// Every pin of every instance with its cell and the net it is on, by names, sorted.
fn dump(d: &Design) -> Vec<String> {
    let mut out = Vec::new();
    for i in 0..d.insts.len() {
        let inst = craft_core::id::InstId::new(i);
        if !d.insts.is_alive(inst) {
            continue;
        }
        let module = d
            .name(*d.modules.name.get(d.insts.parent.get(i).raw()))
            .to_owned();
        let cell = match d.insts.master.get(i) {
            MasterRef::LibCell(c) => d.libs.as_ref().unwrap().master(*c).name.clone(),
            MasterRef::Module(m) => d.name(*d.modules.name.get(m.raw())).to_owned(),
        };
        let iname = d.inst_name(i).into_owned();
        for p in d.pins_of(inst) {
            let net = d
                .pins
                .net
                .get(p.raw())
                .map(|n| format!("{}{:?}", d.net_name(n), d.nets.bit_of(n)));
            // The reader adds the unconnected supply pins of a cell.
            let Some(net) = net else { continue };
            out.push(format!(
                "{module}/{iname}:{cell}.{} -> {net}",
                d.name(*d.pins.port.get(p.raw()))
            ));
        }
    }
    out.sort();
    out
}

fn mapped(top: &str) -> (std::sync::Arc<sc_app::Registry>, Ctx) {
    let reg = registry();
    let r = rig();
    let c = flow_of(&reg, &r, top);
    (reg, c)
}

fn check(reg: &sc_app::Registry, c: &mut Ctx) -> Result<serde_json::Value, Diagnostic> {
    crate::synth_check::proved_result(call(reg, c, "synth.check", json!({})))
}

/// A buffer `g<k>` is read as logic and the check passes.
#[test]
fn a_new_buffer_is_logic_and_the_check_passes() {
    let (reg, mut c) = mapped("ff_async_reset");
    check(&reg, &mut c).unwrap();
    let snap = c.db.snapshot();
    let libs = libs_of(&c);
    let (_, segs) = find_net(&snap.design, &libs, |s| {
        matches!(s.driver(), Entry::Driver(_)) && s.segs[0].sinks.len() >= 2
    });
    let epoch = snap.epoch;
    edit(&mut c, &segs, Shape::Down, None).unwrap();
    assert_ne!(c.db.snapshot().epoch, epoch);
    check(&reg, &mut c).unwrap();
}

/// The same edit with the buffer named `buf_x` is a fixed cell without a partner: the check fails.
/// This is why a buffer is a `g<k>`.
#[test]
fn a_buffer_with_another_name_is_not_logic() {
    let (reg, mut c) = mapped("ff_async_reset");
    let snap = c.db.snapshot();
    let libs = libs_of(&c);
    let (_, segs) = find_net(&snap.design, &libs, |s| {
        matches!(s.driver(), Entry::Driver(_)) && s.segs[0].sinks.len() >= 2
    });
    edit(&mut c, &segs, Shape::Down, Some("buf_x")).unwrap();
    let e = check(&reg, &mut c).unwrap_err();
    assert_eq!(e.code().as_str(), "CHK0101", "{}", e.message);
    assert!(e.message.contains("buf_x"), "{}", e.message);
}

/// Uniquifies the mapped `hier_uniquify` with `leaf` as a block: its parameter sets `leaf`,
/// `leaf_1` and `leaf_2` (parameter-set links of the frontend) stay modules of their own below
/// `top`, and the stage `uniquify` copies the ones that more than one instance uses (a block
/// module that more than one place uses cannot be edited).
fn uniquified() -> (std::sync::Arc<sc_app::Registry>, Ctx) {
    let reg = registry();
    let r = rig();
    let mut c = crate::synth_check::flow_with(&reg, &r, "hier_uniquify", &[], &[], None);
    call(&reg, &mut c, "design.block", json!({"module": "leaf"})).unwrap();
    for id in ["lower", "dce", "logic_opt", "map", "uniquify"] {
        // `buffering = logical` has no unit mode: the stage makes the copies.
        let params = if id == "uniquify" {
            json!({"buffering": "logical"})
        } else {
            json!({})
        };
        crate::synth_check::stage(&reg, &mut c, id, params).unwrap();
    }
    check(&reg, &mut c).unwrap();
    (reg, c)
}

/// The driver is in the top, a child pin is the load: the buffer is in the top and the child
/// pins move to its net. No port is touched.
#[test]
fn a_buffer_for_child_pins_keeps_the_check() {
    let (reg, mut c) = uniquified();
    let snap = c.db.snapshot();
    let libs = libs_of(&c);
    let (_, segs) = find_net(&snap.design, &libs, |s| {
        s.segs.len() > 1
            && s.segs[0].module == snap.design.top.unwrap()
            && s.segs[0].pins.iter().filter(|p| p.movable()).count() >= 2
    });
    let ports_before: Vec<_> = (0..snap.design.ports.len())
        .map(|p| *snap.design.ports.net.get(p))
        .collect();
    edit(&mut c, &segs, Shape::Down, None).unwrap();
    let d = c.db.snapshot().design;
    let ports_after: Vec<_> = (0..d.ports.len()).map(|p| *d.ports.net.get(p)).collect();
    assert_eq!(ports_before, ports_after);
    check(&reg, &mut c).unwrap();
}

/// A hierarchical sky130 netlist read from Verilog: `child` inverts `a` onto the output port `y`
/// (the driver is in the child, its net is bound to a port), and `top` has `c1` and two inverters
/// on `y`. Every cell is a `g<k>`, which the import reads as logic. The golden is built by hand,
/// the module `child` is a block, and `synth.check` proves the netlist.
const CHILD_NETLIST: &str = "module child (input a, output y);\n  \
     sky130_fd_sc_hd__inv_1 g1 (.A(a), .Y(y));\nendmodule\n\
     module top (input a, output z0, output z1);\n  wire w;\n  child c1 (.a(a), .y(w));\n  \
     sky130_fd_sc_hd__inv_1 g2 (.A(w), .Y(z0));\n  sky130_fd_sc_hd__inv_1 g3 (.A(w), .Y(z1));\n\
     endmodule\n";

/// The Word IR of `CHILD_NETLIST`: `y` is `!a`, every `z` is `!y`.
fn child_golden() -> craft_word::WordIr {
    use craft_word::{OpKind, OpSpec, ValueId, WordIr};
    let value = |ir: &WordIr, op| ValueId::new(ir.op_results(op).start);
    let not = |ir: &mut WordIr, m, v| {
        let op = ir
            .add_op(
                m,
                OpSpec::Nary {
                    kind: OpKind::Not,
                    args: &[v],
                },
                None,
                None,
            )
            .unwrap();
        value(ir, op)
    };
    let input = |ir: &mut WordIr, m| {
        let op = ir
            .add_op(
                m,
                OpSpec::Input {
                    name: "a",
                    width: 1,
                },
                None,
                None,
            )
            .unwrap();
        value(ir, op)
    };
    let output = |ir: &mut WordIr, m, name: &str, v| {
        ir.add_op(m, OpSpec::Output { name, value: v }, None, None)
            .unwrap();
    };
    let mut ir = WordIr::new();
    let child = ir.add_module("child").unwrap();
    let a = input(&mut ir, child);
    let y = not(&mut ir, child, a);
    output(&mut ir, child, "y", y);
    let top = ir.add_module("top").unwrap();
    let a = input(&mut ir, top);
    let u = ir
        .add_op(
            top,
            OpSpec::Inst {
                callee: child,
                name: "c1",
                args: &[a],
            },
            None,
            None,
        )
        .unwrap();
    let w = ValueId::new(ir.op_results(u).start);
    for name in ["z0", "z1"] {
        let z = not(&mut ir, top, w);
        output(&mut ir, top, name, z);
    }
    ir.golden()
}

/// `CHILD_NETLIST` read from Verilog with its golden: the hierarchy has one block instance, so its
/// module can be edited (a block used several times cannot).
fn child_netlist() -> (std::sync::Arc<sc_app::Registry>, Ctx) {
    let reg = registry();
    let mut c = ctx(&reg, None, true);
    let dir = tempfile::tempdir().unwrap();
    let v = dir.path().join("d.v");
    std::fs::write(&v, CHILD_NETLIST).unwrap();
    call(&reg, &mut c, "io.read_verilog", json!({"files": [v]})).unwrap();
    call(&reg, &mut c, "design.block", json!({"module": "child"})).unwrap();
    let golden = child_golden();
    let child = golden
        .modules()
        .into_iter()
        .find(|&m| golden.module_name(m) == "child")
        .unwrap()
        .raw();
    let tops = crate::synth_lower::tops_of(&golden).with_applied(&[child]);
    let mut t = c.db.begin();
    t.set_extension(std::sync::Arc::new(tops)).unwrap();
    t.set_extension(std::sync::Arc::new(golden)).unwrap();
    let _ = t.commit("golden");
    check(&reg, &mut c).unwrap();
    (reg, c)
}

/// The driver is in a child and its net is bound to an output port: the driver pin moves to a new
/// net that feeds a buffer, and the buffer drives the port net.
#[test]
fn the_upward_insert_keeps_the_check() {
    let (reg, mut c) = child_netlist();
    let snap = c.db.snapshot();
    let libs = libs_of(&c);
    let top: ModuleId = snap.design.top.unwrap();
    let (_, segs) = find_net(&snap.design, &libs, |s| {
        let r = &s.segs[0];
        r.module != top
            && matches!(r.entry, Entry::Driver(_))
            && r.ports.iter().any(|p| p.link != Link::Open)
    });
    let ports_before: Vec<_> = (0..snap.design.ports.len())
        .map(|p| *snap.design.ports.net.get(p))
        .collect();
    edit(&mut c, &segs, Shape::Up, None).unwrap();
    let d = c.db.snapshot().design;
    let ports_after: Vec<_> = (0..d.ports.len()).map(|p| *d.ports.net.get(p)).collect();
    assert_eq!(ports_before, ports_after, "no port is rebound");
    check(&reg, &mut c).unwrap();
}

/// The stored hierarchy written after the upward insert reads back to the same connections.
#[test]
fn the_written_netlist_reads_back_with_the_same_connections() {
    let (reg, mut c) = child_netlist();
    let snap = c.db.snapshot();
    let libs = libs_of(&c);
    let top = snap.design.top.unwrap();
    let (_, segs) = find_net(&snap.design, &libs, |s| {
        let r = &s.segs[0];
        r.module != top
            && matches!(r.entry, Entry::Driver(_))
            && r.ports.iter().any(|p| p.link != Link::Open)
    });
    edit(&mut c, &segs, Shape::Up, None).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("n.v");
    let w = call(
        &reg,
        &mut c,
        "io.write_verilog",
        json!({"out": out.display().to_string(), "hierarchy": "stored"}),
    )
    .unwrap();
    let mut back = ctx(&reg, None, true);
    call(
        &reg,
        &mut back,
        "io.read_verilog",
        json!({"files": [out.display().to_string()], "top": w["top"]}),
    )
    .unwrap();
    let (a, b) = (c.db.snapshot().design, back.db.snapshot().design);
    let (da, db) = (dump(&a), dump(&b));
    assert!(
        da.iter().any(|l| l.contains("sc_hfn0")),
        "the new net is written"
    );
    assert_eq!(da, db);
}
