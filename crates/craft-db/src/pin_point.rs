//! Where a pin is: the one point a viewer draws a marker or a fly-line end at.
//!
//! An instance pin is the centre of the bounding box of its library pin shapes, moved by the
//! origin and orientation of the instance ([`crate::library::Master::pin_point`]). An I/O pin of a
//! port is the centre of its shape, turned about its location. Both round the half unit down.

use craft_core::geom::{Point, centre2, oriented2};
use craft_core::id::{PinId, PortId};

use crate::design::Design;
use crate::{MasterRef, PlaceStatus};

/// Why a pin has no point.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoPoint {
    /// The row is dead or out of range.
    Dead,
    /// The instance is not placed.
    Unplaced,
    /// The instance is of a module, not a library cell.
    ModuleInstance,
    /// The design has no library set, or the cell is not in it.
    NoLibrary,
    /// The cell has no pin of this name.
    NoMasterPin,
    /// The library pin has no shapes.
    NoShapes,
    /// The port has no placed I/O pin with a shape.
    NoIoPin,
    /// The point does not fit 32 bits.
    OutOfRange,
}

impl NoPoint {
    /// The reason as a short stable name.
    #[must_use]
    pub fn reason(self) -> &'static str {
        match self {
            NoPoint::Dead => "dead",
            NoPoint::Unplaced => "unplaced",
            NoPoint::ModuleInstance => "module_instance",
            NoPoint::NoLibrary => "no_library",
            NoPoint::NoMasterPin => "no_master_pin",
            NoPoint::NoShapes => "no_shapes",
            NoPoint::NoIoPin => "no_io_pin",
            NoPoint::OutOfRange => "out_of_range",
        }
    }
}

impl Design {
    /// The point of instance pin `pin`.
    ///
    /// # Errors
    /// The reason the pin has none ([`NoPoint`]).
    pub fn pin_point(&self, pin: PinId) -> Result<Point, NoPoint> {
        let raw = pin.raw();
        if raw >= self.pins.len() || !*self.pins.alive.get(raw) {
            return Err(NoPoint::Dead);
        }
        let inst = self.pins.inst.get(raw).raw();
        if inst >= self.insts.len() || !*self.insts.alive.get(inst) {
            return Err(NoPoint::Dead);
        }
        let MasterRef::LibCell(cell) = *self.insts.master.get(inst) else {
            return Err(NoPoint::ModuleInstance);
        };
        if *self.insts.status.get(inst) == PlaceStatus::Unplaced {
            return Err(NoPoint::Unplaced);
        }
        let libs = self.libs.as_ref().ok_or(NoPoint::NoLibrary)?;
        if cell.raw() >= libs.cell_count() {
            return Err(NoPoint::NoLibrary);
        }
        let master = libs.master(cell);
        let name: &str = self.names.get(self.pins.port.get(raw).raw());
        let ix = master
            .pins
            .iter()
            .position(|p| p.name == name)
            .ok_or(NoPoint::NoMasterPin)?;
        if master.pins[ix].shapes.is_empty() {
            return Err(NoPoint::NoShapes);
        }
        let at = Point {
            x: *self.insts.x.get(inst),
            y: *self.insts.y.get(inst),
        };
        master
            .pin_point(ix, at, *self.insts.orient.get(inst))
            .ok_or(NoPoint::OutOfRange)
    }

    /// The point of a port: its first live, placed I/O pin with a shape, in id order. This finds
    /// the I/O pins of the port by reading the whole I/O pin table; [`Self::port_point_in`] takes
    /// them from an index.
    ///
    /// # Errors
    /// The reason the port has none ([`NoPoint`]).
    pub fn port_point(&self, port: PortId) -> Result<Point, NoPoint> {
        let rows: Vec<u32> = self
            .io_pins_of(port)
            .into_iter()
            .map(craft_core::id::IoPinId::raw)
            .collect();
        self.port_point_in(port, &rows)
    }

