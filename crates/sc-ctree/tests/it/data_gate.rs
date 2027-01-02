//! Plain gates on a clock net: one that leads to a clock pin roots a tree below, one that leads
//! to none is a sink (decision D15), in adoption and in the hook.

use std::sync::Arc;

use craft_core::id::{InstId, NetId};
use craft_db::{MasterRef, PortDir, Txn};
use sc_ctree::{ClockSource, ClockTreeRecord, Obj, Role, State, UserData};

use crate::common::{World, cell, pin_of};
use crate::sample::record;

/// A design of cells by name on nets by name; the net `clk` has the clock port.
struct Net {
    w: World,
    sources: Vec<ClockSource>,
}

fn net_of(t: &mut Txn<'_>, top: craft_core::id::ModuleId, name: &str) -> NetId {
    let d = t.design();
    let found = (0..d.nets.len())
        .map(NetId::new)
        .find(|&n| d.nets.is_alive(n) && sc_ctree::netlist::net_name(d, n) == name);
    found.unwrap_or_else(|| t.add_net(craft_db::ROOT_SCOPE, name, top).unwrap())
}

/// The cell `(name, master, pins)` on nets by name.
fn put(
    t: &mut Txn<'_>,
    top: craft_core::id::ModuleId,
    (name, master, pins): (&str, &str, &[(&str, &str)]),
) -> InstId {
    let pins: Vec<(&str, Option<NetId>)> = pins
        .iter()
        .map(|&(p, n)| (p, Some(net_of(t, top, n))))
        .collect();
    cell(t, top, name, master, &pins, (10, 10))
}

type Cells<'a> = [(&'a str, &'a str, &'a [(&'a str, &'a str)])];

impl Net {
    fn new(cells: &Cells<'_>, out_ports: &[&str]) -> Net {
        let mut w = World::new();
        let top = w.top;
        let mut t = w.db.begin();
        for &c in cells {
            put(&mut t, top, c);
        }
        for p in out_ports {
            let n = net_of(&mut t, top, p);
            let port = t.add_port(top, p, None, PortDir::Output).unwrap();
            t.connect_port(port, Some(n)).unwrap();
        }
        let _ = t.commit("cells");
        let sources = vec![ClockSource {
            clock: "clk".into(),
            obj: Some(Obj::Port(w.clk_port)),
        }];
        Net { w, sources }
    }

    /// Also the clock `clock` on the pin `inst/port`.
    fn clock_on(mut self, clock: &str, inst: &str, port: &str) -> Net {
        let obj = Some(Obj::Pin(pin_of(&self.w.db, self.inst(inst), port)));
        self.sources.push(ClockSource {
            clock: clock.into(),
            obj,
        });
        self
    }

    fn inst(&self, name: &str) -> InstId {
        let d = self.w.db.snapshot().design;
        (0..d.insts.len())
            .map(InstId::new)
            .find(|&i| d.insts.is_alive(i) && d.inst_name(i) == name)
            .unwrap()
    }

    fn fresh(&self) -> ClockTreeRecord {
        let d = self.w.db.snapshot().design;
        sc_ctree::adopt(&d, &self.sources, Arc::new(UserData::default()))
            .unwrap()
            .record
    }

    /// The record committed, for the edits of the hook.
    fn adopted(mut self) -> Net {
        let rec = self.fresh();
        let mut t = self.w.db.begin();
        t.set_extension(Arc::new(rec)).unwrap();
        let _ = t.commit("adopt");
        self
    }

