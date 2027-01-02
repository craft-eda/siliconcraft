//! Why this file is Rust: it tests the reader of a mapped netlist (`import`, the self-check of the stage `map`) on hand-built netlists, not the pass; one SAT proof for each case over an in-memory library.
//!
//! The netlist import and the self-check of the stage `map`: the mapped design read back as a Bit
//! IR, compared with the Bit IR it was written from.

#![allow(
    clippy::unwrap_used,
    clippy::too_many_lines,
    clippy::similar_names,
    clippy::many_single_char_names,
    clippy::cast_possible_truncation,
    reason = "tests; the fixtures are long designs"
)]

use std::collections::BTreeSet;

use craft_api::diag::Diagnostic;
use craft_bit::{BModuleId, BitIr, DffSpec, Lit, SetReset, name_key, name_key_in};
use craft_core::id::{ModuleId, NetId};
use craft_core::names::NameLookup;
use craft_db::{Db, Design, MasterRef, PortDir, Txn};
use craft_kernel::Job;
use craft_sat::Budget;
use sc_check::{CHK0001, CheckOpts, SeqPin, comb_cut};
use sc_synth::codes::{
    CODES, SYN0514, SYN0515, SYN0516, SYN0517, SYN0518, SYN0520, SYN0521, SYN0522, SYN0523,
    SYN0524, SYN0526, SYN0527, SYN0528, SYN0540, SYN0541, SYN0542,
};
use sc_synth::{MapOpts, check_netlist, check_netlist_with, import, map_design};

use crate::common;

use common::fixture::{
    cell, libs, libs_with_a_sync_reset_flop, libs_with_an_inout_pin, match_lib, new_db,
    new_db_with, pin_index,
};

fn failed<T>(r: Result<T, Vec<Diagnostic>>, what: &str) -> Vec<Diagnostic> {
    match r {
        Err(e) => e,
        Ok(_) => panic!("{what}"),
    }
}

fn opts() -> CheckOpts {
    CheckOpts {
        sim_words: 4,
        budget: Budget::conflicts(200_000),
        escalation: 0,
        members: 1,
        local: false,
        seed: 7,
    }
}

fn input(ir: &mut BitIr, m: BModuleId, name: &str, bit: u32) -> Lit {
    ir.add_input(m, name, bit).unwrap()
}

fn dff_spec(clk: Lit, d: Lit) -> DffSpec {
    DffSpec {
        clk,
        d,
        en: None,
        async_ctrl: None,
        sync_ctrl: None,
    }
}

/// Maps `ir` into a fresh database and returns it.
fn mapped(ir: &BitIr) -> Db {
    let mut db = new_db();
    let mut t = db.begin();
    map_design(ir, match_lib(), libs(), &MapOpts::default(), &mut t)
        .unwrap_or_else(|d| panic!("{d:#?}"));
    let _ = t.commit("map");
    db
}

fn check(ir: &BitIr, d: &Design) -> Result<(), Vec<Diagnostic>> {
    let c = check_netlist(ir, d, &opts(), &Job::default())?;
    assert_eq!(c.unproved, 0, "{:?}", c.notes);
    Ok(())
}

fn ok(ir: &BitIr) {
    let db = mapped(ir);
    let snap = db.snapshot();
    check(ir, &snap.design).unwrap_or_else(|d| panic!("{d:#?}"));
}

/// An 8-bit counter with an enable and an asynchronous reset, and a register with a
/// synchronous set and an enable.
fn counter() -> BitIr {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let clk = input(&mut ir, m, "clk", 0);
    let rst = input(&mut ir, m, "rst", 0);
    let en = input(&mut ir, m, "en", 0);
    let mut q = Vec::new();
    let mut seqs = Vec::new();
    for i in 0..8 {
        let spec = DffSpec {
            en: Some(en),
            async_ctrl: Some((rst, SetReset::Reset)),
            ..dff_spec(clk, Lit::FALSE)
        };
        let (s, l) = ir.dff(m, spec, &format!("q[{i}]"), None).unwrap();
        seqs.push(s);
        q.push(l);
    }
    let mut carry = Lit::TRUE;
    for i in 0..8 {
        let d = ir.xor(m, q[i], carry, None).unwrap();
        ir.set_seq_data(seqs[i], d).unwrap();
        carry = ir.and(m, carry, q[i], None).unwrap();
        ir.add_output(m, "count", i as u32, q[i]).unwrap();
    }
    ir.add_output(m, "wrap", 0, carry).unwrap();
    // A register that sets synchronously while `rst` is high and loads while `en` is high.
    let spec = DffSpec {
        en: Some(en),
        sync_ctrl: Some((rst, SetReset::Set)),
        ..dff_spec(clk, q[0])
    };
    let (_, s) = ir.dff(m, spec, "s", None).unwrap();
    ir.add_output(m, "s", 0, s).unwrap();
    ir
}

#[test]
fn import_round_trip_is_equal() {
    let ir = counter();
    let db = mapped(&ir);
    let snap = db.snapshot();
    let d = &snap.design;
    let (imp, top) = import(d, d.top.unwrap(), false).unwrap();
    // The elements carry the names of the Bit IR: `_reg` is gone, the selectors stay.
    let m = imp.modules()[0];
    assert_eq!(imp.module_name(top), "top");
    let names: BTreeSet<String> = (0..8)
        .map(|i| format!("q[{i}]"))
        .chain(["s".to_owned()])
        .collect();
    let got: BTreeSet<String> = comb_cut(&imp, m)
        .inputs
        .iter()
        .filter_map(|(p, _)| match p {
            sc_check::CutPoint::Seq {
                seq,
                pin: SeqPin::Q,
            } => Some(imp.str(imp.seq_name(*seq)).to_owned()),
            _ => None,
        })
        .collect();
    assert_eq!(got, names);
    // Every output is proved equal, none is left undecided.
    check(&ir, d).unwrap_or_else(|d| panic!("{d:#?}"));
}

#[test]
fn a_flop_that_stores_the_complement_round_trips() {
    // ASAP7: the only flop with an asynchronous control, which the counter needs, is
    // DFFASRHQNx1 with `next_state : "!D"`, so the mapping drives D with the complement
    // of the data and the read-back takes the complement again. A wrong polarity on either side
    // fails the check.
    let ir = counter();
    let mut db = common::fixture::new_db_with(common::fixture::asap7_libs());
    let mut t = db.begin();
    map_design(
        &ir,
        common::fixture::asap7_match_lib(),
        common::fixture::asap7_libs(),
        &MapOpts::default(),
        &mut t,
    )
    .unwrap_or_else(|d| panic!("{d:#?}"));
    let _ = t.commit("map");
    let snap = db.snapshot();
    let d = &snap.design;
    check(&ir, d).unwrap_or_else(|d| panic!("{d:#?}"));
}

#[test]
fn import_is_deterministic() {
    let ir = counter();
    let db = mapped(&ir);
    let snap = db.snapshot();
    let d = &snap.design;
    let (a, _) = import(d, d.top.unwrap(), false).unwrap();
    let (b, _) = import(d, d.top.unwrap(), false).unwrap();
    assert!(a.content_eq(&b));
}

/// Every kind of element and cell the writer makes: a flop with each control, a latch, a clock
/// gate with a test enable, a library cell kept as it is, a tri-state port, an instance of a
/// module with vector ports, constants and an output shared by two ports.
fn everything() -> BitIr {
    let mut ir = BitIr::new();
    let mix = ir.add_module("mix");
    let a: Vec<Lit> = (0..3).map(|i| input(&mut ir, mix, "a", i)).collect();
    let b = input(&mut ir, mix, "b", 0);
    let y0 = ir.and(mix, a[0], b, None).unwrap();
    let y1 = ir.xor(mix, a[1], a[2], None).unwrap();
    let y2 = ir.and(mix, a[2], b.not(), None).unwrap();
    ir.add_output(mix, "y", 0, y0).unwrap();
    ir.add_output(mix, "y", 1, y1).unwrap();
    ir.add_output(mix, "z", 0, y2).unwrap();

    let m = ir.add_module("top");
    let clk = input(&mut ir, m, "clk", 0);
    let en = input(&mut ir, m, "en", 0);
    let te = input(&mut ir, m, "te", 0);
    let rst = input(&mut ir, m, "rst", 0);
    let set = input(&mut ir, m, "set", 0);
    let d: Vec<Lit> = (0..4).map(|i| input(&mut ir, m, "d", i)).collect();
    let icg = cell("dlclkp_1");
    let (_, gclk) = ir
        .fixed_cell(
            m,
            icg,
            "u_icg",
            &[(pin_index(icg, "GATE"), en), (pin_index(icg, "CLK"), clk)],
            &[pin_index(icg, "GCLK")],
            None,
        )
        .unwrap();
    let (_, cg) = ir.clock_gate(m, clk, en, te, "cg", None).unwrap();
    let mut outs = Vec::new();
    // Each control on its own and together.
    let specs = [
        ("plain", dff_spec(clk, d[0])),
        (
            "areset",
            DffSpec {
                async_ctrl: Some((rst, SetReset::Reset)),
                ..dff_spec(clk, d[1])
            },
        ),
        (
            "aset",
            DffSpec {
                async_ctrl: Some((set.not(), SetReset::Set)),
                ..dff_spec(clk, d[1])
            },
        ),
        (
            "enabled",
            DffSpec {
                en: Some(en.not()),
                ..dff_spec(clk, d[2])
            },
        ),
        (
            "sreset",
            DffSpec {
                sync_ctrl: Some((rst, SetReset::Reset)),
                ..dff_spec(clk, d[3])
            },
        ),
        (
            "sset_en",
            DffSpec {
                en: Some(en),
                sync_ctrl: Some((set, SetReset::Set)),
                ..dff_spec(cg, d[0])
            },
        ),
        (
            "all",
            DffSpec {
                en: Some(en),
                async_ctrl: Some((rst, SetReset::Reset)),
                sync_ctrl: Some((set, SetReset::Set)),
                ..dff_spec(gclk[0], d[1])
            },
        ),
    ];
    for (name, spec) in specs {
        let (_, q) = ir.dff(m, spec, &format!("{name}[1]"), None).unwrap();
        outs.push(q);
    }
    let (_, lat) = ir.latch(m, en.not(), d[3], "lat", None).unwrap();
    outs.push(lat);
    let (_, mo) = ir.inst(m, mix, "u_mix", &[d[0], d[1], d[2], te]).unwrap();
    outs.extend(mo);
    for (i, o) in outs.iter().enumerate() {
        ir.add_output(m, "o", i as u32, *o).unwrap();
    }
    ir.add_output(m, "o2", 0, outs[0]).unwrap();
    ir.add_output(m, "one", 0, Lit::TRUE).unwrap();
    ir.add_tri_output(m, "t", 0, en, d[0], cell("ebufn_1"))
        .unwrap();
    ir
}

#[test]
fn every_element_and_cell_kind_round_trips() {
    ok(&everything());
}

