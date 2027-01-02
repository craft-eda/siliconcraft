//! The delay model of the inner loop (extension point E7) and the limits of a build.
//!
//! Values are `f64` in ps, fF and kOhm (kOhm times fF is ps), positions in database units.
//! A wire of length `l` with downstream capacitance `C` has the Elmore delay
//! `r l (c l / 2 + C)` \[@elmore48\]. The slew at a sink adds `k` times the Elmore delay of the
//! wire to the driver slew, the one-pole response between the slew thresholds, with
//! `k = ln((1 - p_lo) / (1 - p_hi))` for the slew thresholds `p_lo` and `p_hi` of the library.
//!
//! Two models of a clock cell:
//!
//! - [`Linear`]: delay and output slew as straight lines in the load, at one input slew.
//! - [`Tabled`]: delay and output slew as tables over the input slew and the load, read as the
//!   timer reads a Liberty table (linear between the points of an axis and beyond its ends,
//!   one axis after the other \[@liberty-ug1, p. 244\]). The builders read it at one assumed
//!   input slew ([`Tabled::in_slew_ps`]), since the stage above a node is built after it;
//!   [`crate::evaluate`] reads it at the slew that reaches each buffer from the stage above.
//!   The load of a stage is its pins and the rectilinear Steiner tree of them
//!   ([`DelayModel::stage_wire`], FLUTE \[@flute08\] through `sc-steiner`), the wire the timer and
//!   the router make of the net; the planned topology and its detours are not built.

use craft_core::geom::Point;
use craft_core::id::LibCellId;
use sc_buffer::{StageDetail, StageSink};
use sc_steiner::{Lut, SteinerKnobs};

/// The wire of the clock nets: resistance and capacitance per database unit.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WireRc {
    /// kOhm per database unit.
    pub r: f64,
    /// fF per database unit.
    pub c: f64,
}

impl WireRc {
    /// The Elmore delay in ps of a wire of `len` database units into `load_ff`. This is a lumped
    /// closed-form model of one uniform wire, not the tree Elmore of `craft_core::rc::elmore`: the
    /// clock tree builder prices a segment by its length and has no RC tree to sweep.
    #[must_use]
    pub fn elmore(&self, len: i64, load_ff: f64) -> f64 {
        #[allow(
            clippy::cast_precision_loss,
            reason = "a wire length in DBU is far below 2^52"
        )]
        let l = len as f64;
        self.r * l * (self.c * l / 2.0 + load_ff)
    }

    /// The capacitance in fF of a wire of `len` database units.
    #[must_use]
    pub fn cap(&self, len: i64) -> f64 {
        #[allow(
            clippy::cast_precision_loss,
            reason = "a wire length in DBU is far below 2^52"
        )]
        let l = len as f64;
        self.c * l
    }
}

/// One clock cell as the builder sees it: a buffer with straight-line delay and slew in its
/// load, characterised at one input slew.
#[derive(Clone, Debug, PartialEq)]
pub struct CellModel {
    /// The name, for messages.
    pub name: String,
    /// The input capacitance in fF, the larger of the two edges.
    pub in_cap_ff: f64,
    /// The library cell and input pin, as `sc_buffer::StageSink::pin`: a model that times stages
    /// reads the capacitance per edge and the thresholds of the input of the cell there; `None`
    /// for a cell with no library pin (`in_cap_ff` on both edges).
    pub in_pin: Option<(LibCellId, u16)>,
    /// The delay at zero load in ps.
    pub d0_ps: f64,
    /// The delay per fF of load, in kOhm.
    pub r_kohm: f64,
    /// The output slew at zero load in ps.
    pub s0_ps: f64,
    /// The output slew per fF of load, in kOhm.
    pub rs_kohm: f64,
    /// The capacitance limit of the output in fF.
    pub max_cap_ff: f64,
    /// The area in um^2.
    pub area_um2: f64,
    /// The width in database units: the least distance from its input pin to the input pin of
    /// a cell it drives, since two cells cannot share a point. 0 takes the planned points.
    pub width_dbu: i64,
}

