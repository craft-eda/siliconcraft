//! The timing that synthesis reads: the [`TimingProvider`] trait with its [`DelayMode`], the
//! [`WireModel`] trait with [`NoWire`], and [`LitNets`], the table from the literals of the
//! Bit IR to the nets of the netlist that `map_design` writes.
//!
//! The provider times a mapped netlist with the real timer; `sc-app` implements it on the
//! netlist timer, so this crate does not depend on `sc-timing`. It reads the timer and never
//! writes constraints. Times are late (setup) times in ps. Every time is given per scenario
//! (`TimingProvider::scenarios` of them, 1 today), laid out scenario by scenario after each
//! cut point: the value of cut point `i` in scenario `s` is at `i * scenarios + s`.
//!
//! A boundary time is a scalar per cut point: the arrival is the latest over the timing tags
//! and the two edges; the required time is the earliest over the tags that have one (a false
//! path has none) and the two edges. The design page "Slack and wire models" gives the rules.

use sc_api::diag::Diagnostic;
use sc_bit::{BModuleId, Lit};
use sc_core::id::{DpRegionId, InstId, ModuleId, NetId, PinId};
use sc_db::Db;
use sc_kernel::Job;

/// How the provider computes the delay of an arc.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DelayMode {
    /// The timer as it is, on the NLDM tables: exact for the netlist as mapped.
    Nldm,
    /// The fitted line at the actual stage gain, unclamped, plus an ideal buffer tree on a net
    /// whose gain exceeds the target: slack as if buffering had already run.
    Gain,
    /// The NLDM tables after design-rule buffering of a scratch copy.
    NldmDrc,
}

impl DelayMode {
    /// The mode of the knob value `nldm`, `gain` or `nldm_drc`.
    #[must_use]
    pub fn from_knob(s: &str) -> Option<DelayMode> {
        match s {
            "nldm" => Some(DelayMode::Nldm),
            "gain" => Some(DelayMode::Gain),
            "nldm_drc" => Some(DelayMode::NldmDrc),
            _ => None,
        }
    }

    /// The knob value of the mode.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            DelayMode::Nldm => "nldm",
            DelayMode::Gain => "gain",
            DelayMode::NldmDrc => "nldm_drc",
        }
    }
}

/// What a wire model is asked about a net of the netlist.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NetShape {
    /// The pins that read the net.
    pub sinks: u32,
    /// The capacitance of those pins in fF.
    pub pin_cap_ff: f64,
}

/// The wire of a net as a lumped capacitance and resistance.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NetWire {
    /// The wire capacitance in fF, besides the pins.
    pub cap_ff: f64,
    /// The wire resistance in kOhm.
    pub res_kohm: f64,
}

/// A model of the wires of a netlist before placement: an argument of the provider.
pub trait WireModel: Send + Sync {
    /// The knob value of the model (`none`, ...).
    fn name(&self) -> &str;

    /// The wire of a net, or `None` for no wire: the net is its pin capacitances plus
    /// `set_load`.
    fn net(&self, net: &NetShape) -> Option<NetWire>;

    /// The timer wire source this model names on a trial placement, or `None` for a lumped
    /// model. A placed model gives no wire through [`WireModel::net`]; the provider times the
    /// netlist on the placement overlay with the named source, and `sc-app` maps the name to
    /// the timer. This crate does not name the timer.
    fn placed(&self) -> Option<PlacedWire> {
        None
    }

    /// The cap of high-fanout nets (`timing.hfn.*`) that the delay pass applies to a node's
    /// structural load, or `None` for no cap.
    fn hfn(&self) -> Option<HfnCap> {
        None
    }
}

/// The timer wire source of a placed wire model.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlacedWire {
    /// A Steiner tree per net on the trial placement (`timing.wire = steiner`).
    Steiner,
}

/// The cap of high-fanout nets: a node with at least `threshold` structural sinks has no wire
/// and the load [`HfnCap::load_ff`]. The timer applies the same rule to the load terminals of
/// its nets (`sc_timing::hfn`); a test in `sc-app` pins both to the same value.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HfnCap {
    /// The sinks from which a node is capped.
    pub threshold: u32,
    /// The capacitance of one sink in fF.
    pub pin_cap_ff: f64,
}

impl HfnCap {
    /// The load in fF of a capped node: `threshold` sinks of `pin_cap_ff` each.
    #[must_use]
    pub fn load_ff(&self) -> f64 {
        f64::from(self.threshold) * self.pin_cap_ff
    }
}

/// A wire model with the cap of high-fanout nets on top of it.
pub struct CappedWire {
    inner: Box<dyn WireModel>,
    cap: HfnCap,
}

impl CappedWire {
    /// `inner` with the cap `cap`.
    #[must_use]
    pub fn new(inner: Box<dyn WireModel>, cap: HfnCap) -> CappedWire {
        CappedWire { inner, cap }
    }
}