#[test]
fn instance_pins_pair_by_position() {
    // `mix` has inputs `a[2:0]`, `b` and outputs `y[1:0]`, `z`: a pair of swapped pins would
    // change the function of the instance output seen by the parent.
    let ir = everything();
    let db = mapped(&ir);
    let snap = db.snapshot();
    let d = &snap.design;
    let (imp, _) = import(d, d.top.unwrap(), false).unwrap();
    let top = imp
        .modules()
        .into_iter()
        .find(|m| imp.module_name(*m) == "top")
        .unwrap();
    let gold_top = ir
        .modules()
        .into_iter()
        .find(|m| ir.module_name(*m) == "top")
        .unwrap();
    let keys = |ir: &BitIr, m| -> BTreeSet<String> {
        let key = name_key(ir, m);
        let cut = comb_cut(ir, m);
        cut.inputs
            .iter()
            .chain(&cut.outputs)
            .filter_map(|(p, _)| key(p))
            .filter(|k| k.starts_with("u_mix#"))
            .collect()
    };
    let want: BTreeSet<String> = (0..7).map(|i| format!("u_mix#{i}")).collect();
    assert_eq!(keys(&imp, top), want);
    assert_eq!(keys(&ir, gold_top), want);
}

fn module_id(d: &Design, name: &str) -> ModuleId {
    (0..d.modules.len())
        .find(|&m| *d.modules.alive.get(m) && d.name(*d.modules.name.get(m)) == name)
        .map(ModuleId::new)
        .unwrap()
}

// ---- the flattened import ------------------------------------------------------------------

/// `top` instantiates `leaf` as `u0`; `leaf` has a flop `r[0]` and a cell kept as it is.
fn two_levels() -> BitIr {
    let mut ir = BitIr::new();
    let leaf = ir.add_module("leaf");
    let clk = input(&mut ir, leaf, "clk", 0);
    let x = input(&mut ir, leaf, "x", 0);
    let (_, r) = ir.dff(leaf, dff_spec(clk, x.not()), "r[0]", None).unwrap();
    ir.add_output(leaf, "y", 0, r).unwrap();
    let top = ir.add_module("top");
    let tclk = input(&mut ir, top, "clk", 0);
    let a = input(&mut ir, top, "a", 0);
    let (_, y) = ir.inst(top, leaf, "u0", &[tclk, a]).unwrap();
    let (_, y2) = ir.inst(top, leaf, "u1", &[tclk, y[0]]).unwrap();
    ir.add_output(top, "o", 0, y2[0]).unwrap();
    ir
}

#[test]
fn flattened_names_pair() {
    let ir = two_levels();
    let db = mapped(&ir);
    let snap = db.snapshot();
    let d = &snap.design;
    let (flat, top) = import(d, d.top.unwrap(), true).unwrap();
    assert_eq!(flat.modules().len(), 1);
    assert_eq!(flat.module_name(top), "top");
    let leaf = ir
        .modules()
        .into_iter()
        .find(|m| ir.module_name(*m) == "leaf")
        .unwrap();
    let flat_key = name_key(&flat, top);
    let cut = comb_cut(&flat, top);
    let flat_keys: BTreeSet<String> = cut
        .inputs
        .iter()
        .chain(&cut.outputs)
        .filter_map(|(p, _)| flat_key(p))
        .collect();
    // The keys of the leaf under each instance path are keys of the flat module.
    for path in ["u0", "u1"] {
        let key = name_key_in(&ir, leaf, path);
        let lc = comb_cut(&ir, leaf);
        for (p, _) in lc.inputs.iter().chain(&lc.outputs) {
            if let sc_check::CutPoint::Seq { .. } = p {
                let k = key(p).unwrap();
                assert!(flat_keys.contains(&k), "{k} not in {flat_keys:?}");
            }
        }
    }
    assert!(flat_keys.contains("u0/r[0]#Q"), "{flat_keys:?}");
    assert!(flat_keys.contains("u1/r[0]#D"), "{flat_keys:?}");
}

#[test]
fn a_flattened_import_computes_what_the_hierarchy_does() {
    // The flat import of the netlist against the flat Bit IR written by hand, paired by name.
    let ir = two_levels();
    let db = mapped(&ir);
    let snap = db.snapshot();
    let d = &snap.design;
    let (flat, top) = import(d, d.top.unwrap(), true).unwrap();
    let mut gold = BitIr::new();
    let m = gold.add_module("top");
    let clk = input(&mut gold, m, "clk", 0);
    let a = input(&mut gold, m, "a", 0);
    let (s0, r0) = gold
        .dff(m, dff_spec(clk, Lit::FALSE), "u0/r[0]", None)
        .unwrap();
    let (s1, r1) = gold
        .dff(m, dff_spec(clk, Lit::FALSE), "u1/r[0]", None)
        .unwrap();
    gold.set_seq_data(s0, a.not()).unwrap();
    gold.set_seq_data(s1, r0.not()).unwrap();
    gold.add_output(m, "o", 0, r1).unwrap();
    let pairs = sc_check::pair(
        &comb_cut(&gold, m),
        &comb_cut(&flat, top),
        &name_key(&gold, m),
        &name_key(&flat, top),
    )
    .unwrap();
    let rep = sc_check::check_comb(
        (&gold, m),
        (&flat, top),
        &pairs,
        &opts(),
        &mut craft_sat::BatSolver::new(),
        &Job::default(),
    )
    .unwrap();
    assert!(rep.all_equal(), "{rep:?}");
    // And a wrong hand-written design is told apart.
    gold.set_seq_data(s1, r0).unwrap();
    let pairs = sc_check::pair(
        &comb_cut(&gold, m),
        &comb_cut(&flat, top),
        &name_key(&gold, m),
        &name_key(&flat, top),
    )
    .unwrap();
    let rep = sc_check::check_comb(
        (&gold, m),
        (&flat, top),
        &pairs,
        &opts(),
        &mut craft_sat::BatSolver::new(),
        &Job::default(),
    )
    .unwrap();
    assert!(!rep.all_equal());
}

// ---- the self-check -------------------------------------------------------------------------

/// The cell a gate is swapped for: same pins, another function.
fn other(name: &str) -> Option<&'static str> {
    Some(match name {
        "sky130_fd_sc_hd__and2_1" => "or2_1",
        "sky130_fd_sc_hd__or2_1" => "and2_1",
        "sky130_fd_sc_hd__nand2_1" => "nor2_1",
        "sky130_fd_sc_hd__nor2_1" => "nand2_1",
        _ => return None,
    })
}

#[test]
fn edited_netlist_fails() {
    let ir = counter();
    let mut db = mapped(&ir);
    let mut t = db.begin();
    let d = t.design();
    let target = (0..d.insts.len())
        .find_map(|i| {
            if !*d.insts.alive.get(i) {
                return None;
            }
            let MasterRef::LibCell(c) = *d.insts.master.get(i) else {
                return None;
            };
            let n = d.inst_name(i);
            (n.starts_with('g') && other(&libs().master(c).name).is_some())
                .then(|| (craft_core::id::InstId::new(i), c))
        })
        .expect("a two-input gate");
    let new = cell(other(&libs().master(target.1).name).unwrap());
    t.set_master(target.0, MasterRef::LibCell(new)).unwrap();
    let _ = t.commit("edit");
    let snap = db.snapshot();
    let errs = check(&ir, &snap.design).unwrap_err();
    let e = &errs[0];
    assert_eq!(e.code().as_str(), "CHK0001", "{e:?}");
    assert!(
        e.message.starts_with("stage `map`: module top: output `"),
        "{}",
        e.message
    );
    assert!(
        e.message.contains("differs; counterexample: "),
        "{}",
        e.message
    );
    assert_eq!(e.payload["pass"], "stage `map`");
    assert_eq!(e.payload["module"], "top");
}

#[test]
fn a_rewired_flop_fails() {
    // The data pin of a flop moves to the net of another input: the netlist computes another
    // next state, which the fold into the data pin must show.
    let ir = counter();
    let mut db = mapped(&ir);
    let mut t = db.begin();
    let d = t.design();
    let (pin, net) = {
        let mut found = None;
        for i in 0..d.insts.len() {
            if !*d.insts.alive.get(i) || d.inst_name(i) != "s_reg" {
                continue;
            }
            let inst = craft_core::id::InstId::new(i);
            for p in d.pins_of(inst) {
                if d.name(*d.pins.port.get(p.raw())) == "D" {
                    found = Some((p, *d.pins.net.get(p.raw())));
                }
            }
        }
        let (p, n) = found.expect("flop s_reg with a D pin");
        (p, n.unwrap())
    };
    // Any other net of the module will do.
    let other_net = (0..d.nets.len())
        .map(NetId::new)
        .find(|n| *d.nets.alive.get(n.raw()) && *n != net && d.nets.constant_of(*n).is_none())
        .unwrap();
    t.connect(pin, Some(other_net)).unwrap();
    let _ = t.commit("edit");
    let snap = db.snapshot();
    let errs = check(&ir, &snap.design).unwrap_err();
    assert_eq!(errs[0].code().as_str(), "CHK0001", "{errs:?}");
}

#[test]
fn every_input_pin_of_every_element_is_compared() {
    // Each input pin of each flop, latch and clock gate moves, in turn, to the net of `d[0]`:
    // the self-check must see it, whichever pin it is (clock, data, enable, controls, test).
    let ir = everything();
    let mut db = mapped(&ir);
    let (targets, d0) = {
        let snap = db.snapshot();
        let d = &snap.design;
        let top = module_id(d, "top");
        let d0 = (0..d.nets.len())
            .find(|&n| {
                let id = NetId::new(n);
                *d.nets.alive.get(n)
                    && *d.nets.parent.get(n) == top
                    && d.net_name(n) == "d"
                    && d.nets.bit_of(id) == Some(0)
            })
            .map(NetId::new)
            .unwrap();
        let mut targets = Vec::new();
        for i in 0..d.insts.len() {
            if !*d.insts.alive.get(i) || *d.insts.parent.get(i) != top {
                continue;
            }
            let MasterRef::LibCell(c) = *d.insts.master.get(i) else {
                continue;
            };
            let master = libs().master(c);
            if master.seq.is_none() || !d.inst_name(i).contains("_reg") {
                continue;
            }
            for p in d.pins_of(craft_core::id::InstId::new(i)) {
                let name = d.name(*d.pins.port.get(p.raw())).to_owned();
                let is_input = master.pins.iter().any(|q| {
                    q.name == name && q.direction == craft_db::library::PinDirection::Input
                });
                if is_input && *d.pins.net.get(p.raw()) != Some(d0) {
                    targets.push((p, d.inst_name(i).into_owned(), name));
                }
            }
        }
        (targets, d0)
    };
    assert!(targets.len() >= 20, "{} pins", targets.len());
    for (pin, inst, name) in targets {
        let mut t = db.begin();
        t.connect(pin, Some(d0)).unwrap();
        let _ = t.commit("edit");
        let snap = db.snapshot();
        let r = check(&ir, &snap.design);
        db.undo().unwrap();
        let errs = failed(
            r,
            &format!("pin {name} of {inst} moved and nothing noticed"),
        );
        // The clock of the flop on the gate cg moved off it: the gate no longer
        // gates a flop of the netlist, so its latch stays, while the Bit IR side read the gate
        // as the enable of the flop and removed it; the latch has no partner.
        let (code, text) = if inst == "sset_en_reg[1]" && name == "CLK" {
            (
                "CHK0101",
                "cut input `cg#Q` of the second circuit has no partner in the first",
            )
        } else {
            ("CHK0001", "")
        };
        assert_eq!(errs[0].code().as_str(), code, "{inst}.{name}: {errs:?}");
        assert!(errs[0].message.contains(text), "{inst}.{name}: {errs:?}");
    }
}

