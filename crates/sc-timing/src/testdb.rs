//! Fixtures for the tests of sources and graphs: a hand-made [`GraphInput`] and small designs in
//! the database.

use std::sync::Arc;

use craft_core::geom::{Point, Rect};
use craft_core::id::{InstId, LayerId, LibCellId, ModuleId, NetId};
use craft_db::library::{
    ArcKind, DelayKind, FnVar, Function, Layer, LayerKind, MasterPin, Nldm, PinDirection, Sense,
    SeqKind, Sequential, Shape, Thresholds, TimingArc,
};
use craft_db::{Db, LibSet, MasterRef, Snapshot, Txn};

use crate::delay::testlib::{a_y, constant, library, master, nldm, pin, set};
use crate::delay::{ArcModel, PackedLib};
use crate::source::{CellModel, GraphInput, Names, PinKind, SrcCell, SrcNet, SrcPin, SrcPinRec};

/// A hand-made source: pins numbered in creation order, cells with explicit arcs.
#[derive(Default)]
pub(crate) struct Toy {
    pub(crate) input: GraphInput,
    pins: Vec<String>,
    nets: Vec<String>,
}

/// The delay model of every arc of a [`Toy`].
pub(crate) const LINE: ArcModel = ArcModel::Line {
    p_ps: 1.0,
    g_ps: 1.0,
};

impl Toy {
    /// A pin of a port or of cell `cell`; its number is the next free one.
    pub(crate) fn add_pin(
        &mut self,
        name: &str,
        kind: PinKind,
        cell: Option<(u32, u16)>,
    ) -> SrcPin {
        let id = SrcPin(u32::try_from(self.input.pins.len()).unwrap());
        self.input.pins.push(SrcPinRec {
            id,
            kind,
            cell: cell.map(|c| c.0),
            lib_pin: cell.map(|c| c.1),
        });
        self.pins.push(name.to_owned());
        id
    }

    pub(crate) fn in_port(&mut self, name: &str) -> SrcPin {
        self.add_pin(name, PinKind::InPort, None)
    }

    pub(crate) fn out_port(&mut self, name: &str) -> SrcPin {
        self.add_pin(name, PinKind::OutPort, None)
    }

    /// A cell with the given arcs between pin numbers; returns its index.
    pub(crate) fn cell(&mut self, arcs: Vec<(u16, u16, ArcModel)>) -> u32 {
        self.input.cells.push(SrcCell {
            model: CellModel::Arcs(arcs),
        });
        u32::try_from(self.input.cells.len() - 1).unwrap()
    }

    /// An inverter `name`: input `name/A` (pin 0), output `name/Y` (pin 1).
    pub(crate) fn inv(&mut self, name: &str) -> (SrcPin, SrcPin) {
        let c = self.cell(vec![(0, 1, LINE)]);
        let a = self.add_pin(
            &craft_core::hier_name::object(name, "A"),
            PinKind::CellIn,
            Some((c, 0)),
        );
        let y = self.add_pin(
            &craft_core::hier_name::object(name, "Y"),
            PinKind::CellOut,
            Some((c, 1)),
        );
        (a, y)
    }

    /// A net named `name` from `driver` to `sinks`.
    pub(crate) fn add_net(&mut self, name: &str, driver: Option<SrcPin>, sinks: &[SrcPin]) {
        self.input.nets.push(SrcNet {
            name_id: u32::try_from(self.nets.len()).unwrap(),
            driver,
            sinks: sinks.to_vec(),
            constant: None,
        });
        self.nets.push(name.to_owned());
    }
}

impl Names for Toy {
    fn pin(&self, pin: SrcPin) -> String {
        self.pins[pin.0 as usize].clone()
    }

    fn net_bit(&self, name_id: u32) -> (String, Option<i32>) {
        (self.nets[name_id as usize].clone(), None)
    }
}