impl WireModel for CappedWire {
    fn name(&self) -> &str {
        self.inner.name()
    }

    fn net(&self, net: &NetShape) -> Option<NetWire> {
        self.inner.net(net)
    }

    fn placed(&self) -> Option<PlacedWire> {
        self.inner.placed()
    }

    fn hfn(&self) -> Option<HfnCap> {
        Some(self.cap)
    }
}

/// The wire model `none`: no wire on any net, the pin capacitances plus `set_load`.
#[derive(Clone, Copy, Debug, Default)]
pub struct NoWire;

impl WireModel for NoWire {
    fn name(&self) -> &'static str {
        "none"
    }

    fn net(&self, _: &NetShape) -> Option<NetWire> {
        None
    }
}

/// The wire model `trial`: a trial placement, then a Steiner tree per net. It gives no lumped
/// wire; it names the timer's Steiner source (`WireModel::placed`).
#[derive(Clone, Copy, Debug, Default)]
pub struct TrialWire;

impl WireModel for TrialWire {
    fn name(&self) -> &'static str {
        "trial"
    }

    fn net(&self, _: &NetShape) -> Option<NetWire> {
        None
    }

    fn placed(&self) -> Option<PlacedWire> {
        Some(PlacedWire::Steiner)
    }
}

/// The wire model of the knob value `name`, or `None` for a name without a model.
#[must_use]
pub fn wire_model(name: &str) -> Option<Box<dyn WireModel>> {
    match name {
        "none" => Some(Box::new(NoWire)),
        "trial" => Some(Box::new(TrialWire)),
        _ => None,
    }
}

/// The nets and gates of one module that `map_design` wrote.
#[derive(Clone, Debug, PartialEq)]
pub struct ModuleNets {
    /// The module of the Bit IR.
    pub bit: BModuleId,
    /// The module of the netlist.
    pub module: ModuleId,
    /// The net of each literal that has one, ascending by literal: the signals of the module
    /// (ports, register and instance outputs, roots of gates) and every wire of the cover, on
    /// the net of its driver. Constants have none.
    pub nets: Vec<(Lit, NetId)>,
    /// The gate of each cover root, ascending by literal: the instance whose output drives the
    /// net of the literal.
    pub gates: Vec<(Lit, InstId)>,
}

impl ModuleNets {
    /// The net of literal `l`.
    #[must_use]
    pub fn net(&self, l: Lit) -> Option<NetId> {
        self.nets
            .binary_search_by_key(&l.raw(), |e| e.0.raw())
            .ok()
            .map(|i| self.nets[i].1)
    }

    /// Whether literal `l` is the root of a gate.
    #[must_use]
    pub fn is_gate(&self, l: Lit) -> bool {
        self.gates
            .binary_search_by_key(&l.raw(), |e| e.0.raw())
            .is_ok()
    }
}

/// The table from literals to nets of a mapped netlist, one entry per module in Bit IR module
/// order.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LitNets {
    /// The modules, ascending by Bit IR module.
    pub modules: Vec<ModuleNets>,
}

impl LitNets {
    /// The entry of Bit IR module `m`.
    #[must_use]
    pub fn module(&self, m: BModuleId) -> Option<&ModuleNets> {
        self.modules
            .binary_search_by_key(&m.raw(), |e| e.bit.raw())
            .ok()
            .map(|i| &self.modules[i])
    }
}

/// The boundary times of one module.
#[derive(Clone, Debug, PartialEq)]
pub struct Bounds {
    /// The scenarios of each time.
    pub scenarios: usize,
    /// The cut points that feed the logic of the module, ascending: the literals of its nets
    /// that no gate of the module drives (input ports, register, latch, instance and cell
    /// outputs).
    pub inputs: Vec<Lit>,
    /// The arrival at each input, at its driver pin; NaN where no arrival reaches it.
    pub arrival: Vec<f64>,
    /// The cut points that the logic of the module drives, ascending: the literals whose nets
    /// have a sink other than a gate input of the module (output ports, register, latch and
    /// cell inputs, instance inputs).
    pub outputs: Vec<Lit>,
    /// The required time at each output: the earliest over those sinks.
    pub required: Vec<f64>,
    /// The load in fF at each output of its sinks outside the module: the output ports with
    /// their `set_load` and the input pins behind instance inputs and output ports of the
    /// module, as the timer sees them (the late load, the larger edge).
    pub load: Vec<f64>,
}

/// The times of one datapath region.
#[derive(Clone, Debug, PartialEq)]
pub struct RegionBounds {
    /// The scenarios of each time.
    pub scenarios: usize,
    /// The input pins of instances of the region whose net is driven from outside it,
    /// ascending.
    pub inputs: Vec<PinId>,
    /// The arrival at each input pin; NaN where none reaches it.
    pub arrival: Vec<f64>,
    /// The output pins of instances of the region with a sink outside it, ascending.
    pub outputs: Vec<PinId>,
    /// The required time at each output pin; infinite where no constraint reaches it.
    pub required: Vec<f64>,
    /// The worst slack over the output pins, per scenario; infinite without one.
    pub slack: Vec<f64>,
}

