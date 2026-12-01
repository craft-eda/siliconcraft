//! The timing that synthesis reads: the [`WireModel`] trait with [`NoWire`] and [`SpanWire`],
//! the buffered-net load of a node, [`LitNets`] (the table from the literals of the Bit IR to
//! the nets of the netlist that `map_design` writes) and [`region_times`], the times of a region
//! from the timer view [`sc_timing::Timing`].
//!
//! Times are late (setup) times in ps. A boundary time is a scalar per cut point: the arrival
//! is the latest over the timing tags and the two edges; the required time is the earliest over
//! the tags that have one (a false path has none) and the two edges. The design page "Slack and
//! wire models" gives the rules.

use sc_api::diag::Diagnostic;
use sc_bit::{BModuleId, Lit};
use sc_buffer::buffered::{BufNetIn, BufOut, BufSink, BufWire, BufferedModel, SinkEst};
use sc_core::id::{InstId, ModuleId, NetId};
use sc_kernel::Job;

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

    /// The buffered-net model (`timing.buffered`) the delay pass asks for a node's structural
    /// sinks, or `None` with the model off.
    fn buffered(&self) -> Option<&dyn BufferedModel> {
        None
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_none_wire_model_has_no_wire() {
        let w = NoWire;
        assert_eq!(w.name(), "none");
        let q = NetShape {
            sinks: 3,
            pin_cap_ff: 4.5,
        };
        assert_eq!(w.net(&q), None);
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