    /// Runs `f` in a transaction; the notes of the commit.
    fn edit(
        &mut self,
        f: impl FnOnce(&mut Txn<'_>, craft_core::id::ModuleId),
    ) -> Vec<craft_api::diag::Diagnostic> {
        let top = self.w.top;
        let mut t = self.w.db.begin();
        f(&mut t, top);
        t.commit("edit").notes.clone()
    }

    /// The role of the node of the pin `inst/port` in `rec`.
    fn role(&self, rec: &ClockTreeRecord, inst: &str, port: &str) -> Option<Role> {
        let r = rec.find(Obj::Pin(pin_of(&self.w.db, self.inst(inst), port)))?;
        Some(rec.trees()[r.tree as usize].role(r.node))
    }

    /// The names of the roots, sorted.
    fn roots(&self, rec: &ClockTreeRecord) -> Vec<String> {
        let d = self.w.db.snapshot().design;
        let mut v: Vec<String> = rec
            .trees()
            .iter()
            .map(|t| sc_ctree::netlist::obj_name(&d, t.root()))
            .collect();
        v.sort();
        v
    }

    /// The hook followed the edit and gives what a fresh adoption gives.
    fn assert_followed(&self) {
        let rec = record(&self.w.db);
        assert!(rec.is_live(), "{:?}", rec.state());
        assert_eq!(rec, self.fresh());
    }

    /// The hook dropped the trees with one note of code `CTR0101` that names `cell`.
    fn assert_dropped(&self, notes: &[craft_api::diag::Diagnostic], cell: &str, says: &str) {
        assert!(matches!(record(&self.w.db).state(), State::Dropped(..)));
        assert_eq!(notes.len(), 1, "{notes:?}");
        assert_eq!(notes[0].code().as_str(), "CTR0101");
        let m = &notes[0].message;
        assert!(m.contains(&format!("`{cell}`")) && m.contains(says), "{m}");
    }
}

/// `m` selects an output port with the clock; `r` is a register of the clock.
const TO_PORT: &Cells<'static> = &[
    ("r", "DFF", &[("CLK", "clk"), ("D", "d"), ("Q", "q")]),
    (
        "m",
        "MUX2",
        &[("A0", "q"), ("A1", "d"), ("S", "clk"), ("X", "ym")],
    ),
    ("ob", "BUF", &[("A", "ym"), ("X", "y")]),
];

fn to_port() -> Net {
    Net::new(TO_PORT, &["y"])
}

/// The clock goes through the gate `a` to the register `r`; `e` is its enable.
const GATED: &Cells<'static> = &[
    ("a", "AND2", &[("A", "clk"), ("B", "e"), ("X", "g")]),
    ("r", "DFF", &[("CLK", "g"), ("D", "d"), ("Q", "q")]),
];

#[test]
fn a_mux_that_leads_to_an_output_port_is_a_sink() {
    let n = to_port();
    let rec = n.fresh();
    assert_eq!(n.roots(&rec), ["clk"]);
    assert_eq!(n.role(&rec, "m", "S"), Some(Role::Sink));
    assert_eq!(n.role(&rec, "r", "CLK"), Some(Role::Sink));
    assert_eq!(n.role(&rec, "ob", "A"), None);
}

#[test]
fn a_gate_that_leads_to_a_data_pin_is_a_sink() {
    let n = Net::new(
        &[
            ("a", "AND2", &[("A", "clk"), ("B", "e"), ("X", "x")]),
            ("r", "DFF", &[("CLK", "clk"), ("D", "x"), ("Q", "q")]),
        ],
        &[],
    );
    let rec = n.fresh();
    assert_eq!(n.roots(&rec), ["clk"]);
    assert_eq!(n.role(&rec, "a", "A"), Some(Role::Sink));
}

/// A gate whose output is on no net leads nowhere.
#[test]
fn a_gate_with_an_open_output_is_a_sink() {
    let mut n = to_port();
    let _ = n.edit(|t, top| {
        let clk = net_of(t, top, "clk");
        let pins = [("A", Some(clk)), ("B", None), ("X", None)];
        cell(t, top, "open", "AND2", &pins, (0, 0));
    });
    let rec = n.fresh();
    assert_eq!(n.role(&rec, "open", "A"), Some(Role::Sink));
}

/// Through a buffer, a second gate and a clock gate; and the clock pin of the clock gate is one.
#[test]
fn a_gate_that_leads_to_a_clock_pin_through_other_cells_roots_a_tree() {
    let n = Net::new(
        &[
            ("a", "AND2", &[("A", "clk"), ("B", "e"), ("X", "x")]),
            ("b", "BUF", &[("A", "x"), ("X", "xb")]),
            (
                "m",
                "MUX2",
                &[("A0", "xb"), ("A1", "e"), ("S", "e"), ("X", "g")],
            ),
            ("r", "DFF", &[("CLK", "g"), ("D", "d"), ("Q", "q")]),
            ("a2", "AND2", &[("A", "clk"), ("B", "e"), ("X", "x2")]),
            ("cg", "ICG", &[("CLK", "x2"), ("GATE", "e"), ("GCLK", "gg")]),
        ],
        &["gg"],
    );
    let rec = n.fresh();
    assert_eq!(n.roots(&rec), ["a/X", "a2/X", "cg/GCLK", "clk", "m/X"]);
    for (i, p) in [("a", "A"), ("m", "A0"), ("a2", "A"), ("cg", "CLK")] {
        assert_eq!(n.role(&rec, i, p), Some(Role::Gate), "{i}");
    }
}