/// The delay model of the inner loop: the wire, the cells and the slew of a stage. Builders
/// read delays only through it, so another model (a table, a timer callback) plugs in.
pub trait DelayModel: Sync {
    /// The wire.
    fn wire(&self) -> WireRc;
    /// The cells, weakest first: a builder takes the first one that meets the limits.
    fn cells(&self) -> &[CellModel];
    /// The delay in ps of cell `i` driving `load_ff` on the active edge (the rising edge at
    /// the output, which clocks the registers of a tree of buffers), at the assumed input slew
    /// ([`DelayModel::assumed_slew`]).
    fn delay(&self, i: usize, load_ff: f64) -> f64;
    /// The worse output slew in ps of the two edges of cell `i` driving `load_ff`, at the
    /// assumed input slew: the slew the limits are checked on.
    fn slew(&self, i: usize, load_ff: f64) -> f64;
    /// The slew a wire with Elmore delay `elmore_ps` adds at its sink.
    fn wire_slew(&self, elmore_ps: f64) -> f64;
    /// The delay in ps of cell `i` driving `load_ff` at the input slew `in_slew_ps`; a model
    /// without input slew gives [`DelayModel::delay`].
    fn delay_at(&self, i: usize, load_ff: f64, in_slew_ps: f64) -> f64 {
        let _ = in_slew_ps;
        self.delay(i, load_ff)
    }
    /// The output slew in ps of the active edge of cell `i` driving `load_ff` at the input slew
    /// `in_slew_ps`, the slew the next stage sees; a model without input slew gives
    /// [`DelayModel::slew`].
    fn slew_at(&self, i: usize, load_ff: f64, in_slew_ps: f64) -> f64 {
        let _ = in_slew_ps;
        self.slew(i, load_ff)
    }
    /// The input slew in ps the builders assume at a buffer whose driver is not built yet; 0
    /// for a model without input slew.
    fn assumed_slew(&self) -> f64 {
        0.0
    }
    /// The wire in database units that a stage from `driver` to `leaves` has once built: the
    /// rectilinear Steiner tree of its pins, which the timer and the router make of the net.
    /// `None` for a model that takes the planned wire (topology and detours) as built.
    fn stage_wire(&self, driver: Point, leaves: &[Point]) -> Option<i64> {
        let _ = (driver, leaves);
        None
    }
    /// The times of one built stage per edge (index 0 rise, 1 fall), as the timer has them:
    /// `drive` at `at` (the input pin of a buffer, the root pin) with the input slews
    /// `in_slew_ps` driving `leaves` (the place, load and library pin of each). The
    /// delay of the driver, its output slew and per leaf the wire delay and the slew there.
    /// `None` for a model that times the planned wire by its Elmore delay ([`crate::node_times`]
    /// then does); a failed calculation gives NaN values.
    fn stage(
        &self,
        drive: Drive,
        at: Point,
        leaves: &[StageSink],
        in_slew_ps: [f64; 2],
    ) -> Option<StageDetail> {
        let _ = (drive, at, leaves, in_slew_ps);
        None
    }
}

/// The driver of a stage for [`DelayModel::stage`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Drive {
    /// A buffer of the cell with this index.
    Cell(usize),
    /// The root pin, driven by what the model names by this handle ([`crate::Built::root_drive`]),
    /// a gate of the tree above; `None` is an ideal driver: no delay, the slew of the root at
    /// the pin and no resistance (a clock port without a driving cell).
    Root(Option<u32>),
}

/// The characterised straight-line model.
#[derive(Clone, Debug, PartialEq)]
pub struct Linear {
    /// The wire.
    pub wire: WireRc,
    /// The cells, weakest first.
    pub cells: Vec<CellModel>,
    /// `ln((1 - p_lo) / (1 - p_hi))` of the slew thresholds.
    pub slew_k: f64,
}

impl DelayModel for Linear {
    fn wire(&self) -> WireRc {
        self.wire
    }

    fn cells(&self) -> &[CellModel] {
        &self.cells
    }

    fn delay(&self, i: usize, load_ff: f64) -> f64 {
        let c = &self.cells[i];
        c.d0_ps + c.r_kohm * load_ff
    }

    fn slew(&self, i: usize, load_ff: f64) -> f64 {
        let c = &self.cells[i];
        c.s0_ps + c.rs_kohm * load_ff
    }

    fn wire_slew(&self, elmore_ps: f64) -> f64 {
        self.slew_k * elmore_ps
    }
}

/// The delay and output slew of one cell over the input slew and the load, row by row: the
/// value at `slews[j]` and `loads[k]` is at `j * loads.len() + k`. Both axes rise strictly
/// and have at least two points.
#[derive(Clone, Debug, PartialEq)]
pub struct StageTable {
    /// The input slews in ps.
    pub slews: Vec<f64>,
    /// The loads in fF.
    pub loads: Vec<f64>,
    /// The delays in ps of the active edge (the rising output).
    pub delay: Vec<f64>,
    /// The output slews in ps of the active edge.
    pub slew: Vec<f64>,
    /// The worse output slew in ps of the two edges, for the limits.
    pub worst_slew: Vec<f64>,
}