/// A plain delay arc `from -> to` with constant tables.
fn arc(from: u16, to: u16, kind: ArcKind, sense: Sense) -> TimingArc {
    TimingArc {
        from,
        to,
        kind,
        sense,
        when: None,
        tables: Arc::new(nldm(constant(10.0), constant(20.0))),
        fit: None,
        sdf: None,
    }
}

/// A check arc from the clock pin `from` to the data pin `to`: constraint tables only.
fn check_arc(from: u16, to: u16, kind: ArcKind) -> TimingArc {
    let n = Nldm {
        rise_constraint: Some(constant(5.0)),
        fall_constraint: Some(constant(5.0)),
        ..Nldm::default()
    };
    TimingArc {
        from,
        to,
        kind,
        sense: Sense::Non,
        when: None,
        tables: Arc::new(n),
        fit: None,
        sdf: None,
    }
}

fn shaped(mut p: MasterPin, rect: Rect) -> MasterPin {
    p.shapes = vec![Shape {
        mask: None,
        layer: LayerId::new(0),
        rect,
    }];
    p
}

/// The sequential record of a cell with the clock on pin `clock` and the data on pin `data`.
fn seq(kind: SeqKind, clock: u16, data: u16) -> Sequential {
    let var = |p| Function::TruthTable {
        vars: vec![FnVar::Pin(p)],
        bits: 0b10,
    };
    Sequential {
        kind,
        clocked_on: Some(var(clock)),
        next_state: Some(var(data)),
        clear: None,
        preset: None,
        clocked_on_also: None,
        clear_preset_var1: None,
        clear_preset_var2: None,
        clock_gate: None,
        scan: None,
    }
}

/// Cells in name order: `BUF` (A, Y), `DFF` (CK, D, Q), `INV` (A, Y; Y has a shape), `LAT`
/// (D, G, Q), `PAD` (IO inout, Y) and `ZIO` (A, IO inout, with an arc from A to IO). A flop
/// has a clock-to-output arc and a setup and a hold check; a latch has a gate-to-output arc
/// and a data-to-output arc. Cells are 460 x 2720 DBU.
pub(crate) fn libs() -> LibSet {
    // Pins are in name order.
    let reg_pins = |names: [&str; 2]| {
        vec![
            pin(names[0], PinDirection::Input, 1.0, None, None),
            pin(names[1], PinDirection::Input, 1.0, None, None),
            pin("Q", PinDirection::Output, 0.0, None, None),
        ]
    };
    let mut buf = master(
        "BUF",
        a_y(1.0),
        vec![arc(0, 1, ArcKind::Combinational, Sense::Positive)],
    );
    buf.pins[1].function = Some(Function::TruthTable {
        vars: vec![FnVar::Pin(0)],
        bits: 0b10,
    });
    let mut dff = master(
        "DFF",
        reg_pins(["CK", "D"]),
        vec![
            arc(0, 2, ArcKind::RisingEdge, Sense::Non),
            check_arc(0, 1, ArcKind::SetupRising),
            check_arc(0, 1, ArcKind::HoldRising),
        ],
    );
    dff.seq = Some(seq(SeqKind::Flop, 0, 1));
    let mut inv = master(
        "INV",
        vec![
            pin("A", PinDirection::Input, 1.0, None, None),
            shaped(
                pin("Y", PinDirection::Output, 0.0, None, None),
                Rect::new(Point { x: 30, y: 40 }, Point { x: 50, y: 60 }),
            ),
        ],
        vec![arc(0, 1, ArcKind::Combinational, Sense::Negative)],
    );
    inv.pins[1].function = Some(Function::TruthTable {
        vars: vec![FnVar::Pin(0)],
        bits: 0b01,
    });
    // A pad cell: a bidirectional pin `IO` and an output `Y`.
    let pad = master(
        "PAD",
        vec![
            pin("IO", PinDirection::Inout, 1.0, None, None),
            pin("Y", PinDirection::Output, 0.0, None, None),
        ],
        vec![],
    );
    // A cell whose bidirectional pin has an arc into it: as a sink it has fan-in of its own.
    let zio = master(
        "ZIO",
        vec![
            pin("A", PinDirection::Input, 1.0, None, None),
            pin("IO", PinDirection::Inout, 1.0, None, None),
        ],
        vec![arc(0, 1, ArcKind::Combinational, Sense::Positive)],
    );
    let mut lat = master(
        "LAT",
        reg_pins(["D", "G"]),
        vec![
            arc(1, 2, ArcKind::RisingEdge, Sense::Non),
            arc(0, 2, ArcKind::Combinational, Sense::Positive),
        ],
    );
    lat.seq = Some(seq(SeqKind::Latch, 1, 0));
    let mut l = library(
        "lib",
        DelayKind::Liberty,
        Thresholds::default(),
        vec![buf, dff, inv, lat, pad, zio],
    );
    l.layers = vec![Layer {
        masks: None,
        name: "met1".to_owned(),
        kind: LayerKind::Routing,
        direction: None,
        pitch: Point { x: 340, y: 340 },
        offset: Point { x: 0, y: 0 },
        width: 140,
        r_kohm_per_um: None,
        c_ff_per_um: None,
        via_r_kohm: None,
    }];
    set(vec![l])
}