/// The timer follows every arc of a cell with two outputs, so the gate in front of it leads to
/// the register; the record ends at the input of that cell.
#[test]
fn a_gate_leads_to_a_clock_pin_through_a_cell_with_two_outputs() {
    let cells: &Cells<'_> = &[
        ("a", "AND2", &[("A", "clk"), ("B", "e"), ("X", "x")]),
        (
            "h",
            "HA",
            &[("A", "x"), ("B", "e"), ("CO", "c"), ("S", "s")],
        ),
        ("r", "DFF", &[("CLK", "s"), ("D", "d"), ("Q", "q")]),
    ];
    let n = Net::new(cells, &[]);
    let rec = n.fresh();
    assert_eq!(n.role(&rec, "a", "A"), Some(Role::Gate));
    assert_eq!(n.role(&rec, "h", "A"), Some(Role::Sink));
}

/// Gates in a loop that holds no clock pin lead to none; the trace ends before the loop.
#[test]
fn a_loop_of_gates_without_a_clock_pin_is_data() {
    let n = Net::new(
        &[
            ("a", "AND2", &[("A", "clk"), ("B", "x2"), ("X", "x1")]),
            ("b", "AND2", &[("A", "x1"), ("B", "e"), ("X", "x2")]),
        ],
        &[],
    );
    let rec = n.fresh();
    assert_eq!(n.roots(&rec), ["clk"]);
    assert_eq!(n.role(&rec, "a", "A"), Some(Role::Sink));
}

/// A divider: `slow` on the output of `div` goes back to the data pin of `div` through `nx`,
/// selects the mux of an output port and clocks `r`.
#[test]
fn the_next_state_logic_of_a_divider_is_a_sink() {
    let n = Net::new(
        &[
            ("div", "DFF", &[("CLK", "clk"), ("D", "nq"), ("Q", "cs")]),
            ("nx", "AND2", &[("A", "cs"), ("B", "e"), ("X", "nq")]),
            (
                "m",
                "MUX2",
                &[("A0", "d"), ("A1", "q"), ("S", "cs"), ("X", "y")],
            ),
            ("r", "DFF", &[("CLK", "cs"), ("D", "d"), ("Q", "q")]),
        ],
        &["y"],
    )
    .clock_on("slow", "div", "Q");
    let rec = n.fresh();
    assert_eq!(n.roots(&rec), ["clk", "div/Q"]);
    for (i, p) in [("nx", "A"), ("m", "S"), ("r", "CLK"), ("div", "CLK")] {
        assert_eq!(n.role(&rec, i, p), Some(Role::Sink), "{i}");
    }
}

/// The trace stops at the source of another clock: a gate that leads only there is a sink. The
/// gate whose own output is that source ends the tree above as a gate, as a repeater there does.
#[test]
fn the_source_of_another_clock_is_no_clock_pin() {
    let n = Net::new(
        &[
            ("a", "AND2", &[("A", "clk"), ("B", "e"), ("X", "x")]),
            (
                "m",
                "MUX2",
                &[("A0", "x"), ("A1", "clk"), ("S", "e"), ("X", "g")],
            ),
            ("r", "DFF", &[("CLK", "g"), ("D", "d"), ("Q", "q")]),
        ],
        &[],
    )
    .clock_on("gen", "m", "X");
    let rec = n.fresh();
    assert_eq!(n.roots(&rec), ["clk", "m/X"]);
    assert_eq!(n.role(&rec, "a", "A"), Some(Role::Sink));
    assert_eq!(n.role(&rec, "m", "A1"), Some(Role::Gate));
    assert_eq!(n.role(&rec, "m", "A0"), None);
}

#[test]
fn the_roles_are_the_same_at_any_thread_count() {
    let mut cells: Vec<(String, &str)> = Vec::new();
    let mut nets: Vec<Vec<(&str, String)>> = Vec::new();
    for k in 0..40 {
        let (x, y) = (format!("x{k}"), format!("x{}", k + 1));
        let from = if k % 5 == 0 { "clk".to_owned() } else { x };
        cells.push((format!("a{k}"), "AND2"));
        nets.push(vec![("A", from), ("B", "e".into()), ("X", y.clone())]);
        if k % 10 == 9 {
            cells.push((format!("r{k}"), "DFF"));
            nets.push(vec![("CLK", y), ("D", "d".into())]);
        }
    }
    let pins: Vec<Vec<(&str, &str)>> = nets
        .iter()
        .map(|c| c.iter().map(|(p, n)| (*p, n.as_str())).collect())
        .collect();
    let all: Vec<_> = cells
        .iter()
        .zip(&pins)
        .map(|(c, p)| (c.0.as_str(), c.1, p.as_slice()))
        .collect();
    let n = Net::new(&all, &[]);
    let rec = n.fresh();
    assert_eq!(n.role(&rec, "a0", "A"), Some(Role::Sink));
    assert_eq!(n.role(&rec, "a5", "A"), Some(Role::Gate));
    craft_kernel::determinism_check(|| n.fresh());
}

