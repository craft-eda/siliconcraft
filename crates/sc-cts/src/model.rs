//! The delay model of the inner loop (extension point E7) and the limits of a build.
//!
//! Values are `f64` in ps, fF and kOhm (kOhm times fF is ps), positions in database units.
//! A wire of length `l` with downstream capacitance `C` has the Elmore delay
//! `r l (c l / 2 + C)` \[@elmore48\]. A clock cell is characterised by the caller at one input
//! slew (the slew limit): its delay and output slew as straight lines in the load, fitted to
//! the timer's tables. The slew at a sink adds `k` times the Elmore delay of the wire to the
//! driver slew, the one-pole response between the slew thresholds, with
//! `k = ln((1 - p_lo) / (1 - p_hi))` for the slew thresholds `p_lo` and `p_hi` of the library.

/// The wire of the clock nets: resistance and capacitance per database unit.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WireRc {
    /// kOhm per database unit.
    pub r: f64,
    /// fF per database unit.
    pub c: f64,
}

impl WireRc {
    /// The Elmore delay in ps of a wire of `len` database units into `load_ff`.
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
    /// The input capacitance in fF.
    pub in_cap_ff: f64,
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
}

/// The delay model of the inner loop: the wire, the cells and the slew of a stage. Builders
/// read delays only through it, so another model (a table, a timer callback) plugs in.
pub trait DelayModel: Sync {
    /// The wire.
    fn wire(&self) -> WireRc;
    /// The cells, weakest first: a builder takes the first one that meets the limits.
    fn cells(&self) -> &[CellModel];
    /// The delay in ps of cell `i` driving `load_ff`.
    fn delay(&self, i: usize, load_ff: f64) -> f64;
    /// The output slew in ps of cell `i` driving `load_ff`.
    fn slew(&self, i: usize, load_ff: f64) -> f64;
    /// The slew a wire with Elmore delay `elmore_ps` adds at its sink.
    fn wire_slew(&self, elmore_ps: f64) -> f64;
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
