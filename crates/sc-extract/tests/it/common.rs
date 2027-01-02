//! A hand-made technology (`m1`, `via1`, `m2`, 1000 units per micron), a library with one cell
//! and the sky130hd rules file.

use std::sync::Arc;

use craft_api::diag::Diagnostic;
use craft_core::geom::{Point, Rect};
use craft_core::id::{FootprintId, LayerId, LibCellId, ModuleId, NetId};
use craft_db::library::{
    DelayKind, Direction, Footprint, Layer, LayerKind, Library, Master, MasterClass, MasterFrame,
    MasterPin, PinAntenna, PinDirection, PinThresholds, PinUse, RouteRules, Shape, Symmetry,
    ViaDef,
};
use craft_db::{Db, LibSet, LoadedLib, Seg};
use craft_kernel::Job;
use craft_rcx_rules::Rules;
use sc_extract::extract;

pub const M1: LayerId = LayerId::new(0);
pub const V1: LayerId = LayerId::new(1);
pub const M2: LayerId = LayerId::new(2);
pub const M3: LayerId = LayerId::new(4);
/// Only in a world of [`World::with_m4`].
pub const M4: LayerId = LayerId::new(6);

/// The fringe and coupling of the table `Metal 1 OVER 0` of the sky130hd file, in fF/um:
/// the row at the spacing 0.34 um and the last row, which stands for no neighbour.
pub const NEAR: f64 = 0.051_284_4 + 0.013_380_1;
pub const FAR: f64 = 0.039_159_5;

/// The resistance per um of the sky130hd file (`Metal m RESOVER 0`, row 0, kOhm/um) of the
/// rules metals 1 and 2, which the fixture layers m1 and m2 map to.
pub const R1: f64 = 0.068_170_5;
pub const R2: f64 = 0.001_205_66;

pub fn pt(x: i32, y: i32) -> Point {
    Point { x, y }
}

pub fn rules() -> Rules {
    let data = include_bytes!("../../../craft-rcx-rules/data/sky130hd-rcx_patterns.rules");
    craft_rcx_rules::read(data, "sky130hd").unwrap().0
}

/// [`metal_of`] with the fourth metal.
pub fn metal_of_4(l: LayerId) -> Option<u8> {
    if l == M4 { Some(4) } else { metal_of(l) }
}

pub fn metal_of(l: LayerId) -> Option<u8> {
    match l.raw() {
        0 => Some(1),
        2 => Some(2),
        4 => Some(3),
        _ => None,
    }
}

/// A layer with a pitch of 0.34 um and a width of 0.14 um on both axes.
pub fn layer(name: &str, kind: LayerKind, dir: Option<Direction>, r: Option<f64>) -> Layer {
    Layer {
        masks: None,
        name: name.into(),
        kind,
        direction: dir,
        pitch: pt(340, 340),
        offset: pt(0, 0),
        width: 140,
        r_kohm_per_um: r,
        c_ff_per_um: None,
        via_r_kohm: None,
    }
}

/// A cell of 10 x 10 units with one pin `a` (or the given name) with one shape.
pub fn master(name: &str, pin_name: &str, use_: PinUse, rect: Rect, footprint: u32) -> Master {
    let pin = MasterPin {
        must_join_ports: Vec::new(),
        via_in_pin_only: false,
        name: pin_name.into(),
        direction: PinDirection::Input,
        use_,
        cap_ff: 1.0,
        rise_cap_ff: None,
        fall_cap_ff: None,
        max_transition_ps: None,
        max_cap_ff: None,
        max_fanout: None,
        fanout_load: None,
        function: None,
        three_state: None,
        thresholds: PinThresholds::default(),
        shapes: vec![Shape {
            mask: None,
            layer: M1,
            rect,
        }],
        pad: None,
        antenna: PinAntenna::default(),
        internal: Vec::new(),
        supply: None,
        related: craft_db::library::RelatedPins::default(),
        power_down: None,
        low_power: craft_db::library::PinLowPower::default(),
        pulse: craft_db::library::PinPulse::default(),
    };
    Master {
        fixed_mask: false,
        mask_shift: Vec::new(),
        name: name.into(),
        class: MasterClass::Core,
        size: pt(10, 10),
        site: None,
        symmetry: Symmetry::default(),
        area_um2: Some(1.0),
        dont_use: false,
        special: Vec::new(),
        has_liberty: true,
        liberty_footprint: None,
        vt_class: None,
        estimated: false,
        buses: Vec::new(),
        pins: vec![pin],
        obstructions: Vec::new(),
        seq: None,
        arcs: Vec::new(),
        family: None,
        footprint: FootprintId::new(footprint),
        io: None,
        frame: MasterFrame::default(),
        leakage_nw: None,
        leakage_states: Vec::new(),
        low_power: craft_db::library::MasterLowPower::default(),
    }
}