/// The segment of `axis` that `x` falls in (the first or last below or above it) and the
/// fraction of `x` along it, which lies outside `[0, 1]` beyond the ends.
fn segment(axis: &[f64], x: f64) -> (usize, f64) {
    let n = axis.len();
    let k = axis[1..n - 1].partition_point(|&a| a <= x);
    let (a, b) = (axis[k], axis[k + 1]);
    (k, (x - a) / (b - a))
}

impl StageTable {
    /// The value of `v` (`delay` or `slew`) at `in_slew` and `load`: linear on each axis inside
    /// and beyond its ends, the slew axis after the load axis.
    ///
    /// A table of the characterised stage, not of a Liberty file, and sc-cts has no `craft-db`
    /// edge for the shared lookup; this one is kept for that reason.
    fn read(&self, v: &[f64], in_slew: f64, load: f64) -> f64 {
        let (j, u) = segment(&self.slews, in_slew);
        let (k, t) = segment(&self.loads, load);
        let n = self.loads.len();
        let row = |r: usize| {
            let a = v[r * n + k];
            a + t * (v[r * n + k + 1] - a)
        };
        let (a, b) = (row(j), row(j + 1));
        a + u * (b - a)
    }

    /// The delay in ps at `in_slew` and `load`.
    #[must_use]
    pub fn delay_at(&self, in_slew: f64, load: f64) -> f64 {
        self.read(&self.delay, in_slew, load)
    }

    /// The output slew in ps of the active edge at `in_slew` and `load`, at least 0.
    #[must_use]
    pub fn slew_at(&self, in_slew: f64, load: f64) -> f64 {
        self.read(&self.slew, in_slew, load).max(0.0)
    }

    /// The worse output slew in ps of the two edges at `in_slew` and `load`, at least 0.
    #[must_use]
    pub fn worst_slew_at(&self, in_slew: f64, load: f64) -> f64 {
        self.read(&self.worst_slew, in_slew, load).max(0.0)
    }
}

/// The tabled model: per cell a [`StageTable`], read by the builders at one input slew.
#[derive(Clone, Debug, PartialEq)]
pub struct Tabled {
    /// The wire.
    pub wire: WireRc,
    /// The cells, weakest first; their straight lines are not read.
    pub cells: Vec<CellModel>,
    /// The table of each cell.
    pub tables: Vec<StageTable>,
    /// `ln((1 - p_lo) / (1 - p_hi))` of the slew thresholds.
    pub slew_k: f64,
    /// The input slew the builders assume at every buffer, in ps.
    pub in_slew_ps: f64,
    /// The parameters of the Steiner trees of the stages, those of the timer; `None` takes the
    /// planned wire.
    pub steiner: Option<SteinerKnobs>,
}

impl DelayModel for Tabled {
    fn wire(&self) -> WireRc {
        self.wire
    }

    fn cells(&self) -> &[CellModel] {
        &self.cells
    }

    fn delay(&self, i: usize, load_ff: f64) -> f64 {
        self.tables[i].delay_at(self.in_slew_ps, load_ff)
    }

    fn slew(&self, i: usize, load_ff: f64) -> f64 {
        self.tables[i].worst_slew_at(self.in_slew_ps, load_ff)
    }

    fn wire_slew(&self, elmore_ps: f64) -> f64 {
        self.slew_k * elmore_ps
    }

    fn delay_at(&self, i: usize, load_ff: f64, in_slew_ps: f64) -> f64 {
        self.tables[i].delay_at(in_slew_ps, load_ff)
    }

    fn slew_at(&self, i: usize, load_ff: f64, in_slew_ps: f64) -> f64 {
        self.tables[i].slew_at(in_slew_ps, load_ff)
    }

    fn assumed_slew(&self) -> f64 {
        self.in_slew_ps
    }

    fn stage_wire(&self, driver: Point, leaves: &[Point]) -> Option<i64> {
        let k = self.steiner.as_ref()?;
        if let [one] = leaves {
            return Some(craft_core::geom::manhattan(driver, *one));
        }
        let lut = Lut::load().ok()?;
        let mut pins = Vec::with_capacity(leaves.len() + 1);
        pins.push((driver, 0u32));
        for (n, &p) in (1u32..).zip(leaves) {
            pins.push((p, n));
        }
        Some(sc_steiner::steiner(&pins, k, lut).length())
    }
}

