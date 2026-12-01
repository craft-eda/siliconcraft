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
use sc_buffer::buffered::{BufNetIn, BufOut, BufSink, BufWire, BufferedModel, SinkEst};
use sc_core::id::{DpRegionId, InstId, ModuleId, NetId, PinId};
use sc_db::Db;
use sc_db::library::WireLoads;
use sc_kernel::Job;

use crate::codes::{SYN0426, SYN0427, SYN0437};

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

    /// The buffered-net model (`timing.buffered`) the delay pass asks for a node's structural
    /// sinks, or `None` with the model off.
    fn buffered(&self) -> Option<&dyn BufferedModel> {
        None
    }
}

/// The timer wire source of a placed wire model.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlacedWire {
    /// A Steiner tree per net on the trial placement (`timing.wire = steiner`).
    Steiner,
}

/// A wire model with a buffered-net model on top of it.
pub struct BufferedWire {
    inner: Box<dyn WireModel>,
    model: std::sync::Arc<dyn BufferedModel>,
}

impl BufferedWire {
    /// `inner` with the model `model`.
    #[must_use]
    pub fn new(
        inner: Box<dyn WireModel>,
        model: std::sync::Arc<dyn BufferedModel>,
    ) -> BufferedWire {
        BufferedWire { inner, model }
    }
}

impl WireModel for BufferedWire {
    fn name(&self) -> &str {
        self.inner.name()
    }

    fn net(&self, net: &NetShape) -> Option<NetWire> {
        self.inner.net(net)
    }

    fn placed(&self) -> Option<PlacedWire> {
        self.inner.placed()
    }

    fn buffered(&self) -> Option<&dyn BufferedModel> {
        Some(&*self.model)
    }
}

/// The model's load and worst hop of a node with `sinks` structural sinks of `pin_cap_ff` fF in
/// all, or `None` when the model does not select it. There are no places (`BufWire::None`, only
/// the gain depth) and no cell yet: the driver class is that of a source without a drive, and the
/// hop is the tangent's intercept, since the pass has no driver slew. The larger edge of each.
#[must_use]
pub fn buffered_load(model: &dyn BufferedModel, sinks: u32, pin_cap_ff: f64) -> Option<(f64, f64)> {
    let n = sinks as usize;
    let drive = model.ideal_drive_class(0)?;
    let cap = pin_cap_ff / f64::from(sinks.max(1));
    let terms = vec![
        BufSink {
            at: None,
            cap_ff: [cap; 2],
        };
        n
    ];
    let q = BufNetIn {
        group: 0,
        drive,
        driver_at: None,
        sinks: &terms,
        wire: BufWire::None,
    };
    let (mut rise, mut fall) = (vec![SinkEst::default(); n], vec![SinkEst::default(); n]);
    let mut area = Vec::new();
    let mut out = BufOut {
        sink: [&mut rise, &mut fall],
        area_at: &mut area,
    };
    let e = model.net(&q, &mut out)?;
    let hop = rise
        .iter()
        .chain(&fall)
        .fold(0.0_f64, |m, s| m.max(f64::from(s.delay0_ps)));
    Some((e.driver_load_ff[0].max(e.driver_load_ff[1]), hop))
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

/// The wire model `span`: a net of `k` sinks is `k` edges of `um_per_sink` um, each with the unit
/// resistance and capacitance of the wire estimate of the flow. The total wire of a netlist is
/// then the sum of its edge lengths, which for a datapath is its span in bit distances times
/// the bit pitch (`um_per_sink` is that sum over the sink pins). No placement is read.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SpanWire {
    /// The length of the wire to one sink pin in um.
    pub um_per_sink: f64,
    /// The unit resistance in kOhm per um.
    pub r_kohm_per_um: f64,
    /// The unit capacitance in fF per um.
    pub c_ff_per_um: f64,
}

