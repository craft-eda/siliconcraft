//! The delay model of `cts.build` that times each built stage as the timer does.
//!
//! The builders keep the tables of `build.rs` (`Tabled`) for their choices; the figures of a
//! built tree ([`sc_cts::node_times`], and with it the balance of `sc_cts::tune`, the offsets
//! of the gate inputs and the balance across gates) come from the timer's stage
//! (`Timer::stage_calc_on` on the clock wire): `StageCalc::arc_stage_detail` per edge with the
//! slew that reaches the driver, the Steiner tree of the stage, the effective capacitance of
//! the driver, the sink waveforms at the thresholds of each sink pin. A buffer drives from its
//! output pin, its input pin at the planned point; the root pin is driven by the gate of the
//! tree above (its arc from the gate input, so its delay at the slew that reaches it counts in
//! the latencies) or, at a clock source, by an ideal driver with the source's slew
//! (`StageCalc::ideal_stage_detail`, the timer's port without a driving cell).

use std::collections::BTreeMap;

use craft_core::geom::Point;
use craft_core::id::{LibCellId, PinId};
use craft_db::{Design, MasterRef};
use sc_buffer::{StageDetail, StageSink};
use sc_ctree::{Adopted, Obj};
use sc_cts::model::Drive;
use sc_cts::{CellModel, DelayModel, Tabled, WireRc};
use sc_timing::stage::StageCalc;

use super::build::Cells;

/// The arcs of the gates at the roots of the trees below them, by handle, and the handle of
/// each (gate input pin, cell): the gate's own cell and the cells that can stand for a clock
/// gate (`gates::larger`).
#[derive(Clone, Debug, Default)]
pub(super) struct Roots {
    /// Per handle: the cell and its input and output pin.
    pub arcs: Vec<(LibCellId, u16, u16)>,
    /// The handle of a gate input pin (raw ID) as a cell.
    pub of: BTreeMap<(u32, LibCellId), u32>,
}

impl Roots {
    /// The handle of the gate at input pin `pin` as `cell`.
    pub fn get(&self, pin: PinId, cell: LibCellId) -> Option<u32> {
        self.of.get(&(pin.raw(), cell)).copied()
    }

    /// The arcs of every gate of `a` that drives a tree below it, in tree order.
    #[allow(
        clippy::many_single_char_names,
        reason = "pins and trees in short names"
    )]
    pub fn of_trees(d: &Design, a: &Adopted) -> Roots {
        let mut roots = Roots::default();
        let Some(libs) = d.libs.as_deref() else {
            return roots;
        };
        for t in a.record.trees() {
            let (Some(g), Obj::Pin(out)) = (t.meta().parent_gate, t.root()) else {
                continue;
            };
            let input = PinId::new(g);
            let (Some((old, from, _)), Some((_, to, inst))) = (
                super::build::master_pin(d, input),
                super::build::master_pin(d, out),
            ) else {
                continue;
            };
            let MasterRef::LibCell(own) = d.insts.master.get(inst.raw()).to_owned() else {
                continue;
            };
            let mut cands = vec![own];
            if libs.master(own).seq.is_some() {
                cands.extend(super::gates::larger(libs, own));
            }
            for c in cands {
                let master = libs.master(c);
                let at = |name: &str| {
                    master
                        .pins
                        .iter()
                        .position(|p| p.name == name)
                        .and_then(|i| u16::try_from(i).ok())
                };
                let (Some(from_pin), Some(to_pin)) =
                    (at(&old.pins[from].name), at(&old.pins[to].name))
                else {
                    continue;
                };
                let h = u32::try_from(roots.arcs.len()).unwrap_or(u32::MAX);
                roots.arcs.push((c, from_pin, to_pin));
                roots.of.insert((g, c), h);
            }
        }
        roots
    }
}

/// The model of `cts.build`: the tables of the cells for the builders, the stage of the timer
/// for the figures of a built tree.
pub(super) struct Timed<'a> {
    /// The tables.
    pub base: &'a Tabled,
    /// The timer's stage calculation on the clock wire.
    pub calc: StageCalc<'a>,
    /// The cells, their pins and the place of the output pin from the input pin.
    pub cells: &'a Cells,
    /// The gates at the roots.
    pub roots: &'a Roots,
}

impl DelayModel for Timed<'_> {
    fn wire(&self) -> WireRc {
        self.base.wire()
    }

    fn cells(&self) -> &[CellModel] {
        self.base.cells()
    }

    fn delay(&self, i: usize, load_ff: f64) -> f64 {
        self.base.delay(i, load_ff)
    }

    fn slew(&self, i: usize, load_ff: f64) -> f64 {
        self.base.slew(i, load_ff)
    }

    fn wire_slew(&self, elmore_ps: f64) -> f64 {
        self.base.wire_slew(elmore_ps)
    }

    fn delay_at(&self, i: usize, load_ff: f64, in_slew_ps: f64) -> f64 {
        self.base.delay_at(i, load_ff, in_slew_ps)
    }

    fn slew_at(&self, i: usize, load_ff: f64, in_slew_ps: f64) -> f64 {
        self.base.slew_at(i, load_ff, in_slew_ps)
    }

    fn assumed_slew(&self) -> f64 {
        self.base.assumed_slew()
    }

    fn stage_wire(&self, driver: Point, leaves: &[Point]) -> Option<i64> {
        self.base.stage_wire(driver, leaves)
    }

    fn stage(
        &self,
        drive: Drive,
        at: Point,
        leaves: &[StageSink],
        in_slew_ps: [f64; 2],
    ) -> Option<StageDetail> {
        let got = match drive {
            Drive::Cell(c) => {
                let (from, to) = self.cells.pins[c];
                let off = self.cells.out_off[c];
                let out = Point {
                    x: at.x + off.x,
                    y: at.y + off.y,
                };
                self.calc
                    .arc_stage_detail(self.cells.ids[c], from, to, out, leaves, in_slew_ps)
            }
            Drive::Root(Some(h)) => {
                let &(cell, from, to) = self.roots.arcs.get(h as usize)?;
                self.calc
                    .arc_stage_detail(cell, from, to, at, leaves, in_slew_ps)
            }
            Drive::Root(None) => self.calc.ideal_stage_detail(at, leaves, in_slew_ps),
        };
        let none = sc_buffer::SinkWire {
            delay_ps: f64::NAN,
            slew_ps: f64::NAN,
        };
        Some(got.unwrap_or_else(|_| StageDetail {
            load_ff: [f64::NAN; 2],
            delay_ps: [f64::NAN; 2],
            out_slew_ps: [f64::NAN; 2],
            sink: [vec![none; leaves.len()], vec![none; leaves.len()]],
        }))
    }
}