/// `BUF` (cell 0, the id 0): a square pin on m1. `LONG` (cell 1): a pin of 2 um by 0.2 um on m1.
/// `TIE` (cell 2): a power pin.
pub const LONG: LibCellId = LibCellId::new(1);
pub const TIE: LibCellId = LibCellId::new(2);

#[allow(clippy::too_many_lines, reason = "one fixture library")]
fn library(m1_pitch: Point, dbu: u32) -> LibSet {
    let square = Rect {
        lo: pt(-100, -100),
        hi: pt(100, 100),
    };
    let long = Rect {
        lo: pt(-1_000, -100),
        hi: pt(1_000, 100),
    };
    let masters = vec![
        master("BUF", "a", PinUse::Signal, square, 0),
        master("LONG", "a", PinUse::Signal, long, 1),
        master("TIE", "vdd", PinUse::Power, square, 2),
    ];
    let route = RouteRules {
        vias: vec![
            ViaDef {
                name: "via1_lib".into(),
                default: true,
                bottom: M1,
                cut: V1,
                top: M2,
                shapes: Vec::new(),
                r_kohm: Some(0.015),
                generated: None,
            },
            // The same via with pads: 0.2 um square on m1, 0.29 um by 0.23 um on m2.
            ViaDef {
                name: "via1_pad".into(),
                default: false,
                bottom: M1,
                cut: V1,
                top: M2,
                shapes: vec![
                    Shape {
                        mask: None,
                        layer: M1,
                        rect: Rect {
                            lo: pt(-100, -100),
                            hi: pt(100, 100),
                        },
                    },
                    Shape {
                        mask: None,
                        layer: M2,
                        rect: Rect {
                            lo: pt(-145, -115),
                            hi: pt(145, 115),
                        },
                    },
                ],
                r_kohm: Some(0.015),
                generated: None,
            },
        ],
        ..RouteRules::default()
    };
    let library = Library {
        fixed_mask: false,
        mask_shift: Vec::new(),
        rcx_rules: None,
        rc_model: None,
        extra: craft_db::library::LibraryExtra::default(),
        route,
        name: "ext".into(),
        dbu_per_micron: dbu,
        manufacturing_grid: 5,
        delay: DelayKind::Liberty,
        ref_slew: None,
        thresholds: craft_db::library::Thresholds::default(),
        design_rules: craft_db::library::DesignRules::default(),
        wire_loads: craft_db::library::WireLoads::default(),
        nom_voltage_v: None,
        operating_conditions: Vec::new(),
        default_operating_conditions: None,
        source_units: None,
        inputs: Vec::new(),
        layers: vec![
            Layer {
                pitch: m1_pitch,
                ..layer(
                    "m1",
                    LayerKind::Routing,
                    Some(Direction::Horizontal),
                    Some(0.125),
                )
            },
            layer("via1", LayerKind::Cut, None, None),
            layer(
                "m2",
                LayerKind::Routing,
                Some(Direction::Vertical),
                Some(0.0625),
            ),
            layer("via2", LayerKind::Cut, None, None),
            layer(
                "m3",
                LayerKind::Routing,
                Some(Direction::Horizontal),
                Some(0.03),
            ),
        ],
        sites: Vec::new(),
        masters,
        families: Vec::new(),
        footprints: (0..3)
            .map(|i| Footprint {
                members: vec![LibCellId::new(i)],
            })
            .collect(),
    };
    LibSet::from_libraries(
        "tt",
        vec![LoadedLib {
            path: "ext.sclib".into(),
            digest: [0; 32],
            library: Arc::new(library),
        }],
    )
    .unwrap()
}

/// A database with the library and one top module.
pub struct World {
    pub db: Db,
    pub top: ModuleId,
}

impl World {
    pub fn new() -> Self {
        Self::with_m1_pitch(pt(340, 340))
    }

    /// A world whose layer m1 has the given pitch (0 for none).
    pub fn with_m1_pitch(pitch: Point) -> Self {
        Self::with(pitch, 1000)
    }