#[test]
fn a_missing_module_has_no_partner() {
    // A netlist of a smaller Bit IR against a Bit IR with one more module.
    let ir = two_levels();
    let small = {
        let mut s = BitIr::new();
        let m = s.add_module("top");
        let _clk = input(&mut s, m, "clk", 0);
        let a = input(&mut s, m, "a", 0);
        s.add_output(m, "o", 0, a.not()).unwrap();
        s
    };
    let db = mapped(&small);
    let snap = db.snapshot();
    let errs = check(&ir, &snap.design).unwrap_err();
    assert_eq!(errs[0].code().as_str(), "CHK0101", "{errs:?}");
}

#[test]
fn name_clashes_keep_the_pairing() {
    // A port called `q_reg` makes the flop `q` the instance `q_reg_`; a port called `g0` makes
    // the gate `g0_`; both read back.
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let clk = input(&mut ir, m, "clk", 0);
    let a = input(&mut ir, m, "a", 0);
    let b = input(&mut ir, m, "b", 0);
    let q = ir.dff(m, dff_spec(clk, a), "q", None).unwrap().1;
    let and = ir.and(m, a, b, None).unwrap();
    let r = ir.dff(m, dff_spec(clk, and), "r", None).unwrap().1;
    ir.add_output(m, "o", 0, q).unwrap();
    ir.add_output(m, "q_reg", 0, and).unwrap();
    ir.add_output(m, "g0", 0, r).unwrap();
    let db = mapped(&ir);
    let snap = db.snapshot();
    let d = &snap.design;
    let names: BTreeSet<String> = (0..d.insts.len())
        .filter(|&i| *d.insts.alive.get(i))
        .map(|i| d.inst_name(i).into_owned())
        .collect();
    assert!(names.contains("q_reg_"), "{names:?}");
    assert!(names.contains("g0_"), "{names:?}");
    let (imp, _) = import(d, d.top.unwrap(), false).unwrap();
    let mm = imp.modules()[0];
    let seq_names: BTreeSet<String> = comb_cut(&imp, mm)
        .inputs
        .iter()
        .filter_map(|(p, _)| match p {
            sc_check::CutPoint::Seq {
                seq,
                pin: SeqPin::Q,
            } => Some(imp.str(imp.seq_name(*seq)).to_owned()),
            _ => None,
        })
        .collect();
    assert_eq!(seq_names, BTreeSet::from(["q".to_owned(), "r".to_owned()]));
    ok(&ir);
}

#[test]
fn several_tops_are_refused() {
    let mut ir = BitIr::new();
    for name in ["alpha", "beta"] {
        let m = ir.add_module(name);
        let a = input(&mut ir, m, "a", 0);
        ir.add_output(m, "y", 0, a.not()).unwrap();
    }
    let db = mapped(&ir);
    let snap = db.snapshot();
    assert_eq!(snap.design.top, None);
    let errs = check(&ir, &snap.design).unwrap_err();
    assert_eq!(errs.len(), 1);
    assert_eq!(*errs[0].code(), SYN0518);
    assert_eq!(
        errs[0].message,
        "the design has no top: 2 modules are not instantiated (alpha, beta)"
    );
}

// ---- hand-built netlists --------------------------------------------------------------------

struct Hand {
    db: Db,
}

