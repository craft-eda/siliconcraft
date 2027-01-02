//! The transaction hook: `design.flatten` moves the chain cells.

use craft_core::names::NameLookup;
use craft_db::{MasterRef, PortDir};

use crate::common::{World, add_cell, pin_of, record, set_record};

#[test]
fn retag_follows_flatten() {
    let mut w = World::new();
    w.nets(&["x", "q1"]);
    let sub;
    let inner;
    {
        let mut t = w.db.begin();
        sub = t.add_module("sub");
        let c = t.add_net(craft_db::ROOT_SCOPE, "c", sub).unwrap();
        let dd = t.add_net(craft_db::ROOT_SCOPE, "dd", sub).unwrap();
        let q = t.add_net(craft_db::ROOT_SCOPE, "q", sub).unwrap();
        for (n, net, dir) in [
            ("c", c, PortDir::Input),
            ("dd", dd, PortDir::Input),
            ("q", q, PortDir::Output),
        ] {
            let p = t.add_port(sub, n, None, dir).unwrap();
            t.connect_port(p, Some(net)).unwrap();
        }
        inner = add_cell(
            &mut t,
            sub,
            "r",
            "dfxtp_1",
            &[("CLK", c), ("D", dd), ("Q", q)],
        );
        let _ = t.commit("sub");
    }
    {
        let (clk, d, x) = (w.net("clk"), w.net("d"), w.net("x"));
        let mut t = w.db.begin();
        let i = t
            .add_inst(craft_db::ROOT_SCOPE, "u0", w.top, MasterRef::Module(sub))
            .unwrap();
        for (p, n) in [("c", clk), ("dd", d), ("q", x)] {
            let pin = t.add_pin(i, p).unwrap();
            t.connect(pin, Some(n)).unwrap();
        }
        let _ = t.commit("inst");
    }
    let top_cell = w.cell(
        "top_ff",
        "dfxtp_1",
        &[("CLK", "clk"), ("D", "x"), ("Q", "q1")],
    );
    // The chain: the flop inside `u0`, then the one in the top module.
    let mut rec = record(&w, &[top_cell, top_cell]);
    rec.chains[0].cells[0].inst = inner;
    rec.chains[0].cells[0].si = pin_of(&w.db, inner, "D");
    rec.chains[0].cells[0].so = pin_of(&w.db, inner, "Q");
    rec.inserted = vec![inner];
    set_record(&mut w, rec);
    {
        let mut t = w.db.begin();
        craft_db::flatten(&mut t).unwrap();
        let _ = t.commit("flatten");
    }
    let snap = w.db.snapshot();
    let d = &snap.design;
    let rec = sc_dft::ScanRecord::of(d).unwrap();
    let cell = rec.chains[0].cells[0];
    assert_ne!(cell.inst, inner);
    assert!(d.insts.is_alive(cell.inst));
    assert_eq!(d.inst_name(cell.inst), "u0/r");
    for (pin, name) in [(cell.si, "D"), (cell.so, "Q")] {
        assert!(*d.pins.alive.get(pin.raw()));
        assert_eq!(*d.pins.inst.get(pin.raw()), cell.inst);
        assert_eq!(d.name(*d.pins.port.get(pin.raw())), name);
    }
    // The cell that was in the top module stays, and the order is kept.
    assert_eq!(rec.chains[0].cells[1].inst, top_cell);
    assert_eq!(rec.inserted, vec![cell.inst]);
}