    /// A world with a pitch of m1 and a number of database units per micron.
    pub fn with(pitch: Point, dbu: u32) -> Self {
        let mut db = Db::new();
        let mut t = db.begin();
        t.set_libs(library(pitch, dbu)).unwrap();
        let top = t.add_module("top");
        t.set_top(Some(top)).unwrap();
        let _ = t.commit("start");
        World { db, top }
    }

    /// A world whose library `edit` has changed.
    pub fn with_library(edit: impl FnOnce(&mut Library)) -> Self {
        let mut set = library(pt(340, 340), 1000);
        let mut lib = (*set.libs[0].library).clone();
        edit(&mut lib);
        set.libs[0].library = Arc::new(lib);
        let mut db = Db::new();
        let mut t = db.begin();
        t.set_libs(set).unwrap();
        let top = t.add_module("top");
        t.set_top(Some(top)).unwrap();
        let _ = t.commit("start");
        World { db, top }
    }

    /// A world with a fourth metal, along y.
    pub fn with_m4() -> Self {
        Self::with_library(|lib| {
            let up = Some(Direction::Vertical);
            lib.layers.push(layer("via3", LayerKind::Cut, None, None));
            lib.layers
                .push(layer("m4", LayerKind::Routing, up, Some(0.03)));
        })
    }

    /// Adds nets with the given names and the routing `f` makes for them in one commit.
    pub fn route<const N: usize>(
        &mut self,
        names: [&str; N],
        f: impl FnOnce(&mut craft_db::Txn<'_>, [NetId; N]),
    ) -> [NetId; N] {
        let mut t = self.db.begin();
        let nets = names.map(|n| t.add_net(craft_db::ROOT_SCOPE, n, self.top).unwrap());
        f(&mut t, nets);
        let _ = t.commit("route");
        nets
    }
}

pub fn wire(net: NetId, layer: LayerId, a: Point, b: Point, width: i32) -> Seg {
    Seg::wire(net, layer, a, b, width)
}

pub type Out = (Vec<(NetId, craft_db::RcNet)>, Vec<Diagnostic>);

pub fn run(w: &World, rules: &Rules, metal: &dyn Fn(LayerId) -> Option<u8>) -> Out {
    extract(&w.db.snapshot(), rules, metal, &Job::new(None)).unwrap()
}

pub fn rc_of(out: &Out, net: NetId) -> &craft_db::RcNet {
    &out.0.iter().find(|(n, _)| *n == net).unwrap().1
}

pub fn total(rc: &craft_db::RcNet) -> f64 {
    rc.gnd.iter().sum()
}

pub fn node_at(rc: &craft_db::RcNet, layer: LayerId, p: Point) -> usize {
    rc.nodes
        .iter()
        .position(|n| n.layer == Some(layer) && n.at == p)
        .unwrap()
}

/// A regular via of the library via (m1 to m2) at `at`.
pub fn via_at(net: NetId, at: Point) -> craft_db::Via {
    craft_db::Via {
        mask: craft_core::mask::ViaMask::NONE,
        net,
        via: craft_db::ViaRef::Lib(0),
        at,
        orient: craft_core::geom::Orient::N,
        kind: craft_db::RouteKind::Regular,
        status: craft_db::RouteStatus::Routed,
        shape: craft_db::RouteShape::None,
    }
}

fn find(p: &mut [usize], mut i: usize) -> usize {
    while p[i] != i {
        p[i] = p[p[i]];
        i = p[i];
    }
    i
}

/// The number of connected pieces of the nodes of a network, by its resistors.
pub fn pieces(rc: &craft_db::RcNet) -> usize {
    let mut parent: Vec<usize> = (0..rc.nodes.len()).collect();
    for r in &rc.res {
        let (a, b) = (
            find(&mut parent, r.0 as usize),
            find(&mut parent, r.1 as usize),
        );
        parent[a] = b;
    }
    (0..rc.nodes.len())
        .filter(|&i| find(&mut parent, i) == i)
        .count()
}

/// The largest spacing of the tables, as the extraction takes it (`RESOVER` rows hold widths).
pub fn far_um(rules: &Rules) -> f64 {
    rules
        .tables
        .iter()
        .filter(|t| t.context != craft_rcx_rules::Context::ResOver)
        .flat_map(|t| t.rows.iter().map(|r| r.dist_um))
        .fold(0.0, f64::max)
}

/// The fringe and coupling of the side of a wire with no neighbour (the last row).
pub fn side_c(rules: &Rules, metal: u8, ctx: craft_rcx_rules::Context, width_um: f64) -> f64 {
    let r = rules.lookup(metal, ctx, width_um, far_um(rules)).unwrap();
    r.fringe + r.coupling
}