#[test]
fn the_hook_follows_edits_around_a_data_gate() {
    let mut n = to_port().adopted();
    // A move and a resize of the mux.
    let (m, mux2b) = {
        let d = n.w.db.snapshot().design;
        (
            n.inst("m"),
            d.libs.as_deref().unwrap().cell("MUX2B").unwrap(),
        )
    };
    let notes = n.edit(|t, _| {
        t.set_master(m, MasterRef::LibCell(mux2b)).unwrap();
        t.place(
            m,
            craft_core::geom::Point { x: 70, y: 0 },
            craft_core::geom::Orient::N,
            craft_db::PlaceStatus::Placed,
        )
        .unwrap();
    });
    assert_eq!(notes.len(), 0);
    n.assert_followed();
    assert_eq!(n.role(&record(&n.w.db), "m", "S"), Some(Role::Sink));
    // A clock buffer in front of it.
    let s = pin_of(&n.w.db, m, "S");
    let notes = n.edit(|t, top| {
        put(t, top, ("cb", "BUF", &[("A", "clk"), ("X", "cm")]));
        let cm = net_of(t, top, "cm");
        t.connect(s, Some(cm)).unwrap();
    });
    assert_eq!(notes.len(), 0);
    n.assert_followed();
    assert_eq!(n.role(&record(&n.w.db), "cb", "A"), Some(Role::Buffer));
    // A second data gate on the clock, and the output of the first on another net.
    let x = pin_of(&n.w.db, m, "X");
    let notes = n.edit(|t, top| {
        put(
            t,
            top,
            ("a", "AND2", &[("A", "clk"), ("B", "q"), ("X", "y2")]),
        );
        let o = net_of(t, top, "other");
        t.connect(x, Some(o)).unwrap();
    });
    assert_eq!(notes.len(), 0);
    n.assert_followed();
    assert_eq!(n.role(&record(&n.w.db), "a", "A"), Some(Role::Sink));
    // It goes again.
    let a = n.inst("a");
    let notes = n.edit(|t, _| t.delete_inst(a).unwrap());
    assert_eq!(notes.len(), 0);
    n.assert_followed();
    // A bulk edit finds the role of every gate again.
    let notes = n.edit(|t, top| {
        t.bulk();
        put(
            t,
            top,
            ("a3", "AND2", &[("A", "clk"), ("B", "q"), ("X", "y3")]),
        );
    });
    assert_eq!(notes.len(), 0);
    n.assert_followed();
}

/// An edit of the data behind the mux keeps the record as it is, the value included.
#[test]
fn an_edit_behind_a_data_gate_keeps_the_record() {
    let mut n = to_port().adopted();
    let before = Arc::clone(&n.w.db.snapshot().design.extensions["ctree"]);
    let oa = pin_of(&n.w.db, n.inst("ob"), "A");
    let notes = n.edit(|t, top| {
        put(t, top, ("ob2", "BUF", &[("A", "ym"), ("X", "yn")]));
        let yn = net_of(t, top, "yn");
        t.connect(oa, Some(yn)).unwrap();
        put(t, top, ("r2", "DFF", &[("CLK", "clk2"), ("D", "yn")]));
    });
    assert_eq!(notes.len(), 0);
    let after = Arc::clone(&n.w.db.snapshot().design.extensions["ctree"]);
    assert!(Arc::ptr_eq(&before, &after));
    assert_eq!(record(&n.w.db), n.fresh());
}

#[test]
fn a_register_behind_a_data_gate_drops_the_trees() {
    let mut n = to_port().adopted();
    let notes = n.edit(|t, top| {
        put(t, top, ("late", "DFF", &[("CLK", "y"), ("D", "d")]));
    });
    n.assert_dropped(&notes, "m", "now leads to a clock pin");
    let rec = n.fresh();
    assert_eq!(n.role(&rec, "m", "S"), Some(Role::Gate));
    assert_eq!(n.roots(&rec), ["clk", "m/X"]);
}