impl WireModel for SpanWire {
    fn name(&self) -> &'static str {
        "span"
    }

    fn net(&self, net: &NetShape) -> Option<NetWire> {
        if net.sinks == 0 {
            return None;
        }
        let len = self.um_per_sink * f64::from(net.sinks);
        Some(NetWire {
            cap_ff: self.c_ff_per_um * len,
            res_kohm: self.r_kohm_per_um * len,
        })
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

/// The wire model `wlm`: the wire of a net from the default wire-load model of the library
/// (Liberty `default_wire_load`).
///
/// The length of a net comes from its fanout, the number of sinks. The `fanout_length` table
/// gives the lengths as published, so a length may fall as the fanout grows. The `slope` gives
/// the linear fanout length beyond the longest length of the table (Liberty Reference Manual
/// R-2020.09, p95; User Guide Volume 1, p53): a fanout above the last entry has the longest
/// length plus the `slope` per fanout above the fanout of that entry. Two readings are ours, the
/// references say nothing on them: a fanout between two entries is interpolated linearly, and a
/// fanout below the first entry takes the first length. The capacitance and the resistance are
/// the model's values per unit length times the length: the capacitance in fF, and the
/// resistance converted from the `pulling_resistance_unit` of the library to kOhm (also our
/// reading, since the reference gives the `resistance` of a `wire_load` group no unit). A net
/// with no sink has no wire.
#[derive(Clone, Debug, PartialEq)]
pub struct WlmWire {
    model: String,
    cap_ff_per_len: f64,
    res_kohm_per_len: f64,
    slope: f64,
    table: Vec<(u32, f64)>,
    /// The first entry with the longest length.
    longest: (u32, f64),
}

impl WlmWire {
    /// The wire model of the default model of `wire_loads`.
    ///
    /// # Errors
    /// The note `SYN0426` when there is no default model (the library has no `wire_load` group,
    /// or no default that names one), and the error `SYN0427` when the model lacks its
    /// capacitance, resistance, slope or table, and the error `SYN0437` when the library has no
    /// `pulling_resistance_unit` to read the resistance in.
    pub fn new(wire_loads: &WireLoads) -> Result<WlmWire, Diagnostic> {
        let Some(m) = wire_loads.default_model() else {
            let why = match (&wire_loads.default, wire_loads.models.is_empty()) {
                (_, true) => "the library has no `wire_load` group",
                (None, false) => "the library has no `default_wire_load`",
                (Some(_), false) => "the library's `default_wire_load` names no group",
            };
            return Err(Diagnostic::new(
                SYN0426,
                format!("{why}: the wire model `wlm` gives no wire"),
            ));
        };
        let mut missing = Vec::new();
        for (v, name) in [
            (m.capacitance_ff, "capacitance"),
            (m.resistance, "resistance"),
            (m.slope, "slope"),
        ] {
            if v.is_none() {
                missing.push(name);
            }
        }
        if m.fanout_length.is_empty() {
            missing.push("fanout_length");
        }
        if !missing.is_empty() {
            return Err(Diagnostic::new(
                SYN0427,
                format!("wire load `{}` has no {}", m.name, missing.join(", no ")),
            ));
        }
        let Some(unit_ohm) = wire_loads.resistance_unit_ohm else {
            return Err(Diagnostic::new(
                SYN0437,
                format!(
                    "wire load `{}` has a resistance and the library has no usable \
                     `pulling_resistance_unit` to read it in",
                    m.name
                ),
            ));
        };
        let longest = m
            .fanout_length
            .iter()
            .copied()
            .reduce(|a, b| if b.1 > a.1 { b } else { a })
            .unwrap_or_default();
        Ok(WlmWire {
            model: m.name.clone(),
            cap_ff_per_len: m.capacitance_ff.unwrap_or_default(),
            res_kohm_per_len: m.resistance.unwrap_or_default() * unit_ohm / 1000.0,
            slope: m.slope.unwrap_or_default(),
            table: m.fanout_length.clone(),
            longest,
        })
    }

    /// The name of the wire-load model in use.
    #[must_use]
    pub fn model(&self) -> &str {
        &self.model
    }

    /// The length of a net of `fanout` sinks, in the distance unit of the library. Zero for no
    /// sink.
    #[must_use]
    pub fn length(&self, fanout: u32) -> f64 {
        let t = &self.table;
        if fanout == 0 {
            return 0.0;
        }
        let (first, first_len) = t[0];
        if fanout <= first {
            return first_len;
        }
        let last = t[t.len() - 1].0;
        if fanout > last {
            let (at, len) = self.longest;
            return len + f64::from(fanout - at) * self.slope;
        }
        // Between two entries: the last entry not above `fanout` and the one after it.
        let hi = t.partition_point(|&(f, _)| f <= fanout);
        let (fa, la) = t[hi - 1];
        if fa == fanout {
            return la;
        }
        let (fb, lb) = t[hi];
        la + (lb - la) * f64::from(fanout - fa) / f64::from(fb - fa)
    }
}

impl WireModel for WlmWire {
    fn name(&self) -> &'static str {
        "wlm"
    }

    fn net(&self, net: &NetShape) -> Option<NetWire> {
        if net.sinks == 0 {
            return None;
        }
        let len = self.length(net.sinks);
        Some(NetWire {
            cap_ff: self.cap_ff_per_len * len,
            res_kohm: self.res_kohm_per_len * len,
        })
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
    /// The net of each literal that has one, ascending by literal, a literal with copies of
    /// its gate once for each copy in copy order (copy 0 first): the signals of the module
    /// (ports, register and instance outputs, roots of gates) and every wire of the cover, on
    /// the net of its driver. Constants have none. A source with a buffer tree has its own net
    /// first and one more for each gate of the tree, so it has one row more than `gates`.
    pub nets: Vec<(Lit, NetId)>,
    /// The gate of each cover root, ascending by literal: the instance whose output drives the
    /// net of the literal. One row per root, not per instance: a cell with several outputs
    /// (a full or half adder) has a row for each root it drives, all with the same instance. A
    /// root with copies of its gate has a row for each copy, in copy order; a source with a
    /// buffer tree has a row for each gate of the tree, which are the last rows of its
    /// literal in `nets`. Code that counts
    /// or visits gates by instance uses [`ModuleNets::units`].
    pub gates: Vec<(Lit, InstId)>,
}

impl ModuleNets {
    /// The net of literal `l`: of its first copy.
    #[must_use]
    pub fn net(&self, l: Lit) -> Option<NetId> {
        self.nets_of(l).first().map(|e| e.1)
    }

    /// The rows of literal `l` in `nets`: one per copy of its gate, in copy order; one for a
    /// signal without copies, none without a net; for a source with a buffer tree the net of
    /// the source and then one for each gate.
    #[must_use]
    pub fn nets_of(&self, l: Lit) -> &[(Lit, NetId)] {
        rows_of(&self.nets, l)
    }

    /// The rows of literal `l` in `gates`: one per copy of its gate, in copy order.
    #[must_use]
    pub fn gates_of(&self, l: Lit) -> &[(Lit, InstId)] {
        rows_of(&self.gates, l)
    }

    /// Whether a signal has more than one net: a literal is on two rows of `nets`. That is a
    /// root with copies of its gate, or a source with a buffer tree (copy 0 is the source's
    /// own net, the gates are copies 1 up and are the last rows of `gates_of`).
    #[must_use]
    pub fn has_copies(&self) -> bool {
        self.nets.windows(2).any(|w| w[0].0 == w[1].0)
            || self.gates.windows(2).any(|w| w[0].0 == w[1].0)
    }

    /// The gate instances as units: for each row of `gates` the position of its unit, and the
    /// instance of each unit. Units are numbered in the order of the first row of an instance,
    /// so a module without a cell of several outputs has the identity.
    #[must_use]
    pub fn units(&self) -> (Vec<usize>, Vec<InstId>) {
        let mut at: std::collections::BTreeMap<u32, usize> = std::collections::BTreeMap::new();
        let mut insts = Vec::new();
        let rows = self
            .gates
            .iter()
            .map(|&(_, i)| {
                *at.entry(i.raw()).or_insert_with(|| {
                    insts.push(i);
                    insts.len() - 1
                })
            })
            .collect();
        (rows, insts)
    }

    /// Whether literal `l` is the root of a gate.
    #[must_use]
    pub fn is_gate(&self, l: Lit) -> bool {
        !self.gates_of(l).is_empty()
    }
}

/// The rows of `rows` (ascending by literal) of literal `l`.
fn rows_of<T>(rows: &[(Lit, T)], l: Lit) -> &[(Lit, T)] {
    let lo = rows.partition_point(|e| e.0.raw() < l.raw());
    let n = rows[lo..].partition_point(|e| e.0.raw() == l.raw());
    &rows[lo..lo + n]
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
        // The model on top keeps the source.
        let on = BufferedWire::new(trial, std::sync::Arc::new(FromSinks(10)));
        assert_eq!(on.placed(), Some(PlacedWire::Steiner));
        assert!(on.buffered().is_some());
        assert!(wire_model("wlm").is_none());
    }

    /// The default model `Small` of the sky130 hd library, as published.
    fn sky130_wire_loads() -> WireLoads {
        use sc_db::library::WireLoad;
        WireLoads {
            models: vec![WireLoad {
                name: "Small".into(),
                area: None,
                capacitance_ff: Some(0.0142),
                resistance: Some(0.0745),
                slope: Some(8.3631),
                fanout_length: vec![
                    (1, 23.2746),
                    (2, 32.1136),
                    (3, 48.4862),
                    (4, 64.0974),
                    (5, 86.2649),
                    (6, 84.2649),
                ],
            }],
            default: Some("Small".into()),
            default_mode: Some("top".into()),
            resistance_unit_ohm: Some(1000.0),
            selections: Vec::new(),
        }
    }

    #[test]
    fn wlm_gives_the_sky130_wire_at_fanout_1_and_4() {
        let w = WlmWire::new(&sky130_wire_loads()).unwrap();
        assert_eq!((w.name(), w.model()), ("wlm", "Small"));
        for (sinks, len) in [(1, 23.2746), (4, 64.0974)] {
            let got = w
                .net(&NetShape {
                    sinks,
                    pin_cap_ff: 1.0,
                })
                .unwrap();
            assert_eq!(w.length(sinks), len);
            assert_eq!(got.cap_ff, 0.0142 * len, "fanout {sinks}");
            assert_eq!(got.res_kohm, 0.0745 * len, "fanout {sinks}");
        }
        // The table is not monotone: fanout 6 is shorter than fanout 5, as published.
        assert!(w.length(6) < w.length(5));
    }

    #[test]
    fn wlm_beyond_the_table_adds_the_slope_per_fanout() {
        let w = WlmWire::new(&sky130_wire_loads()).unwrap();
        // The longest length is 86.2649 at fanout 5, not the last entry (84.2649 at fanout 6).
        assert_eq!(w.length(6), 84.2649);
        assert_eq!(w.length(7), 86.2649 + 2.0 * 8.3631);
        assert!((w.length(7) - 102.9911).abs() < 1e-9);
        assert_eq!(w.length(10), 86.2649 + 5.0 * 8.3631);
        let got = w
            .net(&NetShape {
                sinks: 10,
                pin_cap_ff: 1.0,
            })
            .unwrap();
        assert_eq!(got.cap_ff, 0.0142 * (86.2649 + 5.0 * 8.3631));
    }

    #[test]
    fn wlm_interpolates_between_entries_and_has_no_wire_without_sinks() {
        let mut wl = sky130_wire_loads();
        wl.models[0].fanout_length = vec![(2, 10.0), (4, 30.0)];
        let w = WlmWire::new(&wl).unwrap();
        assert_eq!(w.length(3), 20.0);
        // Below the first entry the first length applies.
        assert_eq!(w.length(1), 10.0);
        assert_eq!(w.length(0), 0.0);
        assert_eq!(
            w.net(&NetShape {
                sinks: 0,
                pin_cap_ff: 0.0
            }),
            None
        );
    }

    #[test]
    fn wlm_without_a_default_model_is_the_note_syn0426() {
        let mut named_none = sky130_wire_loads();
        named_none.default = Some("Gone".into());
        let mut no_default = sky130_wire_loads();
        no_default.default = None;
        for (wl, why) in [
            (WireLoads::default(), "the library has no `wire_load` group"),
            (no_default, "the library has no `default_wire_load`"),
            (
                named_none,
                "the library's `default_wire_load` names no group",
            ),
        ] {
            let d = WlmWire::new(&wl).unwrap_err();
            assert_eq!(d.code(), &SYN0426, "{why}");
            assert_eq!(d.severity(), sc_api::diag::Severity::Note);
            assert_eq!(
                d.message,
                format!("{why}: the wire model `wlm` gives no wire")
            );
        }
    }

    #[test]
    fn wlm_reads_the_resistance_in_the_library_unit() {
        let net = NetShape {
            sinks: 1,
            pin_cap_ff: 1.0,
        };
        for (unit, kohm_per_len) in [
            (1000.0, 0.0745),
            (1.0, 0.0745 / 1000.0),
            (10.0, 0.0745 / 100.0),
        ] {
            let mut wl = sky130_wire_loads();
            wl.resistance_unit_ohm = Some(unit);
            let w = WlmWire::new(&wl).unwrap();
            let got = w.net(&net).unwrap().res_kohm;
            assert!(
                (got - kohm_per_len * 23.2746).abs() < 1e-12,
                "{unit} ohm: {got}"
            );
        }
        let mut wl = sky130_wire_loads();
        wl.resistance_unit_ohm = None;
        let d = WlmWire::new(&wl).unwrap_err();
        assert_eq!(d.code(), &SYN0437);
        assert_eq!(d.severity(), sc_api::diag::Severity::Error);
        assert_eq!(
            d.message,
            "wire load `Small` has a resistance and the library has no usable \
             `pulling_resistance_unit` to read it in"
        );
    }

    #[test]
    fn wlm_with_an_incomplete_model_is_the_error_syn0427() {
        let mut wl = sky130_wire_loads();
        wl.models[0].slope = None;
        wl.models[0].resistance = None;
        let d = WlmWire::new(&wl).unwrap_err();
        assert_eq!(d.code(), &SYN0427);
        assert_eq!(d.severity(), sc_api::diag::Severity::Error);
        assert_eq!(d.message, "wire load `Small` has no resistance, no slope");
        let mut wl = sky130_wire_loads();
        wl.models[0].fanout_length.clear();
        let d = WlmWire::new(&wl).unwrap_err();
        assert_eq!(d.message, "wire load `Small` has no fanout_length");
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

#[cfg(test)]
pub(crate) use mock::FromSinks;

#[cfg(test)]
mod mock {
    use super::{BufNetIn, BufOut, BufferedModel, SinkEst};
    use sc_buffer::buffered::BufNetEst;

    /// A model that selects a node of at least this many sinks: load 6 fF by edge, hop 2 ps at
    /// each sink.
    #[derive(Debug)]
    pub(crate) struct FromSinks(pub(crate) usize);

    impl BufferedModel for FromSinks {
        fn net(&self, q: &BufNetIn<'_>, out: &mut BufOut<'_>) -> Option<BufNetEst> {
            if q.sinks.len() < self.0 {
                return None;
            }
            let hop = SinkEst {
                delay0_ps: 2.0,
                per_slew: 0.0,
                slew_ps: 1.0,
                per_um: 0.0,
            };
            out.sink[0].fill(hop);
            out.sink[1].fill(hop);
            Some(BufNetEst {
                driver_load_ff: [6.0, 5.0],
                buffers: 1,
                area_um2: 1.0,
            })
        }

        fn fingerprint(&self) -> u64 {
            self.0 as u64
        }

        fn drive_class_of(
            &self,
            _: &dyn sc_buffer::StageModel,
            _: u8,
            _: sc_core::id::LibCellId,
            _: u16,
            _: sc_core::geom::Point,
        ) -> Result<Option<u8>, sc_api::diag::Diagnostic> {
            Ok(Some(0))
        }

        fn ideal_drive_class(&self, _: u8) -> Option<u8> {
            Some(0)
        }
    }
}

/// The times of a region of module `module` (the nets of its literals in `e`, which may be a
/// copy of the module the table names) made of `gates`: the arrivals at `leaves`, the required
/// times and loads at `roots`.
///
/// The leaf of a literal without a net has no arrival. The net of a root is the one of the copy
/// of the gate that is in the region: the nets of a literal are the net of a source first (when
/// the gates are a buffer tree on it) and then one for each gate.
///
/// # Errors
/// The errors of the timer.
pub fn region_times(
    timing: &mut sc_timing::Timing,
    e: &ModuleNets,
    module: ModuleId,
    gates: &[InstId],
    leaves: &[Lit],
    roots: &[Lit],
    job: &Job,
) -> Result<crate::ModuleTimes, Diagnostic> {
    let region: std::collections::BTreeSet<u32> = gates.iter().map(|i| i.raw()).collect();
    let leaf_nets: Vec<Option<NetId>> = leaves.iter().map(|&l| e.net(l)).collect();
    let root_nets: Vec<Option<NetId>> = roots
        .iter()
        .map(|&l| {
            let rows = e.nets_of(l);
            let skip = rows.len().saturating_sub(e.gates_of(l).len());
            e.gates_of(l)
                .iter()
                .position(|g| region.contains(&g.1.raw()))
                .and_then(|k| rows.get(skip + k))
                .map(|r| r.1)
                .or_else(|| e.net(l))
        })
        .collect();
    let b = timing.boundary(module, gates, &leaf_nets, &root_nets, job)?;
    Ok(crate::ModuleTimes::from_boundary(leaves, roots, &b))
}