    /// As [`Self::port_point`], for a port whose live I/O pin rows are given (ascending). The cost
    /// is the rows given.
    ///
    /// # Errors
    /// The reason the port has none ([`NoPoint`]).
    pub fn port_point_in(&self, port: PortId, io_pins: &[u32]) -> Result<Point, NoPoint> {
        if port.raw() >= self.ports.len() || !*self.ports.alive.get(port.raw()) {
            return Err(NoPoint::Dead);
        }
        let t = &self.io_pins;
        for &i in io_pins {
            if *t.status.get(i) == PlaceStatus::Unplaced {
                continue;
            }
            let shape = *t.shape.get(i);
            if shape.lo.x == shape.hi.x || shape.lo.y == shape.hi.y {
                continue;
            }
            let c2 = centre2(std::iter::once(shape)).ok_or(NoPoint::OutOfRange)?;
            let off = oriented2(c2, [0, 0], *t.orient.get(i));
            let at = *t.at.get(i);
            let f = |a: i32, o: i64| i32::try_from(i64::from(a) + o.div_euclid(2)).ok();
            return match (f(at.x, off[0]), f(at.y, off[1])) {
                (Some(x), Some(y)) => Ok(Point { x, y }),
                _ => Err(NoPoint::OutOfRange),
            };
        }
        Err(NoPoint::NoIoPin)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use craft_core::geom::{Orient, Point, Rect};
    use craft_core::id::{FootprintId, LayerId, LibCellId};

    use super::*;
    use crate::Db;
    use crate::library::*;
    use crate::tables::PortDir;

    fn rect(x0: i32, y0: i32, x1: i32, y1: i32) -> Rect {
        Rect::new(Point { x: x0, y: y0 }, Point { x: x1, y: y1 })
    }

    fn pin(name: &str, shapes: Vec<Rect>) -> MasterPin {
        MasterPin {
            must_join_ports: Vec::new(),
            via_in_pin_only: false,
            name: name.into(),
            direction: PinDirection::Input,
            use_: PinUse::Signal,
            cap_ff: 0.0,
            rise_cap_ff: None,
            fall_cap_ff: None,
            max_transition_ps: None,
            max_cap_ff: None,
            function: None,
            three_state: None,
            shapes: shapes
                .into_iter()
                .map(|rect| Shape {
                    mask: None,
                    layer: LayerId::new(0),
                    rect,
                })
                .collect(),
            thresholds: PinThresholds::default(),
            max_fanout: None,
            fanout_load: None,
            pad: None,
            antenna: crate::library::PinAntenna::default(),
            internal: Vec::new(),
            supply: None,
            related: crate::library::RelatedPins::default(),
            power_down: None,
            low_power: crate::library::PinLowPower::default(),
            pulse: crate::library::PinPulse::default(),
        }
    }

    /// One cell, 460 x 2720: `two` has two shapes (box [100,200,340,440], centre (220,320)),
    /// `bare` has none.
    fn libs() -> crate::LibSet {
        let master = Master {
            fixed_mask: false,
            mask_shift: Vec::new(),
            name: "C".into(),
            class: MasterClass::Core,
            size: Point { x: 460, y: 2720 },
            site: None,
            symmetry: Symmetry::default(),
            area_um2: None,
            dont_use: false,
            special: Vec::new(),
            has_liberty: false,
            liberty_footprint: None,
            vt_class: None,
            estimated: false,
            buses: Vec::new(),
            pins: vec![
                pin("bare", Vec::new()),
                pin(
                    "two",
                    vec![rect(100, 200, 140, 240), rect(300, 400, 340, 440)],
                ),
            ],
            obstructions: Vec::new(),
            seq: None,
            arcs: Vec::new(),
            family: None,
            footprint: FootprintId::new(0),
            io: None,
            frame: crate::library::MasterFrame::default(),
            leakage_nw: None,
            leakage_states: Vec::new(),
            low_power: crate::library::MasterLowPower::default(),
        };
        let library = Library {
            fixed_mask: false,
            mask_shift: Vec::new(),
            rcx_rules: None,
            rc_model: None,
            extra: crate::library::LibraryExtra::default(),
            route: RouteRules::default(),
            name: "t".into(),
            dbu_per_micron: 1000,
            manufacturing_grid: 5,
            delay: DelayKind::Unit { delay_ps: 1.0 },
            ref_slew: None,
            thresholds: Thresholds::default(),
            design_rules: DesignRules::default(),
            wire_loads: crate::library::WireLoads::default(),
            nom_voltage_v: None,
            operating_conditions: Vec::new(),
            default_operating_conditions: None,
            source_units: None,
            inputs: Vec::new(),
            layers: vec![Layer {
                masks: None,
                name: "M1".into(),
                kind: LayerKind::Routing,
                direction: Some(Direction::Horizontal),
                pitch: Point { x: 100, y: 100 },
                offset: Point { x: 0, y: 0 },
                width: 50,
                r_kohm_per_um: None,
                c_ff_per_um: None,
                via_r_kohm: None,
            }],
            sites: Vec::new(),
            masters: vec![master],
            families: Vec::new(),
            footprints: vec![Footprint {
                members: vec![LibCellId::new(0)],
            }],
        };
        crate::LibSet::from_libraries(
            "tt",
            vec![crate::LoadedLib {
                path: "t.sclib".into(),
                digest: [0; 32],
                library: Arc::new(library),
            }],
        )
        .unwrap()
    }

    fn at(x: i32, y: i32) -> Point {
        Point { x, y }
    }

    #[test]
    fn the_centre_of_all_shapes_in_all_eight_orientations() {
        // Centre (220, 320) in a 460 x 2720 box; each result is the point moved by the
        // orientation about the lower-left corner of the oriented box, plus the origin (1000, 5000).
        let want = [
            (Orient::N, (220, 320)),
            (Orient::S, (240, 2400)),
            (Orient::W, (2400, 220)),
            (Orient::E, (320, 240)),
            (Orient::FN, (240, 320)),
            (Orient::FS, (220, 2400)),
            (Orient::FW, (320, 220)),
            (Orient::FE, (2400, 240)),
        ];
        for (orient, (x, y)) in want {
            let mut db = Db::new();
            let mut t = db.begin();
            t.set_libs(libs()).unwrap();
            let top = t.add_module("top");
            t.set_top(Some(top)).unwrap();
            let u = t
                .add_inst(
                    crate::ROOT_SCOPE,
                    "u",
                    top,
                    MasterRef::LibCell(LibCellId::new(0)),
                )
                .unwrap();
            let p = t.add_pin(u, "two").unwrap();
            t.place(u, at(1000, 5000), orient, PlaceStatus::Placed)
                .unwrap();
            let _ = t.commit("t");
            let snap = db.snapshot();
            let d = &snap.design;
            assert_eq!(d.pin_point(p), Ok(at(1000 + x, 5000 + y)), "{orient:?}");
        }
    }

    #[test]
    fn a_pin_without_a_point_says_why() {
        let mut db = Db::new();
        let mut t = db.begin();
        t.set_libs(libs()).unwrap();
        let top = t.add_module("top");
        let sub = t.add_module("sub");
        t.set_top(Some(top)).unwrap();
        let cell = MasterRef::LibCell(LibCellId::new(0));
        let u = t.add_inst(crate::ROOT_SCOPE, "u", top, cell).unwrap();
        let bare = t.add_pin(u, "bare").unwrap();
        let two = t.add_pin(u, "two").unwrap();
        let missing = t.add_pin(u, "nope").unwrap();
        let m = t
            .add_inst(crate::ROOT_SCOPE, "m", top, MasterRef::Module(sub))
            .unwrap();
        let mp = t.add_pin(m, "x").unwrap();
        t.place(m, at(0, 0), Orient::N, PlaceStatus::Placed)
            .unwrap();
        let _ = t.commit("t");
        let snap = db.snapshot();
        let d = &snap.design;
        // Not placed yet.
        assert_eq!(d.pin_point(two), Err(NoPoint::Unplaced));
        assert_eq!(NoPoint::Unplaced.reason(), "unplaced");
        assert_eq!(d.pin_point(mp), Err(NoPoint::ModuleInstance));
        let mut t = db.begin();
        t.place(u, at(0, 0), Orient::N, PlaceStatus::Placed)
            .unwrap();
        let _ = t.commit("t");
        let snap = db.snapshot();
        let d = &snap.design;
        assert_eq!(d.pin_point(bare), Err(NoPoint::NoShapes));
        assert_eq!(NoPoint::NoShapes.reason(), "no_shapes");
        assert_eq!(d.pin_point(missing), Err(NoPoint::NoMasterPin));
        assert_eq!(d.pin_point(PinId::new(99)), Err(NoPoint::Dead));
        assert_eq!(d.pin_point(two), Ok(at(220, 320)));
    }

    #[test]
    fn a_port_is_its_io_pin_centre_and_unplaced_has_none() {
        let mut db = Db::new();
        let mut txn = db.begin();
        let top = txn.add_module("top");
        txn.set_top(Some(top)).unwrap();
        let port_a = txn.add_port(top, "a", None, PortDir::Input).unwrap();
        let port_b = txn.add_port(top, "b", None, PortDir::Input).unwrap();
        let io_a = txn.add_io_pin(port_a).unwrap();
        txn.set_io_pin_shape(io_a, None, rect(-10, 0, 10, 40))
            .unwrap();
        txn.place_io_pin(io_a, at(500, 700), Orient::N, PlaceStatus::Placed)
            .unwrap();
        // A port with two I/O pins: the first is not placed, so the second gives the point.
        let port_c = txn.add_port(top, "c", None, PortDir::Input).unwrap();
        let first = txn.add_io_pin(port_c).unwrap();
        txn.set_io_pin_shape(first, None, rect(0, 0, 10, 10))
            .unwrap();
        let second = txn.add_io_pin(port_c).unwrap();
        txn.set_io_pin_shape(second, None, rect(0, 0, 10, 10))
            .unwrap();
        txn.place_io_pin(second, at(50, 60), Orient::N, PlaceStatus::Placed)
            .unwrap();
        let _ = txn.commit("t");
        let snap = db.snapshot();
        let d = &snap.design;
        assert_eq!(d.port_point(port_c), Ok(at(55, 65)));
        assert_eq!(
            d.port_point_in(port_c, &[first.raw(), second.raw()]),
            Ok(at(55, 65))
        );
        // Rows given by the caller are the only ones looked at.
        assert_eq!(
            d.port_point_in(port_c, &[first.raw()]),
            Err(NoPoint::NoIoPin)
        );
        assert_eq!(d.port_point(port_a), Ok(at(500, 720)));
        assert_eq!(d.port_point(port_b), Err(NoPoint::NoIoPin));
        assert_eq!(d.port_point(PortId::new(9)), Err(NoPoint::Dead));
    }
}