impl Hand {
    fn new(f: impl FnOnce(&mut Txn<'_>)) -> Hand {
        Hand::with_db(new_db(), f)
    }

    fn with_db(mut db: Db, f: impl FnOnce(&mut Txn<'_>)) -> Hand {
        let mut t = db.begin();
        f(&mut t);
        let _ = t.commit("hand");
        Hand { db }
    }

    fn import(&self, flatten: bool) -> Result<(BitIr, BModuleId), Vec<Diagnostic>> {
        let snap = self.db.snapshot();
        import(&snap.design, snap.design.top.unwrap(), flatten)
    }
}

fn net(t: &mut Txn<'_>, m: ModuleId, name: &str) -> NetId {
    t.add_net(craft_db::ROOT_SCOPE, name, m).unwrap()
}

fn port(t: &mut Txn<'_>, m: ModuleId, name: &str, dir: PortDir, n: Option<NetId>) {
    let p = t.add_port(m, name, None, dir).unwrap();
    t.connect_port(p, n).unwrap();
}

fn inst(t: &mut Txn<'_>, m: ModuleId, name: &str, cell_name: &str, pins: &[(&str, Option<NetId>)]) {
    let i = t
        .add_inst(
            craft_db::ROOT_SCOPE,
            name,
            m,
            MasterRef::LibCell(cell(cell_name)),
        )
        .unwrap();
    for (p, n) in pins {
        let pin = t.add_pin(i, p).unwrap();
        t.connect(pin, *n).unwrap();
    }
}

fn expect(r: Result<(BitIr, BModuleId), Vec<Diagnostic>>, code: &craft_api::diag::Code) -> String {
    let errs = failed(r, "the import must fail");
    assert_eq!(errs.len(), 1, "{errs:#?}");
    assert_eq!(errs[0].code(), code, "{:?}", errs[0]);
    errs[0].message.clone()
}

#[test]
fn unreadable_cell_is_syn0514() {
    // A gate called `g0` whose cell has no output, and a flop called `q_reg` whose cell is a
    // latch with a reset.
    let h = Hand::new(|t| {
        let m = t.add_module("top");
        t.set_top(Some(m)).unwrap();
        inst(t, m, "g0", "fill_1", &[]);
    });
    assert_eq!(
        expect(h.import(false), &SYN0514),
        "module top: the import cannot read instance g0 of cell sky130_fd_sc_hd__fill_1: it has no output pin"
    );
    let h = Hand::new(|t| {
        let m = t.add_module("top");
        t.set_top(Some(m)).unwrap();
        inst(t, m, "q_reg", "dlrtp_1", &[]);
    });
    let msg = expect(h.import(false), &SYN0514);
    assert!(
        msg.starts_with(
            "module top: the import cannot read instance q_reg of cell sky130_fd_sc_hd__dlrtp_1: it is a latch without"
        ),
        "{msg}"
    );
}

#[test]
fn a_net_nothing_drives_is_syn0515() {
    let h = Hand::new(|t| {
        let m = t.add_module("top");
        t.set_top(Some(m)).unwrap();
        let n = net(t, m, "n");
        port(t, m, "y", PortDir::Output, Some(n));
    });
    assert_eq!(
        expect(h.import(false), &SYN0515),
        "module top: net n has no driver"
    );
}

#[test]
fn a_floating_gate_pin_is_syn0515() {
    let h = Hand::new(|t| {
        let m = t.add_module("top");
        t.set_top(Some(m)).unwrap();
        let a = net(t, m, "a");
        let y = net(t, m, "y");
        port(t, m, "a", PortDir::Input, Some(a));
        port(t, m, "y", PortDir::Output, Some(y));
        inst(
            t,
            m,
            "g0",
            "and2_1",
            &[("A", Some(a)), ("B", None), ("X", Some(y))],
        );
    });
    assert_eq!(
        expect(h.import(false), &SYN0515),
        "module top: pin B of instance g0 (cell sky130_fd_sc_hd__and2_1) is not connected"
    );
}

#[test]
fn an_output_port_without_a_net_is_syn0515() {
    let h = Hand::new(|t| {
        let m = t.add_module("top");
        t.set_top(Some(m)).unwrap();
        port(t, m, "y", PortDir::Output, None);
    });
    assert_eq!(
        expect(h.import(false), &SYN0515),
        "module top: output port y is not connected"
    );
}

#[test]
fn two_drivers_are_syn0516() {
    let h = Hand::new(|t| {
        let m = t.add_module("top");
        t.set_top(Some(m)).unwrap();
        let a = net(t, m, "a");
        let y = net(t, m, "y");
        port(t, m, "a", PortDir::Input, Some(a));
        port(t, m, "y", PortDir::Output, Some(y));
        inst(t, m, "g0", "inv_1", &[("A", Some(a)), ("Y", Some(y))]);
        inst(t, m, "g1", "inv_1", &[("A", Some(a)), ("Y", Some(y))]);
    });
    assert_eq!(
        expect(h.import(false), &SYN0516),
        "module top: net y is driven by instance g0 pin Y and by instance g1 pin Y"
    );
}

#[test]
fn a_loop_through_gates_is_syn0517() {
    let h = Hand::new(|t| {
        let m = t.add_module("top");
        t.set_top(Some(m)).unwrap();
        let n1 = net(t, m, "n1");
        let n2 = net(t, m, "n2");
        port(t, m, "y", PortDir::Output, Some(n1));
        inst(t, m, "g0", "inv_1", &[("A", Some(n1)), ("Y", Some(n2))]);
        inst(t, m, "g1", "inv_1", &[("A", Some(n2)), ("Y", Some(n1))]);
    });
    assert_eq!(
        expect(h.import(false), &SYN0517),
        "module top: net n1 is read by the logic that drives it"
    );
}

#[test]
fn a_pin_the_cell_lacks_is_syn0521() {
    let h = Hand::new(|t| {
        let m = t.add_module("top");
        t.set_top(Some(m)).unwrap();
        let a = net(t, m, "a");
        port(t, m, "a", PortDir::Input, Some(a));
        inst(t, m, "g0", "inv_1", &[("Q", Some(a))]);
    });
    assert_eq!(
        expect(h.import(false), &SYN0521),
        "module top: instance g0 has a pin Q, which cell sky130_fd_sc_hd__inv_1 lacks"
    );
}

#[test]
fn an_inout_port_with_nothing_on_it_is_a_wire_of_its_own() {
    let h = Hand::new(|t| {
        let m = t.add_module("top");
        t.set_top(Some(m)).unwrap();
        let a = net(t, m, "a");
        port(t, m, "a", PortDir::Inout, Some(a));
    });
    let (ir, top) = h.import(false).unwrap_or_else(|d| panic!("{d:#?}"));
    assert_eq!(ir.inouts_of(top).len(), 1);
    let wires = ir.wires_of(top);
    assert_eq!(wires.len(), 1);
    assert_eq!(wires[0].name, "a");
    assert_eq!(wires[0].members.len(), 1);
}

#[test]
fn an_input_port_on_the_net_of_a_wire_is_syn0540() {
    let h = Hand::new(|t| {
        let m = t.add_module("top");
        t.set_top(Some(m)).unwrap();
        let a = net(t, m, "a");
        port(t, m, "a", PortDir::Inout, Some(a));
        port(t, m, "b", PortDir::Input, Some(a));
    });
    assert_eq!(
        expect(h.import(false), &SYN0540),
        "module top: the input port b is on the net a of a wire"
    );
}

#[test]
fn the_flat_import_refuses_a_wire_with_syn0541() {
    let h = Hand::new(|t| {
        let m = t.add_module("top");
        t.set_top(Some(m)).unwrap();
        let a = net(t, m, "a");
        port(t, m, "a", PortDir::Inout, Some(a));
    });
    assert_eq!(
        expect(h.import(true), &SYN0541),
        "module top: the import that flattens the hierarchy has no form for the wires of the module"
    );
}

#[test]
fn a_module_that_instantiates_itself_is_syn0522() {
    let h = Hand::new(|t| {
        let m = t.add_module("top");
        t.set_top(Some(m)).unwrap();
        t.add_inst(craft_db::ROOT_SCOPE, "u", m, MasterRef::Module(m))
            .unwrap();
    });
    assert_eq!(
        expect(h.import(false), &SYN0522),
        "module top instantiates itself"
    );
}

#[test]
fn a_design_without_a_library_set_is_refused() {
    let mut db = Db::new();
    let mut t = db.begin();
    let m = t.add_module("top");
    t.set_top(Some(m)).unwrap();
    let _ = t.commit("bare");
    let snap = db.snapshot();
    let errs = import(&snap.design, m, false).unwrap_err();
    assert_eq!(errs[0].code().as_str(), "SYN0507");
}

#[test]
fn a_long_chain_imports_without_recursion() {
    // 60 000 inverters in a row: the cone is followed with an explicit stack.
    const N: usize = 60_000;
    let h = Hand::new(|t| {
        let m = t.add_module("top");
        t.set_top(Some(m)).unwrap();
        let first = net(t, m, "x");
        port(t, m, "x", PortDir::Input, Some(first));
        let mut prev = first;
        for k in 0..N {
            let next = net(t, m, &format!("n{k}"));
            // Declared from the end to the start, so the reader meets the whole chain at once.
            inst(
                t,
                m,
                &format!("g{}", N - 1 - k),
                "inv_1",
                &[("A", Some(prev)), ("Y", Some(next))],
            );
            prev = next;
        }
        port(t, m, "y", PortDir::Output, Some(prev));
    });
    let (imp, top) = h.import(false).unwrap();
    // 60 000 inverters give a signal that is the complement of the input an even number of times.
    let cut = comb_cut(&imp, top);
    assert_eq!(cut.outputs.len(), 1);
    let (_, y) = cut.outputs[0];
    assert_eq!(y, cut.inputs[0].1);
}

#[test]
fn every_new_code_is_registered_once() {
    // SYN0519 and SYN0529 are retired and never reused: the codes of the wires are SYN0540 and
    // SYN0541, the open outputs of the self-check are SYN0542.
    for n in (514..=529).chain([540, 541, 542]) {
        let code = format!("SYN0{n}");
        let want = usize::from(n != 519 && n != 529);
        assert_eq!(
            CODES.iter().filter(|c| c.code.as_str() == code).count(),
            want,
            "{code}"
        );
    }
}

// ---- what a name does not decide ----------------------------------------------------------------

/// Replaces the instance `name` by an instance of `new_cell` with the same net on each pin; a
/// pin called `from` in `renames` gets the name `to`.
fn replace_cell(db: &mut Db, name: &str, new_cell: &str, renames: &[(&str, &str)]) {
    let mut t = db.begin();
    let d = t.design();
    let i = (0..d.insts.len())
        .find(|&i| *d.insts.alive.get(i) && d.inst_name(i) == name)
        .map_or_else(|| panic!("no instance {name}"), craft_core::id::InstId::new);
    let parent = *d.insts.parent.get(i.raw());
    let pins: Vec<(String, Option<NetId>)> = d
        .pins_of(i)
        .into_iter()
        .map(|p| {
            (
                d.name(*d.pins.port.get(p.raw())).to_owned(),
                *d.pins.net.get(p.raw()),
            )
        })
        .collect();
    t.delete_inst(i).unwrap();
    let n = t
        .add_inst(
            craft_db::ROOT_SCOPE,
            name,
            parent,
            MasterRef::LibCell(cell(new_cell)),
        )
        .unwrap();
    for (pin, net) in pins {
        let pin = renames
            .iter()
            .find(|r| r.0 == pin)
            .map_or(pin.as_str(), |r| r.1)
            .to_owned();
        let p = t.add_pin(n, &pin).unwrap();
        t.connect(p, net).unwrap();
    }
    let _ = t.commit("replace");
}

fn pin(ir_cell: &str, name: &str) -> u16 {
    pin_index(cell(ir_cell), name)
}

/// Cells of the RTL called like the names the mapper makes: a gate `g0`, a register
/// `sync_reg[0]` and a three-state buffer `x_tri`, beside logic that is mapped.
fn rtl_names() -> BitIr {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let clk = input(&mut ir, m, "clk", 0);
    let a = input(&mut ir, m, "a", 0);
    let b = input(&mut ir, m, "b", 0);
    let en = input(&mut ir, m, "en", 0);
    let (_, o) = ir
        .fixed_cell(
            m,
            cell("and2_1"),
            "g0",
            &[(pin("and2_1", "A"), a), (pin("and2_1", "B"), b)],
            &[pin("and2_1", "X")],
            None,
        )
        .unwrap();
    let (_, q) = ir
        .fixed_cell(
            m,
            cell("dfxtp_1"),
            "sync_reg[0]",
            &[(pin("dfxtp_1", "CLK"), clk), (pin("dfxtp_1", "D"), o[0])],
            &[pin("dfxtp_1", "Q")],
            None,
        )
        .unwrap();
    let (_, z) = ir
        .fixed_cell(
            m,
            cell("ebufn_1"),
            "x_tri",
            &[(pin("ebufn_1", "A"), q[0]), (pin("ebufn_1", "TE_B"), en)],
            &[pin("ebufn_1", "Z")],
            None,
        )
        .unwrap();
    let x = ir.xor(m, a, b, None).unwrap();
    let y = ir.and(m, x, z[0], None).unwrap();
    let r = ir.dff(m, dff_spec(clk, y), "r", None).unwrap().1;
    ir.add_output(m, "o0", 0, y).unwrap();
    ir.add_output(m, "o1", 0, z[0]).unwrap();
    ir.add_output(m, "o2", 0, r).unwrap();
    ir
}

#[test]
fn cells_of_the_rtl_called_like_mapped_names_are_cells() {
    // `g0` is a cell kept as it is and the gate of the mapper is `g0_`; `sync_reg[0]` is a
    // cell, not the register `sync[0]`; `x_tri` is a cell, not a three-state port.
    let ir = rtl_names();
    let db = mapped(&ir);
    let names: BTreeSet<String> = {
        let snap = db.snapshot();
        let d = &snap.design;
        (0..d.insts.len())
            .filter(|&i| *d.insts.alive.get(i))
            .map(|i| d.inst_name(i).into_owned())
            .collect()
    };
    for n in ["g0", "sync_reg[0]", "x_tri", "r_reg"] {
        assert!(names.contains(n), "{n} in {names:?}");
    }
    assert!(names.contains("g0_"), "{names:?}");
    ok(&ir);
}

#[test]
fn a_cell_kept_as_it_is_with_another_master_is_syn0526() {
    let ir = rtl_names();
    let mut db = mapped(&ir);
    replace_cell(&mut db, "g0", "or2_1", &[]);
    let snap = db.snapshot();
    let errs = failed(check(&ir, &snap.design), "or2 for and2 passed");
    assert_eq!(*errs[0].code(), SYN0526, "{errs:?}");
    assert_eq!(
        errs[0].message,
        "stage `map`: module top: cell g0 is sky130_fd_sc_hd__and2_1 in the Bit IR and sky130_fd_sc_hd__or2_1 in the netlist"
    );
}

#[test]
fn a_library_clock_gate_with_another_master_is_syn0526() {
    let ir = everything();
    let mut db = mapped(&ir);
    replace_cell(&mut db, "u_icg", "dlclkp_2", &[]);
    let snap = db.snapshot();
    let errs = failed(check(&ir, &snap.design), "dlclkp_2 for dlclkp_1 passed");
    assert_eq!(*errs[0].code(), SYN0526, "{errs:?}");
    assert!(
        errs[0].message.ends_with(
            "cell u_icg is sky130_fd_sc_hd__dlclkp_1 in the Bit IR and sky130_fd_sc_hd__dlclkp_2 in the netlist"
        ),
        "{}",
        errs[0].message
    );
}

#[test]
fn an_instance_of_another_module_is_syn0527() {
    // `leaf` and `leaf2` have the same ports.
    let mut ir = BitIr::new();
    let mut leaves = Vec::new();
    for name in ["leaf", "leaf2"] {
        let l = ir.add_module(name);
        let x = input(&mut ir, l, "x", 0);
        ir.add_output(l, "y", 0, x.not()).unwrap();
        leaves.push(l);
    }
    let top = ir.add_module("top");
    let a = input(&mut ir, top, "a", 0);
    let (_, y0) = ir.inst(top, leaves[0], "u0", &[a]).unwrap();
    let (_, y1) = ir.inst(top, leaves[1], "u1", &[a]).unwrap();
    ir.add_output(top, "o", 0, y0[0]).unwrap();
    ir.add_output(top, "o", 1, y1[0]).unwrap();
    ok(&ir);
    let mut db = mapped(&ir);
    {
        let mut t = db.begin();
        let d = t.design();
        let leaf = module_id(d, "leaf");
        let u1 = (0..d.insts.len())
            .find(|&i| *d.insts.alive.get(i) && d.inst_name(i) == "u1")
            .map(craft_core::id::InstId::new)
            .unwrap();
        t.set_master(u1, MasterRef::Module(leaf)).unwrap();
        let _ = t.commit("edit");
    }
    let snap = db.snapshot();
    let errs = failed(check(&ir, &snap.design), "the wrong module passed");
    assert_eq!(*errs[0].code(), SYN0527, "{errs:?}");
    assert_eq!(
        errs[0].message,
        "stage `map`: module top: instance u1 is of module leaf2 in the Bit IR and of module leaf in the netlist"
    );
}

#[test]
fn a_swapped_sequential_master_fails() {
    // The register that resets asynchronously becomes one that sets: same pins but one.
    let ir = everything();
    let mut db = mapped(&ir);
    replace_cell(&mut db, "areset_reg[1]", "dfstp_1", &[("RESET_B", "SET_B")]);
    let snap = db.snapshot();
    let errs = failed(check(&ir, &snap.design), "dfstp for dfrtp passed");
    assert_eq!(errs[0].code().as_str(), "CHK0001", "{errs:?}");
}

// ---- the ports of a module ---------------------------------------------------------------------

type Row = (u32, String, Option<i32>, PortDir, Option<NetId>);

/// Deletes the ports of `module` and adds them again, in reverse order, then `extra` output
/// ports on the net of its first output.
fn rebuild_ports(db: &mut Db, module: &str, extra: &[&str]) {
    let mut t = db.begin();
    let d = t.design();
    let m = module_id(d, module);
    let rows: Vec<Row> = (0..d.ports.len())
        .filter(|&p| *d.ports.alive.get(p) && *d.ports.module.get(p) == m)
        .map(|p| {
            let id = craft_core::id::PortId::new(p);
            (
                p,
                d.name(*d.ports.name.get(p)).to_owned(),
                d.ports.bit_of(id),
                *d.ports.dir.get(p),
                d.ports.net_of(id),
            )
        })
        .collect();
    for r in &rows {
        t.delete_port(craft_core::id::PortId::new(r.0)).unwrap();
    }
    for (_, name, bit, dir, net) in rows.iter().rev() {
        let p = t.add_port(m, name, *bit, *dir).unwrap();
        t.connect_port(p, *net).unwrap();
    }
    let out_net = rows
        .iter()
        .find(|r| r.3 == PortDir::Output)
        .and_then(|r| r.4);
    for name in extra {
        let p = t.add_port(m, name, None, PortDir::Output).unwrap();
        t.connect_port(p, out_net).unwrap();
    }
    let _ = t.commit("ports");
}

#[test]
fn instance_pins_are_read_by_port_name_not_by_the_order_of_the_ports() {
    // The ports of `mix` are declared in the opposite order; the instance connects each by
    // name, so the netlist is still the Bit IR.
    let ir = everything();
    let mut db = mapped(&ir);
    rebuild_ports(&mut db, "mix", &[]);
    let snap = db.snapshot();
    check(&ir, &snap.design).unwrap_or_else(|d| panic!("{d:#?}"));
}

#[test]
fn another_port_list_is_syn0528() {
    let ir = everything();
    let mut db = mapped(&ir);
    rebuild_ports(&mut db, "mix", &["extra"]);
    let snap = db.snapshot();
    let errs = failed(check(&ir, &snap.design), "an extra port passed");
    assert_eq!(*errs[0].code(), SYN0528, "{errs:?}");
    assert!(
        errs[0]
            .message
            .starts_with("stage `map`: module mix: the Bit IR has 7 ports and the netlist 8;"),
        "{}",
        errs[0].message
    );
}

#[test]
fn an_extra_instance_pin_is_syn0521() {
    let ir = everything();
    let mut db = mapped(&ir);
    {
        let mut t = db.begin();
        let d = t.design();
        let u = (0..d.insts.len())
            .find(|&i| *d.insts.alive.get(i) && d.inst_name(i) == "u_mix")
            .map(craft_core::id::InstId::new)
            .unwrap();
        let top = module_id(t.design(), "top");
        let n = net(&mut t, top, "spare");
        let p = t.add_pin(u, "spare").unwrap();
        t.connect(p, Some(n)).unwrap();
        let _ = t.commit("edit");
    }
    let snap = db.snapshot();
    let errs = failed(check(&ir, &snap.design), "an extra pin passed");
    assert_eq!(*errs[0].code(), SYN0521, "{errs:?}");
    assert_eq!(
        errs[0].message,
        "module top: instance u_mix has a pin spare, which module mix lacks"
    );
}

// ---- cells the import reads as exactly what they are --------------------------------------------

#[test]
fn a_three_state_cell_called_like_a_gate_is_syn0514() {
    let h = Hand::new(|t| {
        let m = t.add_module("top");
        t.set_top(Some(m)).unwrap();
        inst(t, m, "g0", "ebufn_1", &[]);
    });
    assert_eq!(
        expect(h.import(false), &SYN0514),
        "module top: the import cannot read instance g0 of cell sky130_fd_sc_hd__ebufn_1: its output is three-state"
    );
}

#[test]
fn a_cell_with_two_outputs_called_like_a_gate_is_read_as_a_gate() {
    // A half adder named like a gate is logic, whatever the mapper may choose: with no input
    // connected the first thing the import finds is the open input.
    let h = Hand::new(|t| {
        let m = t.add_module("top");
        t.set_top(Some(m)).unwrap();
        inst(t, m, "g0", "ha_1", &[]);
    });
    assert_eq!(
        expect(h.import(false), &SYN0515),
        "module top: pin A of instance g0 (cell sky130_fd_sc_hd__ha_1) is not connected"
    );
}

/// A half adder named `g0` with its outputs on the nets of `cout` and, unless `open_sum`, `sum`
/// (ports `c` and `s`); `swap` puts the carry on the pin SUM and the sum on the pin COUT.
fn half_adder_netlist(open_sum: bool, swap: bool) -> Hand {
    Hand::new(move |t| {
        let m = t.add_module("top");
        t.set_top(Some(m)).unwrap();
        let (a, b) = (net(t, m, "a"), net(t, m, "b"));
        let (s, c) = (net(t, m, "s"), net(t, m, "c"));
        port(t, m, "a", PortDir::Input, Some(a));
        port(t, m, "b", PortDir::Input, Some(b));
        port(t, m, "c", PortDir::Output, Some(c));
        let (cout, sum) = if swap {
            ("SUM", "COUT")
        } else {
            ("COUT", "SUM")
        };
        let mut pins = vec![("A", Some(a)), ("B", Some(b)), (cout, Some(c))];
        if !open_sum {
            port(t, m, "s", PortDir::Output, Some(s));
            pins.push((sum, Some(s)));
        }
        inst(t, m, "g0", "ha_1", &pins);
    })
}

/// The Bit IR of the half adder: `c = a & b` and, unless `open_sum`, `s = a ^ b`.
fn half_adder_ir(open_sum: bool) -> BitIr {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let a = input(&mut ir, m, "a", 0);
    let b = input(&mut ir, m, "b", 0);
    let c = ir.and(m, a, b, None).unwrap();
    ir.add_output(m, "c", 0, c).unwrap();
    if !open_sum {
        let s = ir.xor(m, a, b, None).unwrap();
        ir.add_output(m, "s", 0, s).unwrap();
    }
    ir
}

#[test]
fn both_outputs_of_a_gate_with_two_outputs_are_logic_and_an_open_one_is_skipped() {
    for open_sum in [false, true] {
        let h = half_adder_netlist(open_sum, false);
        let snap = h.db.snapshot();
        check(&half_adder_ir(open_sum), &snap.design)
            .unwrap_or_else(|d| panic!("open_sum {open_sum}: {d:#?}"));
    }
}

#[test]
fn the_outputs_of_a_gate_with_two_outputs_are_not_exchangeable() {
    // The carry on the pin SUM is a different function: the check must say so, which also
    // shows that the pass above compares both outputs.
    for open_sum in [false, true] {
        let h = half_adder_netlist(open_sum, true);
        let snap = h.db.snapshot();
        let errs = failed(
            check(&half_adder_ir(open_sum), &snap.design),
            "swapped outputs passed",
        );
        assert!(errs.iter().any(|d| *d.code() == CHK0001), "{errs:#?}");
    }
}

/// A register cell `cell` with `Q` and `Q_N` on the nets `q` and `qn` (the same net when `short`).
fn two_outputs(cell_name: &str, pin_a: &str, short: bool) -> Hand {
    Hand::new(|t| {
        let m = t.add_module("top");
        t.set_top(Some(m)).unwrap();
        let clk = net(t, m, "clk");
        let d = net(t, m, "d");
        let q = net(t, m, "q");
        let qn = if short { q } else { net(t, m, "qn") };
        port(t, m, "clk", PortDir::Input, Some(clk));
        port(t, m, "d", PortDir::Input, Some(d));
        port(t, m, "q", PortDir::Output, Some(q));
        if !short {
            port(t, m, "qn", PortDir::Output, Some(qn));
        }
        inst(
            t,
            m,
            "q_reg",
            cell_name,
            &[
                (pin_a, Some(clk)),
                ("D", Some(d)),
                ("Q", Some(q)),
                ("Q_N", Some(qn)),
            ],
        );
    })
}

#[test]
fn a_short_between_the_two_outputs_of_a_flop_is_syn0516() {
    // `Q` and `Q_N` on one net: the import reads both outputs and a short is not skipped.
    let h = two_outputs("dfxbp_1", "CLK", true);
    assert_eq!(
        expect(h.import(false), &SYN0516),
        "module top: net q is driven by instance q_reg pin Q_N and by instance q_reg pin Q"
    );
}

#[test]
fn the_complement_output_of_a_flop_is_the_negated_stored_value() {
    // `qn` is the stored value negated: a netlist that reads both outputs imports, and the
    // complement is not the stored value itself.
    let h = two_outputs("dfxbp_1", "CLK", false);
    let (ir, m) = h.import(false).unwrap();
    let outs: Vec<(String, Lit)> = ir
        .ports_of(m)
        .into_iter()
        .map(|p| ir.port_info(p))
        .filter(|i| i.dir == craft_bit::BitPortDir::Out)
        .map(|i| (ir.str(i.name).to_owned(), Lit::from_raw(i.driver)))
        .collect();
    let find = |name: &str| outs.iter().find(|(n, _)| n == name).unwrap().1;
    assert_eq!(find("qn"), find("q").not(), "{outs:?}");
}

#[test]
fn a_second_output_of_a_latch_is_syn0514() {
    // The import reads only the stored value of a latch.
    let h = two_outputs("dlxbp_1", "GATE", false);
    assert_eq!(
        expect(h.import(false), &SYN0514),
        "module top: the import cannot read instance q_reg of cell sky130_fd_sc_hd__dlxbp_1: its output pin Q_N is connected, and the import reads only pin Q"
    );
}

#[test]
fn an_open_enable_of_a_three_state_buffer_is_syn0515() {
    let h = Hand::new(|t| {
        let m = t.add_module("top");
        t.set_top(Some(m)).unwrap();
        let a = net(t, m, "a");
        let z = net(t, m, "z");
        port(t, m, "a", PortDir::Input, Some(a));
        port(t, m, "z", PortDir::Output, Some(z));
        inst(
            t,
            m,
            "z_tri",
            "ebufn_1",
            &[("A", Some(a)), ("TE_B", None), ("Z", Some(z))],
        );
    });
    assert_eq!(
        expect(h.import(false), &SYN0515),
        "module top: pin TE_B of instance z_tri (cell sky130_fd_sc_hd__ebufn_1) is not connected"
    );
}

#[test]
fn a_cell_output_on_a_constant_net_is_syn0516() {
    let h = Hand::new(|t| {
        let m = t.add_module("top");
        t.set_top(Some(m)).unwrap();
        let a = net(t, m, "a");
        port(t, m, "a", PortDir::Input, Some(a));
        let zero = t.add_const_net(m, false).unwrap();
        port(t, m, "y", PortDir::Output, Some(zero));
        inst(t, m, "g5", "inv_1", &[("A", Some(a)), ("Y", Some(zero))]);
    });
    assert_eq!(
        expect(h.import(false), &SYN0516),
        "module top: net <const0> is tied to 0 and is driven by instance g5 pin Y"
    );
}

#[test]
fn an_output_the_solver_cannot_decide_is_a_warning_and_a_count() {
    // No conflict is allowed, so the equality of the two forms of the counter cannot be proved.
    let ir = counter();
    let db = mapped(&ir);
    let snap = db.snapshot();
    let tight = CheckOpts {
        budget: Budget::conflicts(0),
        ..opts()
    };
    let c = check_netlist(&ir, &snap.design, &tight, &Job::default())
        .unwrap_or_else(|d| panic!("{d:#?}"));
    assert!(c.unproved > 0 && c.unproved <= c.outputs, "{c:?}");
    let n = c.notes.len() - 1;
    assert_eq!(n as u64, c.unproved);
    for w in &c.notes[..n] {
        assert_eq!(w.code().as_str(), "CHK0002", "{w:?}");
        assert!(
            w.message.starts_with("stage `map`: module top: output `")
                && w.message
                    .ends_with("is undecided within the conflict budget"),
            "{}",
            w.message
        );
    }
    let last = &c.notes[n];
    assert_eq!(*last.code(), SYN0542, "{last:?}");
    assert_eq!(
        last.message,
        format!(
            "stage `map`: {n} of {} outputs are not proved equal to the Bit IR within the budgets (`sat.inproc_conflicts`, `check.escalation_conflicts`), and none differs on the patterns; the netlist is used",
            c.outputs
        )
    );
}

/// `y = a ^ b ^ c` built from ANDs (so the XOR cells that map it do not hash onto it), and
/// 600 outputs `o[k] = a & i[k]`: input `a` has more fanouts than local matching follows from
/// a cut point (`sc_check::local::MAX_EDGES`).
fn wide_fanout() -> BitIr {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let a = input(&mut ir, m, "a", 0);
    let b = input(&mut ir, m, "b", 0);
    let c = input(&mut ir, m, "c", 0);
    let i: Vec<Lit> = (0..600).map(|k| input(&mut ir, m, "i", k)).collect();
    for (k, &i) in (0..).zip(&i) {
        let o = ir.and(m, a, i, None).unwrap();
        ir.add_output(m, "o", k, o).unwrap();
    }
    let xor = |ir: &mut BitIr, x: Lit, z: Lit| {
        let l = ir.and(m, x, z.not(), None).unwrap();
        let r = ir.and(m, x.not(), z, None).unwrap();
        ir.and(m, l.not(), r.not(), None).unwrap().not()
    };
    let ab = xor(&mut ir, a, b);
    let y = xor(&mut ir, ab, c);
    ir.add_output(m, "y", 0, y).unwrap();
    ir
}

#[test]
fn the_cover_hints_decide_what_the_budget_leaves_open() {
    // No conflict is allowed, with the reduction, local matching and the member search of
    // The stage `map`: local matching gives up on the fanouts of `a`, so the outputs stay open.
    // With the literal table of the mapping as hints, each cell output is asked first against
    // the literal it was written for, over cell inputs already merged, and proved by its
    // truth table.
    let ir = wide_fanout();
    let mut db = new_db();
    let mut t = db.begin();
    let out = map_design(&ir, match_lib(), libs(), &MapOpts::default(), &mut t)
        .unwrap_or_else(|d| panic!("{d:#?}"));
    let _ = t.commit("map");
    let snap = db.snapshot();
    let tight = CheckOpts {
        budget: Budget::conflicts(0),
        members: sc_check::MEMBER_TRIES,
        local: true,
        ..opts()
    };
    let none = |_, _| {};
    let open = check_netlist_with(&ir, &snap.design, None, &tight, &Job::default(), &none)
        .unwrap_or_else(|d| panic!("{d:#?}"));
    assert!(open.unproved > 0, "{open:?}");
    let hinted = check_netlist_with(
        &ir,
        &snap.design,
        Some(&out.stats.lit_nets),
        &tight,
        &Job::default(),
        &none,
    )
    .unwrap_or_else(|d| panic!("{d:#?}"));
    assert_eq!(hinted.unproved, 0, "{:?}", hinted.notes);
}

#[test]
fn a_wrong_cover_table_never_passes_a_wrong_netlist() {
    // A rotated table (each net hinted with the literal of the next net) on the right
    // netlist: the hints are refuted and the netlist is still proved equal. Then one gate
    // gets another master: its own entry of the true table is now a wrong hint, and with
    // either table the check still finds the difference (`CHK0001`).
    let ir = counter();
    let mut db = new_db();
    let mut t = db.begin();
    let out = map_design(&ir, match_lib(), libs(), &MapOpts::default(), &mut t)
        .unwrap_or_else(|d| panic!("{d:#?}"));
    let _ = t.commit("map");
    let right = out.stats.lit_nets.clone();
    let mut rotated = right.clone();
    for m in &mut rotated.modules {
        let lits: Vec<Lit> = m.nets.iter().map(|e| e.0).collect();
        for (k, e) in m.nets.iter_mut().enumerate() {
            e.0 = lits[(k + 1) % lits.len()];
        }
    }
    let none = |_, _| {};
    let snap = db.snapshot();
    check_netlist_with(
        &ir,
        &snap.design,
        Some(&rotated),
        &opts(),
        &Job::default(),
        &none,
    )
    .unwrap_or_else(|d| panic!("{d:#?}"));
    let mut t = db.begin();
    let d = t.design();
    let target = (0..d.insts.len())
        .find_map(|i| {
            if !*d.insts.alive.get(i) {
                return None;
            }
            let MasterRef::LibCell(c) = *d.insts.master.get(i) else {
                return None;
            };
            let n = d.inst_name(i);
            (n.starts_with('g') && other(&libs().master(c).name).is_some())
                .then(|| (craft_core::id::InstId::new(i), c))
        })
        .expect("a two-input gate");
    let new = cell(other(&libs().master(target.1).name).unwrap());
    t.set_master(target.0, MasterRef::LibCell(new)).unwrap();
    let _ = t.commit("edit");
    let snap = db.snapshot();
    for table in [&right, &rotated] {
        let errs = failed(
            check_netlist_with(
                &ir,
                &snap.design,
                Some(table),
                &opts(),
                &Job::default(),
                &none,
            ),
            "a wrong netlist passed with hints",
        );
        assert_eq!(errs[0].code().as_str(), "CHK0001", "{errs:?}");
    }
}

/// A register file of 1024 one-bit words with a write enable per word (`we` and the decoded
/// write address) and one read port, the multiplexer tree of the words by the read address.
/// The write data `wd` reads into the data pin of every word, more fanouts than local matching
/// follows from a point (`sc_check::local::MAX_EDGES`).
fn register_file() -> BitIr {
    const ABITS: u32 = 10;
    let mut ir = BitIr::new();
    let m = ir.add_module("rf");
    let clk = input(&mut ir, m, "clk", 0);
    let we = input(&mut ir, m, "we", 0);
    let wd = input(&mut ir, m, "wd", 0);
    let wa: Vec<Lit> = (0..ABITS).map(|i| input(&mut ir, m, "wa", i)).collect();
    let ra: Vec<Lit> = (0..ABITS).map(|i| input(&mut ir, m, "ra", i)).collect();
    let mut q = Vec::new();
    for w in 0..1u32 << ABITS {
        let mut en = we;
        for (i, &a) in (0..).zip(&wa) {
            let bit = if (w >> i) & 1 == 1 { a } else { a.not() };
            en = ir.and(m, en, bit, None).unwrap();
        }
        let spec = DffSpec {
            en: Some(en),
            ..dff_spec(clk, wd)
        };
        q.push(ir.dff(m, spec, &format!("mem[{w}]"), None).unwrap().1);
    }
    let mut level = q;
    for &s in &ra {
        level = level
            .chunks(2)
            .map(|p| {
                let hi = ir.and(m, s, p[1], None).unwrap();
                let lo = ir.and(m, s.not(), p[0], None).unwrap();
                ir.and(m, hi.not(), lo.not(), None).unwrap().not()
            })
            .collect();
    }
    ir.add_output(m, "rd", 0, level[0]).unwrap();
    ir
}

#[test]
fn the_folded_register_pins_close_without_a_conflict() {
    // No conflict is allowed. The data pin of each word folds its enable on both sides, into
    // nodes that the literal table of the mapping does not name, and local matching gives up
    // on the fanouts of `wd`. The fold has the same structure on both sides over the enable,
    // the data and the register output, all merged by the table, so hashing merges it.
    let ir = register_file();
    let mut db = new_db();
    let mut t = db.begin();
    let out = map_design(&ir, match_lib(), libs(), &MapOpts::default(), &mut t)
        .unwrap_or_else(|d| panic!("{d:#?}"));
    let _ = t.commit("map");
    let snap = db.snapshot();
    let tight = CheckOpts {
        budget: Budget::conflicts(0),
        members: sc_check::MEMBER_TRIES,
        local: true,
        ..opts()
    };
    let none = |_, _| {};
    check_netlist_with(
        &ir,
        &snap.design,
        Some(&out.stats.lit_nets),
        &tight,
        &Job::default(),
        &none,
    )
    .unwrap_or_else(|d| panic!("{d:#?}"));
}

#[test]
fn ports_declared_in_any_order_keep_their_positions() {
    // Inputs `a[0]`, `b`, `a[1]` in that order: a name-grouped order would put `b` last and
    // pair the pins of the instance with the wrong signals.
    let mut ir = BitIr::new();
    let leaf = ir.add_module("leaf");
    let a0 = input(&mut ir, leaf, "a", 0);
    let b = input(&mut ir, leaf, "b", 0);
    let a1 = input(&mut ir, leaf, "a", 1);
    let and = ir.and(leaf, a0, b.not(), None).unwrap();
    let y = ir.xor(leaf, and, a1, None).unwrap();
    ir.add_output(leaf, "y", 0, y).unwrap();
    let top = ir.add_module("top");
    let x: Vec<Lit> = (0..3).map(|i| input(&mut ir, top, "x", i)).collect();
    let (_, out) = ir.inst(top, leaf, "u", &[x[0], x[1], x[2]]).unwrap();
    ir.add_output(top, "o", 0, out[0]).unwrap();
    ok(&ir);
}

// ---- the constructs the Bit IR cannot hold ---------------------------------------------------------

#[test]
fn a_negative_port_bit_is_syn0520() {
    let h = Hand::new(|t| {
        let m = t.add_module("top");
        t.set_top(Some(m)).unwrap();
        let p = t.add_port(m, "a", Some(-3), PortDir::Input).unwrap();
        t.connect_port(p, None).unwrap();
    });
    assert_eq!(
        expect(h.import(false), &SYN0520),
        "module top: port a[-3] has a negative bit index"
    );
}

#[test]
fn a_three_state_output_read_as_a_signal_is_syn0523() {
    let h = Hand::new(|t| {
        let m = t.add_module("top");
        t.set_top(Some(m)).unwrap();
        let a = net(t, m, "a");
        let en = net(t, m, "en");
        let z = net(t, m, "z");
        let y = net(t, m, "y");
        port(t, m, "a", PortDir::Input, Some(a));
        port(t, m, "en", PortDir::Input, Some(en));
        port(t, m, "y", PortDir::Output, Some(y));
        inst(
            t,
            m,
            "z_tri",
            "ebufn_1",
            &[("A", Some(a)), ("TE_B", Some(en)), ("Z", Some(z))],
        );
        inst(t, m, "g0", "inv_1", &[("A", Some(z)), ("Y", Some(y))]);
    });
    assert_eq!(
        expect(h.import(false), &SYN0523),
        "module top: net z is driven by a three-state cell and read as a signal"
    );
}

#[test]
fn a_three_state_port_in_a_flattened_module_is_syn0524() {
    let h = Hand::new(|t| {
        let child = t.add_module("child");
        let a = net(t, child, "a");
        let en = net(t, child, "en");
        let z = net(t, child, "z");
        port(t, child, "a", PortDir::Input, Some(a));
        port(t, child, "en", PortDir::Input, Some(en));
        port(t, child, "z", PortDir::Output, Some(z));
        inst(
            t,
            child,
            "z_tri",
            "ebufn_1",
            &[("A", Some(a)), ("TE_B", Some(en)), ("Z", Some(z))],
        );
        let top = t.add_module("top");
        t.set_top(Some(top)).unwrap();
        let ta = net(t, top, "a");
        let ten = net(t, top, "en");
        let ty = net(t, top, "y");
        port(t, top, "a", PortDir::Input, Some(ta));
        port(t, top, "en", PortDir::Input, Some(ten));
        port(t, top, "y", PortDir::Output, Some(ty));
        let u = t
            .add_inst(craft_db::ROOT_SCOPE, "u", top, MasterRef::Module(child))
            .unwrap();
        for (name, n) in [("a", ta), ("en", ten), ("z", ty)] {
            let p = t.add_pin_bit(u, name, None).unwrap();
            t.connect(p, Some(n)).unwrap();
        }
    });
    // Kept, the hierarchy cannot be instantiated either (the Bit IR refuses an instance of a
    // module with a three-state port); flattened, the port cannot be inlined.
    assert_eq!(
        expect(h.import(true), &SYN0524),
        "module child: port z is driven by a three-state cell, and the module is flattened into its parent"
    );
}

#[test]
fn an_inout_pin_of_a_cell_joins_the_wire_of_its_net_and_a_gate_on_it_is_syn0540() {
    let build = |gate_on_wire: bool| {
        Hand::with_db(new_db_with(libs_with_an_inout_pin()), |t| {
            let m = t.add_module("top");
            t.set_top(Some(m)).unwrap();
            let a = net(t, m, "a");
            let b = net(t, m, "b");
            let x = net(t, m, "x");
            port(t, m, "a", PortDir::Input, Some(a));
            port(t, m, "b", PortDir::Inout, Some(b));
            port(t, m, "x", PortDir::Output, Some(x));
            // `and2_1` has the pin `B` as an inout pin in this library.
            let name = if gate_on_wire { "g0" } else { "u_and" };
            inst(
                t,
                m,
                name,
                "and2_1",
                &[("A", Some(a)), ("B", Some(b)), ("X", Some(x))],
            );
        })
    };
    let h = build(false);
    let (ir, top) = h.import(false).unwrap_or_else(|d| panic!("{d:#?}"));
    let wires = ir.wires_of(top);
    assert_eq!(wires.len(), 1);
    assert_eq!(wires[0].name, "b");
    assert!(matches!(
        wires[0].members[..],
        [
            craft_bit::WireMember::Port(_),
            craft_bit::WireMember::CellPin { .. }
        ]
    ));
    // The same instance under the name of a gate is logic on the net of the wire.
    let h = build(true);
    let msg = expect(h.import(false), &SYN0540);
    assert!(
        msg.starts_with(
            "module top: instance g0 (cell sky130_fd_sc_hd__and2_1) is logic on the net b"
        ),
        "{msg}"
    );
}

#[test]
fn the_supply_pins_of_a_cell_kept_as_it_is_may_be_connected() {
    // The same cell, with `VPWR`, `VGND`, `VPB` and `VNB` on nets of the module.
    let ir = rtl_names();
    let mut db = mapped(&ir);
    {
        let mut t = db.begin();
        let d = t.design();
        let g0 = (0..d.insts.len())
            .find(|&i| *d.insts.alive.get(i) && d.inst_name(i) == "g0")
            .map_or_else(|| panic!("no g0"), craft_core::id::InstId::new);
        let top = module_id(d, "top");
        let vdd = net(&mut t, top, "vdd");
        let vss = net(&mut t, top, "vss");
        for (pin, n) in [("VPWR", vdd), ("VPB", vdd), ("VGND", vss), ("VNB", vss)] {
            let p = t.add_pin(g0, pin).unwrap();
            t.connect(p, Some(n)).unwrap();
        }
        let _ = t.commit("supply");
    }
    let snap = db.snapshot();
    check(&ir, &snap.design).unwrap_or_else(|d| panic!("{d:#?}"));
}

/// A tie cell is a constant: `synth.check` reads the netlist after the stage `ties`.
fn tie_design(pin: &str) -> (BitIr, Hand) {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let a = input(&mut ir, m, "a", 0);
    ir.add_output(m, "z", 0, a).unwrap();
    ir.add_output(m, "y", 0, Lit::FALSE).unwrap();
    let h = Hand::new(|t| {
        let m = t.add_module("top");
        t.set_top(Some(m)).unwrap();
        let a = net(t, m, "a");
        let z = net(t, m, "z");
        let y = net(t, m, "y");
        port(t, m, "a", PortDir::Input, Some(a));
        port(t, m, "z", PortDir::Output, Some(z));
        port(t, m, "y", PortDir::Output, Some(y));
        inst(t, m, "g0", "buf_1", &[("A", Some(a)), ("X", Some(z))]);
        inst(t, m, "tie_lo_0", "conb_1", &[(pin, Some(y))]);
    });
    (ir, h)
}

#[test]
fn a_tie_cell_is_a_constant_net() {
    let (ir, h) = tie_design("LO");
    let snap = h.db.snapshot();
    check(&ir, &snap.design).unwrap_or_else(|d| panic!("{d:#?}"));
    // The wrong constant is a difference, not a cut input without a partner.
    let (ir, h) = tie_design("HI");
    let snap = h.db.snapshot();
    let errs = failed(check(&ir, &snap.design), "a tie to 1 passed as 0");
    assert_eq!(errs.len(), 1, "{errs:#?}");
    assert_eq!(*errs[0].code(), CHK0001, "{errs:#?}");
    assert_eq!(
        errs[0].message,
        "stage `map`: module top: output `y[0]` differs; counterexample: a[0]=1"
    );
}

// ---- the flat view of a mapped hierarchy ----------------------------------------------------

#[test]
fn the_self_check_still_pairs_after_the_flatten() {
    let ir = two_levels();
    let mut db = mapped(&ir);
    let mut t = db.begin();
    let f = craft_db::flatten(&mut t).unwrap();
    let _ = t.commit("flatten");
    assert_eq!((f.scopes, f.modules), (2, 1));
    let flat = db.snapshot().design;
    // The flat view has one module and cannot pair with the two modules of the Bit IR; the
    // hierarchy rebuilt from the record pairs, module by module, as the mapped netlist did.
    let hier = craft_db::unflatten(&flat).unwrap();
    check(&ir, &hier).unwrap_or_else(|d| panic!("{d:#?}"));
    // A cell of one scope changed after the flatten is told apart: its scope gets a module
    // the Bit IR does not have.
    let victim = (0..flat.insts.len())
        .find(|&i| *flat.insts.alive.get(i) && flat.inst_name(i).starts_with("u1/"))
        .map(craft_core::id::InstId::new)
        .unwrap();
    let MasterRef::LibCell(old) = *flat.insts.master.get(victim.raw()) else {
        panic!("not a cell")
    };
    let other = [
        cell("dfxtp_1"),
        cell("and2_1"),
        cell("inv_1"),
        cell("buf_1"),
    ]
    .into_iter()
    .find(|&c| c != old)
    .unwrap();
    let mut t = db.begin();
    t.set_master(victim, MasterRef::LibCell(other)).unwrap();
    let _ = t.commit("change");
    let changed = craft_db::unflatten(&db.snapshot().design).unwrap();
    let errs = failed(check(&ir, &changed), "a changed cell must not pair");
    assert_eq!(errs.len(), 1, "{errs:#?}");
    assert_eq!(errs[0].code().as_str(), "SYN0521");
    assert_eq!(
        errs[0].message,
        "module leaf_1: instance r_reg[0] has a pin CLK, which cell sky130_fd_sc_hd__and2_1 lacks"
    );
}

#[test]
fn a_flop_with_a_synchronous_reset_pin_reads_back_in_both_priorities() {
    // Registers with an enable and a synchronous reset, the reset winning over the enable and
    // acting under it (`x & en`), on a library whose only cheap flop has both on pins. The
    // netlist reads back equal, and each input pin of that flop, moved to another net, is a
    // difference.
    for en_first in [false, true] {
        let set = libs_with_a_sync_reset_flop(en_first);
        let lib = sc_synth::MatchLib::new(&set, &sc_synth::DontUse::none()).unwrap();
        let mut ir = BitIr::new();
        let m = ir.add_module("top");
        let clk = input(&mut ir, m, "clk", 0);
        let (en, r, x, other) = (
            input(&mut ir, m, "en", 0),
            input(&mut ir, m, "r", 0),
            input(&mut ir, m, "x", 0),
            input(&mut ir, m, "o", 0),
        );
        let ds = [input(&mut ir, m, "d", 0), input(&mut ir, m, "d", 1)];
        let gated = ir.and(m, x, en, None).unwrap();
        for (i, ctl) in [r, gated].into_iter().enumerate() {
            let d = ds[i];
            let spec = DffSpec {
                en: Some(en),
                sync_ctrl: Some((ctl, SetReset::Reset)),
                ..dff_spec(clk, d)
            };
            let (_, q) = ir.dff(m, spec, &format!("q[{i}]"), None).unwrap();
            ir.add_output(m, "q", u32::try_from(i).unwrap(), q).unwrap();
        }
        let mut db = new_db_with(&set);
        let mut t = db.begin();
        let out = map_design(&ir, &lib, &set, &MapOpts::default(), &mut t)
            .unwrap_or_else(|d| panic!("{d:#?}"));
        let _ = t.commit("map");
        assert_eq!(
            out.builds.sync_pin, 2,
            "en_first {en_first}: {:?}",
            out.builds
        );
        let snap = db.snapshot();
        check(&ir, &snap.design).unwrap_or_else(|d| panic!("en_first {en_first}: {d:#?}"));
        let d = &snap.design;
        let top = module_id(d, "top");
        let to = (0..d.nets.len())
            .find(|&n| *d.nets.alive.get(n) && *d.nets.parent.get(n) == top && d.net_name(n) == "o")
            .map(NetId::new)
            .unwrap();
        let mut targets = Vec::new();
        for i in 0..d.insts.len() {
            let MasterRef::LibCell(c) = *d.insts.master.get(i) else {
                continue;
            };
            if !*d.insts.alive.get(i) || !set.master(c).name.ends_with("dfbbp_1") {
                continue;
            }
            for p in d.pins_of(craft_core::id::InstId::new(i)) {
                let name = d.name(*d.pins.port.get(p.raw())).to_owned();
                if ["D", "RESET_B", "SET_B", "CLK"].contains(&name.as_str()) {
                    targets.push((p, name));
                }
            }
        }
        assert_eq!(targets.len(), 8);
        drop(snap);
        for (pin, name) in targets {
            let mut t = db.begin();
            t.connect(pin, Some(to)).unwrap();
            let _ = t.commit("edit");
            let snap = db.snapshot();
            let r = check(&ir, &snap.design);
            drop(snap);
            db.undo().unwrap();
            let errs = failed(r, &format!("pin {name} moved and nothing noticed"));
            assert_eq!(errs[0].code().as_str(), "CHK0001", "{name}: {errs:?}");
        }
        let _ = other;
    }
}

/// A body with a scope tree (`top`, `u0`) that has an RTL cell `u0/g3` kept as it is, and
/// logic in scope `u0` that the mapper names `u0/g<k>`.
fn scoped_with_an_rtl_cell() -> BitIr {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    ir.set_module_scopes(m, 2).unwrap();
    ir.set_scope_tree(m, &[u32::MAX, 0], &["", "u0"]).unwrap();
    let a = input(&mut ir, m, "a", 0);
    let b = input(&mut ir, m, "b", 0);
    let c = input(&mut ir, m, "c", 0);
    let (fixed, o) = ir
        .fixed_cell(
            m,
            cell("and2_1"),
            "u0/g3",
            &[(pin("and2_1", "A"), a), (pin("and2_1", "B"), b)],
            &[pin("and2_1", "X")],
            None,
        )
        .unwrap();
    // The cell is in the scope `u0` (the inline gives a cell the origin of its scope).
    ir.set_cell_origin(fixed, 1).unwrap();
    let x = ir.xor(m, o[0], c, None).unwrap();
    ir.set_node_origin(x.node(), 1).unwrap();
    ir.add_output(m, "y", 0, x).unwrap();
    ir
}

/// With the Bit IR at hand, `u0/g<k>` of a scope of its scope tree is logic and the RTL cell
/// `u0/g3` stays a cell; without it a name with a path is no gate, so the RTL cell is never
/// read as logic.
#[test]
fn a_gate_in_a_scope_is_logic_with_hints_and_a_cell_of_the_rtl_called_so_is_never_logic() {
    let ir = scoped_with_an_rtl_cell();
    let db = mapped(&ir);
    let snap = db.snapshot();
    let d = &snap.design;
    let names: BTreeSet<String> = (0..d.insts.len())
        .filter(|&i| *d.insts.alive.get(i))
        .map(|i| d.inst_name(i).into_owned())
        .collect();
    assert!(names.contains("u0/g3"), "{names:?}");
    assert!(names.iter().any(|n| n.starts_with("u0/g") && n != "u0/g3"));
    check(&ir, d).unwrap_or_else(|e| panic!("{e:#?}"));
    // No hints: `u0/g3` is a fixed cell, and so is the gate of the scope.
    let (imp, top) = import(d, d.top.unwrap(), false).unwrap();
    let fixed: BTreeSet<String> = imp
        .cells_of(top)
        .into_iter()
        .map(|c| imp.str(imp.cell_name(c)).to_owned())
        .collect();
    assert!(fixed.contains("u0/g3"), "{fixed:?}");
    assert_eq!(fixed.len(), 2, "{fixed:?}");
}

/// `top` instantiates `leaf` twice (`i0`, `i1`); `leaf` has a scope tree (`top`, `u0`) and one
/// XOR gate in scope `u0`, which the mapper names `u0/g<k>`.
fn two_scoped_leaves() -> BitIr {
    let mut ir = BitIr::new();
    let leaf = ir.add_module("leaf");
    ir.set_module_scopes(leaf, 2).unwrap();
    ir.set_scope_tree(leaf, &[u32::MAX, 0], &["", "u0"])
        .unwrap();
    let a = input(&mut ir, leaf, "a", 0);
    let b = input(&mut ir, leaf, "b", 0);
    let x = ir.xor(leaf, a, b, None).unwrap();
    ir.set_node_origin(x.node(), 1).unwrap();
    ir.add_output(leaf, "y", 0, x).unwrap();
    let top = ir.add_module("top");
    let ta = input(&mut ir, top, "a", 0);
    let tb = input(&mut ir, top, "b", 0);
    let (_, y0) = ir.inst(top, leaf, "i0", &[ta, tb]).unwrap();
    let (_, y1) = ir.inst(top, leaf, "i1", &[tb, ta]).unwrap();
    ir.add_output(top, "o0", 0, y0[0]).unwrap();
    ir.add_output(top, "o1", 0, y1[0]).unwrap();
    ir
}

/// The copy `leaf_1` of the stage `uniquify` has no entry in the hints of the Bit IR, which are
/// by module name; it reads them of `leaf`, the module it was copied from. Without that its
/// gate `u0/g<k>` is read as a cell, and a copy that no longer has the structure of its origin
/// (the two inputs of its XOR gate are swapped: the same function) is refused with `CHK0101`
/// for a cut input with no partner.
#[test]
fn a_copy_checked_on_its_own_reads_the_scoped_gates_by_the_hints_of_its_origin() {
    let ir = two_scoped_leaves();
    let mut db = mapped(&ir);
    let mut t = db.begin();
    assert_eq!(craft_db::uniquify(&mut t).unwrap(), 1);
    let _ = t.commit("uniquify");
    let mut t = db.begin();
    let d = t.design();
    let copy = module_id(d, "leaf_1");
    let gate = (0..d.insts.len())
        .map(craft_core::id::InstId::new)
        .find(|&i| {
            d.insts.is_alive(i)
                && *d.insts.parent.get(i.raw()) == copy
                && d.inst_name(i.raw()).starts_with("u0/g")
        })
        .expect("the gate of the scope u0 in the copy");
    let pin = |name: &str| {
        d.pins_of(gate)
            .into_iter()
            .find(|&p| d.name(*d.pins.port.get(p.raw())) == name)
            .unwrap()
    };
    let (pa, pb) = (pin("A"), pin("B"));
    let (na, nb) = (*d.pins.net.get(pa.raw()), *d.pins.net.get(pb.raw()));
    assert_ne!(na, nb);
    t.connect(pa, nb).unwrap();
    t.connect(pb, na).unwrap();
    let _ = t.commit("swap the inputs of the gate of the copy");
    let snap = db.snapshot();
    let d = &snap.design;
    let origins = sc_synth::copy_origins(d);
    let ix = sc_synth::ModIndex::new(d);
    assert!(
        sc_synth::same_structure(d, &ix, &origins, copy, module_id(d, "leaf")).is_err(),
        "the copy is checked on its own"
    );
    check(&ir, d).unwrap_or_else(|e| panic!("{e:#?}"));
}

#[test]
fn vector_register_clashes_keep_the_pairing() {
    // `state_reg[0]` and `state_reg[1]` take those net names in `source_nets`, so `state[0]` and
    // `state[1]` clash when their flops are named. The writer adds `_` after `_reg` before the
    // selectors (`state_reg_[0]`, `g[1].c_reg_[3]`, `u_reg_[0]`), so `import` pairs every bit.
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let clk = input(&mut ir, m, "clk", 0);
    let e = input(&mut ir, m, "e", 0);
    let d0 = input(&mut ir, m, "d", 0);
    let d1 = input(&mut ir, m, "d", 1);
    let s0 = ir.dff(m, dff_spec(clk, d0), "state[0]", None).unwrap().1;
    let s1 = ir.dff(m, dff_spec(clk, d1), "state[1]", None).unwrap().1;
    let x0 = ir.xor(m, d0, e, None).unwrap();
    let x1 = ir.xor(m, d1, e, None).unwrap();
    let sr0 = ir
        .dff(m, dff_spec(clk, x0), "state_reg[0]", None)
        .unwrap()
        .1;
    let sr1 = ir
        .dff(m, dff_spec(clk, x1), "state_reg[1]", None)
        .unwrap()
        .1;
    let gc = ir.dff(m, dff_spec(clk, d0), "g[1].c[3]", None).unwrap().1;
    let gcr = ir
        .dff(m, dff_spec(clk, x0), "g[1].c_reg[3]", None)
        .unwrap()
        .1;
    let (_, fixed_out) = ir
        .fixed_cell(
            m,
            cell("dfxtp_1"),
            "u_reg[0]",
            &[(pin("dfxtp_1", "CLK"), clk), (pin("dfxtp_1", "D"), d0)],
            &[pin("dfxtp_1", "Q")],
            None,
        )
        .unwrap();
    let u0 = ir.dff(m, dff_spec(clk, d1), "u[0]", None).unwrap().1;
    for (name, bit, node) in [
        ("q1", 0, ir.and(m, s0, e, None).unwrap()),
        ("q1", 1, ir.and(m, s1, e, None).unwrap()),
        ("q2", 0, ir.and(m, sr0, e, None).unwrap()),
        ("q2", 1, ir.and(m, sr1, e, None).unwrap()),
        ("go", 0, ir.and(m, gc, e, None).unwrap()),
        ("go", 1, ir.and(m, gcr, e, None).unwrap()),
        ("uo", 0, ir.and(m, fixed_out[0], u0, None).unwrap()),
    ] {
        ir.add_output(m, name, bit, node).unwrap();
    }
    let db = mapped(&ir);
    let snap = db.snapshot();
    let d = &snap.design;
    let names: BTreeSet<String> = (0..d.insts.len())
        .filter(|&i| *d.insts.alive.get(i))
        .map(|i| d.inst_name(i).into_owned())
        .collect();
    for want in [
        "state_reg_[0]",
        "state_reg_[1]",
        "state_reg_reg[0]",
        "state_reg_reg[1]",
        "g[1].c_reg_[3]",
        "g[1].c_reg_reg[3]",
        "u_reg[0]",
        "u_reg_[0]",
    ] {
        assert!(names.contains(want), "missing {want} in {names:?}");
    }
    check(&ir, d).unwrap_or_else(|e| panic!("{e:#?}"));
}