/// The packed form of [`libs`].
pub(crate) fn packed() -> PackedLib {
    PackedLib::build(&libs()).unwrap().0
}

/// A database with a top module `top`, the library [`libs`] and a way to edit it.
pub(crate) struct Fixture {
    pub(crate) db: Db,
    pub(crate) top: ModuleId,
}

impl Fixture {
    pub(crate) fn new() -> Self {
        let mut db = Db::new();
        let mut t = db.begin();
        t.set_libs(libs()).unwrap();
        let top = t.add_module("top");
        t.set_top(Some(top)).unwrap();
        let _ = t.commit("init");
        Fixture { db, top }
    }

    /// Runs `f` in a transaction and commits it.
    pub(crate) fn edit<R>(&mut self, f: impl FnOnce(&mut Txn<'_>) -> R) -> R {
        let mut t = self.db.begin();
        let r = f(&mut t);
        let _ = t.commit("edit");
        r
    }

    pub(crate) fn snap(&self) -> Snapshot {
        self.db.snapshot()
    }

    pub(crate) fn cell(&self, name: &str) -> LibCellId {
        self.snap()
            .design
            .libs
            .as_ref()
            .unwrap()
            .cell(name)
            .unwrap()
    }
}

/// An instance of library cell `cell` in `module` with pins on the nets given as
/// `(pin name, net)`.
pub(crate) fn leaf(
    t: &mut Txn<'_>,
    module: ModuleId,
    name: &str,
    cell: LibCellId,
    pins: &[(&str, NetId)],
) -> InstId {
    let (scope, local) = scope_for(t, module, name);
    let i = t
        .add_inst(scope, local, module, MasterRef::LibCell(cell))
        .unwrap();
    for &(p, n) in pins {
        let pin = t.add_pin(i, p).unwrap();
        t.connect(pin, Some(n)).unwrap();
    }
    i
}

/// The scope of `module` whose path is the longest prefix of the flat `name`, and the rest of the
/// name; the root and the whole name when there is none. A test builds a design by flat names.
pub(crate) fn scope_for<'n>(
    t: &Txn<'_>,
    module: ModuleId,
    name: &'n str,
) -> (craft_core::id::ScopeId, &'n str) {
    use craft_core::names::NameLookup;
    let d = t.design();
    craft_core::hier_name::scopes(name)
        .find_map(|(prefix, local)| {
            (0..d.scopes.len())
                .map(|i| craft_core::id::ScopeId::new(i + 1))
                .find(|&s| {
                    d.scopes.owner_of(s) == Some(module)
                        && d.scopes.path_of(s).is_some_and(|p| d.name(p) == prefix)
                })
                .map(|s| (s, local))
        })
        .unwrap_or((craft_core::id::ScopeId::ROOT, name))
}
