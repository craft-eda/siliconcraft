//! A hand-made technology (`m1`, `via1`, `m2`, 1000 units per micron), a library with one cell
//! and the sky130hd rules file.

use std::sync::Arc;

use sc_api::diag::Diagnostic;
use sc_core::geom::{Point, Rect};
use sc_core::id::{FootprintId, LayerId, LibCellId, ModuleId, NetId};
use sc_db::library::{
    DelayKind, Footprint, Layer, LayerKind, Library, Master, MasterClass, MasterFrame, MasterPin,
    PinAntenna, PinDirection, PinThresholds, PinUse, RouteRules, Shape, Symmetry, ViaDef,
};
use sc_db::{Db, LibSet, LoadedLib, Seg};
use sc_extract::extract;
use sc_kernel::Job;
use sc_rcx_rules::Rules;

pub const M1: LayerId = LayerId::new(0);
pub const V1: LayerId = LayerId::new(1);
pub const M2: LayerId = LayerId::new(2);

/// The fringe and coupling of the table `Metal 1 OVER 0` of the sky130hd file, in fF/um:
/// the row at the spacing 0.34 um and the last row, which stands for no neighbour.
pub const NEAR: f64 = 0.051_284_4 + 0.013_380_1;
pub const FAR: f64 = 0.039_159_5;

pub fn pt(x: i32, y: i32) -> Point {
    Point { x, y }
}

pub fn rules() -> Rules {
    let data = include_bytes!("../../../sc-rcx-rules/data/sky130hd-rcx_patterns.rules");
    sc_rcx_rules::read(data, "sky130hd").unwrap().0
}

pub fn metal_of(l: LayerId) -> Option<u8> {
    match l.raw() {
        0 => Some(1),
        2 => Some(2),
        _ => None,
    }
}

fn layer(name: &str, kind: LayerKind, r: Option<f64>) -> Layer {
    Layer {
        name: name.into(),
        kind,
        direction: None,
        pitch: pt(340, 340),
        offset: pt(0, 0),
        width: 140,
        r_kohm_per_um: r,
        c_ff_per_um: None,
        via_r_kohm: None,
    }
}

fn library() -> LibSet {
    let pin = MasterPin {
        name: "a".into(),
        direction: PinDirection::Input,
        use_: PinUse::Signal,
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
            layer: M1,
            rect: Rect {
                lo: pt(-100, -100),
                hi: pt(100, 100),
            },
        }],
        pad: None,
        antenna: PinAntenna::default(),
    };
    let master = Master {
        name: "BUF".into(),
        class: MasterClass::Core,
        size: pt(10, 10),
        site: None,
        symmetry: Symmetry::default(),
        area_um2: Some(1.0),
        dont_use: false,
        special: Vec::new(),
        has_liberty: true,
        liberty_footprint: None,
        estimated: false,
        buses: Vec::new(),
        pins: vec![pin],
        obstructions: Vec::new(),
        seq: None,
        arcs: Vec::new(),
        family: None,
        footprint: FootprintId::new(0),
        io: None,
        frame: MasterFrame::default(),
    };
    let route = RouteRules {
        vias: vec![ViaDef {
            name: "via1_lib".into(),
            default: true,
            bottom: M1,
            cut: V1,
            top: M2,
            shapes: Vec::new(),
            r_kohm: Some(0.015),
            generated: None,
        }],
        ..RouteRules::default()
    };
    let library = Library {
        route,
        name: "ext".into(),
        dbu_per_micron: 1000,
        manufacturing_grid: 5,
        delay: DelayKind::Liberty,
        ref_slew: None,
        thresholds: sc_db::library::Thresholds::default(),
        design_rules: sc_db::library::DesignRules::default(),
        wire_loads: sc_db::library::WireLoads::default(),
        source_units: None,
        inputs: Vec::new(),
        layers: vec![
            layer("m1", LayerKind::Routing, Some(0.125)),
            layer("via1", LayerKind::Cut, None),
            layer("m2", LayerKind::Routing, Some(0.0625)),
        ],
        sites: Vec::new(),
        masters: vec![master],
        families: Vec::new(),
        footprints: vec![Footprint {
            members: vec![LibCellId::new(0)],
        }],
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
        let mut db = Db::new();
        let mut t = db.begin();
        t.set_libs(library()).unwrap();
        let top = t.add_module("top");
        let _ = t.commit("start");
        World { db, top }
    }

    /// Adds nets with the given names and the routing `f` makes for them in one commit.
    pub fn route<const N: usize>(
        &mut self,
        names: [&str; N],
        f: impl FnOnce(&mut sc_db::Txn<'_>, [NetId; N]),
    ) -> [NetId; N] {
        let mut t = self.db.begin();
        let nets = names.map(|n| t.add_net(n, self.top).unwrap());
        f(&mut t, nets);
        let _ = t.commit("route");
        nets
    }
}

pub fn wire(net: NetId, layer: LayerId, a: Point, b: Point, width: i32) -> Seg {
    Seg::wire(net, layer, a, b, width)
}

pub type Out = (Vec<(NetId, sc_db::RcNet)>, Vec<Diagnostic>);

pub fn run(w: &World, rules: &Rules, metal: &dyn Fn(LayerId) -> Option<u8>) -> Out {
    extract(&w.db.snapshot(), rules, metal, &Job::new(None)).unwrap()
}

pub fn rc_of(out: &Out, net: NetId) -> &sc_db::RcNet {
    &out.0.iter().find(|(n, _)| *n == net).unwrap().1
}

pub fn total(rc: &sc_db::RcNet) -> f64 {
    rc.gnd.iter().sum()
}

pub fn node_at(rc: &sc_db::RcNet, layer: LayerId, p: Point) -> usize {
    rc.nodes
        .iter()
        .position(|n| n.layer == Some(layer) && n.at == p)
        .unwrap()
}