/// Timing for synthesis: boundary times and slack of a mapped netlist, read from one timer
/// state under one delay mode and one wire model.
pub trait TimingProvider {
    /// The delay mode.
    fn delay(&self) -> DelayMode;

    /// The wire model.
    fn wire(&self) -> &dyn WireModel;

    /// The number of scenarios of every time.
    fn scenarios(&self) -> usize {
        1
    }

    /// The boundary times of Bit IR module `m`.
    ///
    /// # Errors
    /// The errors of the timer; `SYN0704` for a module the table lacks.
    fn bounds(&mut self, m: BModuleId, job: &Job) -> Result<Bounds, Diagnostic>;

    /// The slack of each literal of module `m` at the driver of its net, in the order given
    /// (a literal's values follow one another, scenario by scenario): the slack of a cover
    /// root is that of its gate's output pin. Infinite for a literal no constraint reaches;
    /// NaN for a literal without a net.
    ///
    /// # Errors
    /// As [`TimingProvider::bounds`].
    fn slack(&mut self, m: BModuleId, lits: &[Lit], job: &Job) -> Result<Vec<f64>, Diagnostic>;

    /// The times of a region of module `m` that a scoped map replaces, made of the gate
    /// instances `gates` (ascending): for each literal of `inputs` the arrival at the driver
    /// pin of its net (NaN where none reaches it); for each literal of `outputs` the earliest
    /// required time over the sinks of its net outside the region (infinite without one) and
    /// the load of those sinks in fF. The result lists the literals in the order given.
    ///
    /// # Errors
    /// As [`TimingProvider::bounds`].
    fn times(
        &mut self,
        m: BModuleId,
        gates: &[InstId],
        inputs: &[Lit],
        outputs: &[Lit],
        job: &Job,
    ) -> Result<Bounds, Diagnostic>;

    /// The times of datapath region `r`, from the region tags on instances.
    ///
    /// # Errors
    /// The errors of the timer.
    fn region_bounds(&mut self, r: DpRegionId, job: &Job) -> Result<RegionBounds, Diagnostic>;

    /// Times the design of `db` again, with `nets` the table of its netlist.
    ///
    /// # Errors
    /// The errors of the timer and of the delay mode.
    fn refresh(&mut self, db: &Db, nets: LitNets, job: &Job) -> Result<(), Diagnostic>;

    /// The notes and warnings of the timer and of the provider since it was made or last
    /// refreshed, in the order raised.
    fn notes(&self) -> &[Diagnostic];
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn placed_models_name_their_source() {
        assert_eq!(wire_model("none").unwrap().placed(), None);
        let trial = wire_model("trial").unwrap();
        assert_eq!(trial.name(), "trial");
        assert_eq!(trial.placed(), Some(PlacedWire::Steiner));
        let shape = NetShape {
            sinks: 3,
            pin_cap_ff: 1.0,
        };
        assert_eq!(trial.net(&shape), None);
        // The cap of high-fanout nets keeps the source.
        let capped = CappedWire::new(
            trial,
            HfnCap {
                threshold: 10,
                pin_cap_ff: 1.0,
            },
        );
        assert_eq!(capped.placed(), Some(PlacedWire::Steiner));
        assert!(wire_model("wlm").is_none());
    }

    #[test]
    fn delay_modes_by_name() {
        for m in [DelayMode::Nldm, DelayMode::Gain, DelayMode::NldmDrc] {
            assert_eq!(DelayMode::from_knob(m.name()), Some(m));
        }
        assert_eq!(DelayMode::from_knob("estimate"), None);
    }

    #[test]
    fn the_none_wire_model_has_no_wire() {
        let w = wire_model("none").unwrap_or_else(|| Box::new(NoWire));
        assert_eq!(w.name(), "none");
        let q = NetShape {
            sinks: 3,
            pin_cap_ff: 4.5,
        };
        assert_eq!(w.net(&q), None);
        assert!(wire_model("wlm").is_none());
    }

    #[test]
    fn lookups_by_literal_and_module() {
        let l = |n: u32, c: bool| Lit::new(sc_bit::NodeId::new(n), c);
        let m = ModuleNets {
            bit: BModuleId::new(1),
            module: ModuleId::new(0),
            nets: vec![(l(2, false), NetId::new(5)), (l(3, true), NetId::new(7))],
            gates: vec![(l(3, true), InstId::new(1))],
        };
        assert_eq!(m.net(l(3, true)), Some(NetId::new(7)));
        assert_eq!(m.net(l(3, false)), None);
        assert!(m.is_gate(l(3, true)) && !m.is_gate(l(2, false)));
        let t = LitNets { modules: vec![m] };
        assert!(t.module(BModuleId::new(1)).is_some());
        assert!(t.module(BModuleId::new(0)).is_none());
    }
}