/// The register comes in a bulk edit, which names no pin.
#[test]
fn a_register_behind_a_data_gate_in_a_bulk_edit_drops_the_trees() {
    let mut n = to_port().adopted();
    let notes = n.edit(|t, top| {
        t.bulk();
        put(t, top, ("late", "DFF", &[("CLK", "y"), ("D", "d")]));
    });
    n.assert_dropped(&notes, "m", "now leads to a clock pin");
}

/// The mux gets a way to a clock pin through a gate that drives a clock tree already.
#[test]
fn a_data_gate_put_on_an_input_of_a_clock_gate_drops_the_trees() {
    let mut cells = TO_PORT.to_vec();
    cells.extend_from_slice(&[
        ("a", "AND2", &[("A", "clk"), ("B", "e"), ("X", "g")]),
        ("r2", "DFF", &[("CLK", "g"), ("D", "d")]),
    ]);
    let mut n = Net::new(&cells, &["y"]).adopted();
    assert_eq!(n.role(&record(&n.w.db), "m", "S"), Some(Role::Sink));
    let b = pin_of(&n.w.db, n.inst("a"), "B");
    let notes = n.edit(|t, top| {
        let y = net_of(t, top, "y");
        t.connect(b, Some(y)).unwrap();
    });
    n.assert_dropped(&notes, "m", "now leads to a clock pin");
    assert_eq!(n.role(&n.fresh(), "m", "S"), Some(Role::Gate));
}

#[test]
fn a_gate_that_loses_its_last_clock_pin_drops_the_trees() {
    let mut n = Net::new(GATED, &[]).adopted();
    assert_eq!(n.role(&record(&n.w.db), "a", "A"), Some(Role::Gate));
    // A second register comes and the first goes: the gate still leads to a clock pin.
    let r = n.inst("r");
    let notes = n.edit(|t, top| {
        put(t, top, ("r2", "DFF", &[("CLK", "g"), ("D", "g")]));
        t.delete_inst(r).unwrap();
    });
    assert_eq!(notes.len(), 0);
    n.assert_followed();
    let ck = pin_of(&n.w.db, n.inst("r2"), "CLK");
    let notes = n.edit(|t, top| {
        let o = net_of(t, top, "other");
        t.connect(ck, Some(o)).unwrap();
    });
    n.assert_dropped(&notes, "a", "no longer leads to a clock pin");
    let rec = n.fresh();
    assert_eq!(n.role(&rec, "a", "A"), Some(Role::Sink));
    assert_eq!(n.roots(&rec), ["clk"]);
}

/// The register goes from the tree of an inverter that a rebuild keeps, below the tree of the gate.
#[test]
fn a_gate_that_loses_its_last_clock_pin_behind_a_kept_inverter_drops_the_trees() {
    let cells: &Cells<'_> = &[
        ("a", "AND2", &[("A", "clk"), ("B", "e"), ("X", "x")]),
        ("i", "INV", &[("A", "x"), ("X", "g")]),
        ("r", "DFF", &[("CLK", "g"), ("D", "d")]),
        ("r0", "DFF", &[("CLK", "clk"), ("D", "d")]),
    ];
    let mut n = Net::new(cells, &[]);
    let d = n.w.db.snapshot().design;
    let (a, kept) =
        sc_ctree::adopt_to_rebuild(&d, &n.sources, Arc::new(UserData::default())).unwrap();
    assert_eq!(kept, [pin_of(&n.w.db, n.inst("i"), "X")]);
    let _ = n.edit(|t, _| t.set_extension(Arc::new(a.record)).unwrap());
    let r = n.inst("r");
    let notes = n.edit(|t, _| t.delete_inst(r).unwrap());
    n.assert_dropped(&notes, "a", "no longer leads to a clock pin");
}

/// A clock on the output of a gate is a tree of its own whatever it holds: the gate stays one.
#[test]
fn the_hook_keeps_a_gate_whose_output_is_the_source_of_another_clock() {
    let mut n = Net::new(GATED, &[]).clock_on("gen", "a", "X").adopted();
    let r = n.inst("r");
    let notes = n.edit(|t, _| t.delete_inst(r).unwrap());
    assert_eq!(notes.len(), 0);
    n.assert_followed();
    assert_eq!(n.role(&record(&n.w.db), "a", "A"), Some(Role::Gate));
}