/// The limits and targets of one build.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BuildLimits {
    /// The slew limit at every pin of the tree in ps.
    pub max_slew_ps: f64,
    /// The share of the slew and capacitance limits that a built stage may use.
    pub share: f64,
    /// The skew the merges may leave, in ps; 0 is zero skew.
    pub skew_bound_ps: f64,
    /// The most sinks of a leaf cluster.
    pub cluster_size: usize,
    /// The largest rectilinear diameter of a leaf cluster (its bounding box half perimeter) in
    /// database units.
    pub cluster_diameter_dbu: i64,
    /// The most wire a merge may add beyond the distance of its two subtrees to balance
    /// them (a detour), in database units.
    pub max_detour_dbu: i64,
}

/// Whether cell `i` drives a stage of load `load_ff` whose wire has the largest Elmore delay
/// `wire_ps` within the limits.
#[must_use]
pub fn stage_fits(
    m: &dyn DelayModel,
    lim: &BuildLimits,
    i: usize,
    load_ff: f64,
    wire_ps: f64,
) -> bool {
    let c = &m.cells()[i];
    load_ff <= lim.share * c.max_cap_ff
        && m.slew(i, load_ff) + m.wire_slew(wire_ps) <= lim.share * lim.max_slew_ps
}

/// The first cell (weakest first) that drives the stage within the limits, else the strongest.
/// The flag says whether the chosen cell fits.
#[must_use]
pub fn pick_cell(
    m: &dyn DelayModel,
    lim: &BuildLimits,
    load_ff: f64,
    wire_ps: f64,
) -> (usize, bool) {
    let n = m.cells().len();
    for i in 0..n {
        if stage_fits(m, lim, i, load_ff, wire_ps) {
            return (i, true);
        }
    }
    (n.saturating_sub(1), false)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table() -> StageTable {
        // delay = 100 + 2 C + 0.5 s, slew = 20 + 3 C + 0.1 s: planar, so every read is exact.
        let slews = vec![50.0, 150.0, 300.0];
        let loads = vec![2.0, 10.0, 40.0, 100.0];
        let mut delay = Vec::new();
        let mut slew = Vec::new();
        for &s in &slews {
            for &c in &loads {
                delay.push(100.0 + 2.0 * c + 0.5 * s);
                slew.push(20.0 + 3.0 * c + 0.1 * s);
            }
        }
        StageTable {
            slews,
            loads,
            delay,
            worst_slew: slew.iter().map(|x| x + 5.0).collect(),
            slew,
        }
    }

    /// Inside, between the points and beyond both ends the read follows the plane.
    #[test]
    fn a_table_reads_linear_inside_and_beyond_its_ends() {
        let t = table();
        for (s, c) in [
            (100.0, 25.0),
            (50.0, 2.0),
            (10.0, 0.0),
            (400.0, 150.0),
            (300.0, 1.0),
        ] {
            let want = 100.0 + 2.0 * c + 0.5 * s;
            assert!((t.delay_at(s, c) - want).abs() < 1e-9, "{s} {c}");
            let want = 20.0 + 3.0 * c + 0.1 * s;
            assert!((t.slew_at(s, c) - want).abs() < 1e-9, "{s} {c}");
            assert!((t.worst_slew_at(s, c) - want - 5.0).abs() < 1e-9, "{s} {c}");
        }
    }

    /// The limits are checked on the worse edge, the delays are read on the active edge.
    #[test]
    fn the_limits_read_the_worse_edge_and_the_delays_the_active_one() {
        let m = Tabled {
            wire: WireRc { r: 0.0, c: 0.0 },
            cells: vec![CellModel {
                name: String::new(),
                in_cap_ff: 1.0,
                in_pin: None,
                d0_ps: 0.0,
                r_kohm: 0.0,
                s0_ps: 0.0,
                rs_kohm: 0.0,
                max_cap_ff: 1.0e6,
                area_um2: 1.0,
                width_dbu: 0,
            }],
            tables: vec![table()],
            slew_k: 1.0,
            in_slew_ps: 100.0,
            steiner: None,
        };
        // At 100 ps in and 10 fF: delay 170, active slew 60, worse slew 65.
        assert!((m.delay(0, 10.0) - 170.0).abs() < 1e-9);
        assert!((m.slew_at(0, 10.0, 100.0) - 60.0).abs() < 1e-9);
        assert!((m.slew(0, 10.0) - 65.0).abs() < 1e-9);
        let lim = BuildLimits {
            max_slew_ps: 62.0,
            share: 1.0,
            skew_bound_ps: 0.0,
            cluster_size: 1,
            cluster_diameter_dbu: 1,
            max_detour_dbu: 0,
        };
        assert!(!stage_fits(&m, &lim, 0, 10.0, 0.0));
    }
}