/// A chain cell in an inside scope of a block (`a` in `sub`, a dissolved scope whose module has
/// the name of the real module `sub`) is followed to its copy `u0/a/r` by its scope and local
/// name; the dissolved scope does not make `sub` ambiguous.
#[test]
fn retag_follows_flatten_into_an_inside_scope() {
    let mut w = World::new();
    w.nets(&["x"]);
    let (sub, inner);
    {
        let mut t = w.db.begin();
        sub = t.add_module("sub");
        let c = t.add_net(craft_db::ROOT_SCOPE, "c", sub).unwrap();
        let dd = t.add_net(craft_db::ROOT_SCOPE, "dd", sub).unwrap();
        let q = t.add_net(craft_db::ROOT_SCOPE, "q", sub).unwrap();
        for (n, net, dir) in [
            ("c", c, PortDir::Input),
            ("dd", dd, PortDir::Input),
            ("q", q, PortDir::Output),
        ] {
            let p = t.add_port(sub, n, None, dir).unwrap();
            t.connect_port(p, Some(net)).unwrap();
        }
        let a = t
            .add_scope(
                craft_db::ROOT_SCOPE,
                sub,
                "a",
                &craft_db::ScopeInfo {
                    module: "sub",
                    def: "sub",
                    state: craft_core::scope::ScopeState::Dissolved,
                    before_cells: 0,
                    seq: 0,
                },
            )
            .unwrap();
        let lib = t.design().libs.clone().unwrap();
        let cell = lib.cell("dfxtp_1").unwrap();
        inner = t.add_inst(a, "r", sub, MasterRef::LibCell(cell)).unwrap();
        for (p, n) in [("CLK", c), ("D", dd), ("Q", q)] {
            let pin = t.add_pin(inner, p).unwrap();
            t.connect(pin, Some(n)).unwrap();
        }
        let _ = t.commit("sub");
    }
    {
        let (clk, d, x) = (w.net("clk"), w.net("d"), w.net("x"));
        let mut t = w.db.begin();
        let i = t
            .add_inst(craft_db::ROOT_SCOPE, "u0", w.top, MasterRef::Module(sub))
            .unwrap();
        for (p, n) in [("c", clk), ("dd", d), ("q", x)] {
            let pin = t.add_pin(i, p).unwrap();
            t.connect(pin, Some(n)).unwrap();
        }
        let _ = t.commit("inst");
    }
    let mut rec = record(&w, &[inner]);
    rec.chains[0].cells[0].inst = inner;
    rec.chains[0].cells[0].si = pin_of(&w.db, inner, "D");
    rec.chains[0].cells[0].so = pin_of(&w.db, inner, "Q");
    rec.inserted = vec![inner];
    set_record(&mut w, rec);
    {
        let mut t = w.db.begin();
        craft_db::flatten(&mut t).unwrap();
        let _ = t.commit("flatten");
    }
    let snap = w.db.snapshot();
    let d = &snap.design;
    let rec = sc_dft::ScanRecord::of(d).unwrap();
    let cell = rec.chains[0].cells[0];
    assert_ne!(cell.inst, inner);
    assert!(d.insts.is_alive(cell.inst));
    assert_eq!(d.inst_name(cell.inst), "u0/a/r");
}

/// A module that two instances share has no one place for its chain cell: the hook follows
/// neither instance (a chain cell would have to be two cells), and the cell stays named so that
/// the next rule check reports it.
#[test]
fn retag_leaves_the_cell_of_a_module_with_two_instances() {
    let mut w = World::new();
    w.nets(&["x", "y"]);
    let (sub, inner);
    {
        let mut t = w.db.begin();
        sub = t.add_module("sub");
        let c = t.add_net(craft_db::ROOT_SCOPE, "c", sub).unwrap();
        let dd = t.add_net(craft_db::ROOT_SCOPE, "dd", sub).unwrap();
        let q = t.add_net(craft_db::ROOT_SCOPE, "q", sub).unwrap();
        for (n, net, dir) in [
            ("c", c, PortDir::Input),
            ("dd", dd, PortDir::Input),
            ("q", q, PortDir::Output),
        ] {
            let p = t.add_port(sub, n, None, dir).unwrap();
            t.connect_port(p, Some(net)).unwrap();
        }
        inner = add_cell(
            &mut t,
            sub,
            "r",
            "dfxtp_1",
            &[("CLK", c), ("D", dd), ("Q", q)],
        );
        let _ = t.commit("sub");
    }
    {
        let (clk, d) = (w.net("clk"), w.net("d"));
        let outs = [w.net("x"), w.net("y")];
        let mut t = w.db.begin();
        for (name, out) in ["u0", "u1"].into_iter().zip(outs) {
            let i = t
                .add_inst(craft_db::ROOT_SCOPE, name, w.top, MasterRef::Module(sub))
                .unwrap();
            for (p, n) in [("c", clk), ("dd", d), ("q", out)] {
                let pin = t.add_pin(i, p).unwrap();
                t.connect(pin, Some(n)).unwrap();
            }
        }
        let _ = t.commit("insts");
    }
    let mut rec = record(&w, &[inner]);
    rec.chains[0].cells[0].inst = inner;
    rec.chains[0].cells[0].si = pin_of(&w.db, inner, "D");
    rec.chains[0].cells[0].so = pin_of(&w.db, inner, "Q");
    rec.inserted = vec![inner];
    set_record(&mut w, rec);
    {
        let mut t = w.db.begin();
        craft_db::flatten(&mut t).unwrap();
        let _ = t.commit("flatten");
    }
    let snap = w.db.snapshot();
    let rec = sc_dft::ScanRecord::of(&snap.design).unwrap();
    assert_eq!(rec.chains[0].cells[0].inst, inner, "not followed to a copy");
    assert!(!snap.design.insts.is_alive(inner));
}
