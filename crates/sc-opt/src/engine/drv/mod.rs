//! The design-rule repair of the published resizer \[@openroad-rsz-design-code\]
//! (`RepairDesign.cc`) as a pass on a netlist: [`RepairDesign`].
//!
//! The kernels are plain data, no timer, no database:
//!
//! - `wire`: the walk over the buffered net of a driver (`repairNet`: wire, junction and load
//!   nodes), with the repeaters it asks for.
//! - `region`: the fanout repair by bisection of the load box (`subdivideRegion`,
//!   `makeRegionRepeaters`).
//! - `size`: the resize of a driver by least violation (`repairDriverSlew`) and the cap limit a
//!   slew left after it implies (`findSlewLoadCap`).
//!
//! `net` reads one driver net from the timer and makes its plan; this module is the order.
//!
//! The drivers that violate a limit are repaired from the outputs to the inputs: in reverse level
//! order, so a driver sees the loads its fan-out already repaired. Each level runs three
//! sub-waves: the fanout repair (its repeaters join the level, as the published repair repairs
//! the net of each repeater without the fanout check), the driver resizes at the clamped input
//! slews, and the repair of the Steiner tree from the driver's net. A sub-wave reads its nets in
//! parallel from one state of the timer, applies the edits in net order through
//! `engine::apply` (one transaction), places the new cells with the shared placer when
//! legalising, and syncs the timer only when it made an edit. The output is the same at any
//! thread count: the reads are pure and the apply is ordered. A resized driver loads the nets
//! on its input pins more, so they join the work at their own, lower level.
//!
//! Serial parts, edit sized or inherently ordered: the levels (a level reads what the level
//! above left), the apply and the sync. The levelisation is a linear pass over the graph nets
//! after a parallel read of their fan-in. The memory beyond the timer is one level of plans, the
//! level of every graph net (4 bytes) and, per thread, the arrays of the largest net.

use std::collections::{BTreeMap, BTreeSet};

use sc_api::diag::Diagnostic;
use sc_api::knob::Knobs;
use sc_buffer::Sizes;
use sc_core::id::{InstId, LibCellId, NetId};
use sc_db::dont_touch::DontTouch;
use sc_db::library::PinDirection;
use sc_db::{Db, DesignPlacement, InstOrigin};
use sc_kernel::{Analyses, Env, Lease, map_range, try_map_costed};
use sc_pass::{CheckKind, IrKind, Pass, PassMeta};
use sc_synth::{DontUse, NetlistSubject};
use sc_timing::cons::DrcClass;
use sc_timing::drc::{DrcNets, LimitMargin};
use sc_timing::types::VertexId;
use sc_timing::{HfnKnobs, Rules, Scenario, Timing, TimingKey};

use super::apply::{Applied, ApplyCx, apply, modules_of};
use super::elmore::shape_factor;
use super::family::Edit;
use super::legacy::{pruned_buffers, with_ready};
use super::moves::TARGET_LOAD_FACTOR;
use super::read::Basis;
use crate::buffers::{Buf, buffer_set, usable_buffers};
use crate::codes::{DRV_LIMIT_BELOW_BUFFER, DRV_NO_PROGRESS, DRV_SUMMARY};
use crate::hier_state::HierState;
use crate::hooks::{Fault, armed};
use crate::knobs::{OptBufferKnobs, OptKnobs, OptRepairDesignKnobs};
use crate::names::Names;
use crate::pass_placer::PassPlacer;
use crate::segment::HierDelta;
use net::{Cx, DrvFaults, Facts, Net, Params, Planned};

pub mod net;
pub mod region;
pub mod size;
pub mod wire;

/// The fanout limit of a driver that has none from the constraints, the library or
/// `opt.max_fanout`.
pub const FANOUT_BACKSTOP: f64 = 50.0;

/// The violations of the three classes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Counts {
    /// Pins over their slew limit.
    pub slew: u64,
    /// Drivers over their capacitance limit.
    pub cap: u64,
    /// Drivers over their fanout limit.
    pub fanout: u64,
}

/// What a run did.
#[derive(Clone, Debug, Default)]
pub struct DrvOutcome {
    /// The violations at the start.
    pub start: Counts,
    /// The violations at the end.
    pub end: Counts,
    /// The nets that got an edit.
    pub nets: u64,
    /// The buffers inserted.
    pub buffers: u64,
    /// The drivers resized.
    pub resizes: u64,
    /// The levels walked.
    pub levels: u64,
    /// The waves that made an edit (each one syncs the timer once).
    pub syncs: u64,
    /// The segments the walk gave up.
    pub stalls: u64,
    /// The limits below what the strongest buffer meets.
    pub below: u64,
    /// The plans the edit could not make (a load in another module of the net).
    pub left_module: u64,
    /// The edits the guard of the marked objects left out.
    pub left_guard: u64,
}

/// The pass: repairs the slew, capacitance, fanout and (with `max_wire_length_um`) length
/// violations of a placed netlist.
pub struct RepairDesign {
    /// The sizes of the cells.
    pub sizes: Sizes,
    /// The buffers a repeater may be.
    pub buffers: Vec<LibCellId>,
    /// What steers the design-rule reads of the timer.
    pub rules: Rules,
    /// The longest wire in um, 0 for none.
    pub max_wire_length_um: f64,
    /// Whether the new cells are placed in each wave.
    pub legalize: bool,
    /// Test only: one net per wave, strictly in the order of the published repair.
    pub serial: bool,
    /// The label of the commits.
    pub label: &'static str,
    /// What the last run did.
    pub out: DrvOutcome,
}

impl RepairDesign {
    /// The pass for the knobs of `db`'s run: the buffers of `opt.buffers`, the margins of
    /// `opt.buffer` (the margins of every limit the timer reads), the fanout limit of `opt.max_fanout` (the backstop without it) and
    /// `opt.repair_design.max_wire_length_um`.
    ///
    /// # Errors
    /// The errors of the knobs, of `synth.dont_use` and of the buffer list.
    pub fn from_knobs(
        db: &Db,
        knobs: &sc_api::knob::KnobValues,
        legalize: bool,
    ) -> Result<Self, Diagnostic> {
        let ok = OptKnobs::from_values(knobs)?;
        let bk = OptBufferKnobs::from_values(knobs)?;
        let rk = OptRepairDesignKnobs::from_values(knobs)?;
        let dont_use = DontUse::from_knobs(knobs).map_err(|mut d| d.remove(0))?;
        let snap = db.snapshot();
        let Some(libs) = snap.design.libs.as_deref() else {
            return Err(Diagnostic::new(
                sc_timing::codes::NO_LIBRARY,
                "the design has no library set",
            ));
        };
        let buffers = usable_buffers(libs, &ok.buffers, &dont_use).map_err(|mut d| d.remove(0))?;
        #[allow(clippy::cast_precision_loss, reason = "a limit")]
        let fallback = if ok.max_fanout > 0 {
            ok.max_fanout as f64
        } else {
            FANOUT_BACKSTOP
        };
        Ok(RepairDesign {
            sizes: Sizes::new(libs, |n| dont_use.matches(n)),
            buffers,
            rules: Rules {
                fanout_fallback: Some(fallback),
                margin: LimitMargin::of_percent(bk.slew_margin, bk.cap_margin),
            },
            max_wire_length_um: rk.max_wire_length_um,
            legalize,
            serial: false,
            label: "opt.repair_design",
            out: DrvOutcome::default(),
        })
    }

    /// The description of the pass. Its check is exempt: every edit adds buffers or changes a
    /// cell to another of its function, and `run.self_check` runs the independent check of the
    /// edits.
    pub const META: PassMeta = PassMeta::new(
        "repair_design",
        "Repair the slew, capacitance, fanout and length violations of a placed netlist: fanout repeaters, driver resizes and buffers on the Steiner tree, from the outputs to the inputs",
        IrKind::Netlist,
    )
    .with_parts(
        &[sc_api::fact::Fact::Netlist, sc_api::fact::Fact::Placed],
        &[sc_api::fact::Fact::Netlist],
    )
    .with_knobs(&["opt", "timing", "wire", "run.self_check"])
    .with_codes(&[
        "OPT0004", "OPT0025", "OPT0026", "OPT0027", "OPT0117", "OPT0119", "OPT0128", "OPT0129",
        "OPT0130",
    ])
    .with_phases(&["repair"])
    .with_facts(
        &[
            sc_api::fact::Fact::Library,
            sc_api::fact::Fact::Netlist,
            sc_api::fact::Fact::Constraints,
            sc_api::fact::Fact::Placed,
        ],
        &[],
        &[
            sc_api::fact::Fact::Legal,
            sc_api::fact::Fact::Parasitics,
            sc_api::fact::Fact::GlobalRouted,
        ],
    )
    .with_check(CheckKind::Exempt {
        reason: "every edit adds buffers or changes a cell to another of its function, and run.self_check checks each edit independently",
    });
}

/// What a run gives back: its outcome and the leases.
type Done = (
    DrvOutcome,
    Lease<Timing>,
    Lease<HierState>,
    Option<Lease<PassPlacer>>,
);

/// The three sub-waves of a level.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Fanout,
    Resize,
    Tree,
}

/// What the start reads.
struct Start {
    counts: Counts,
    work: BTreeMap<u32, BTreeSet<NetId>>,
    hidden: BTreeSet<NetId>,
    levels: Vec<u32>,
    bufs: Vec<Buf>,
    tgt: [f64; 2],
    marks: DontTouch,
    r_strongest: f64,
    min_buf_cap: f64,
    shape: f64,
    unit: i64,
}

/// The state of one run: the leases and what the waves share.
struct Drv<'a> {
    db: &'a mut Db,
    env: &'a mut Env,
    timing: Lease<Timing>,
    hier: Lease<HierState>,
    placer: Option<Lease<PassPlacer>>,
    pass: &'a RepairDesign,
    check: bool,
    faults: DrvFaults,
    out: DrvOutcome,
    levels: Vec<u32>,
    hidden: BTreeSet<NetId>,
    bufs: Vec<Buf>,
    tgt: [f64; 2],
    marks: DontTouch,
    params: Option<Params>,
    first_stall: Option<(NetId, wire::Stall)>,
    first_below: Option<(NetId, f64, f64)>,
}

/// The key of a graph net: the net of its driver pin, else its first net.
fn key_of(tr: &sc_timing::TimingReady<'_>, design: &sc_db::Design, flat: u32) -> Option<NetId> {
    tr.net_driver(flat)
        .and_then(|v| tr.vertex_pin(v))
        .and_then(|p| *design.pins.net.get(p.raw()))
        .or_else(|| tr.design_nets(flat).first().copied())
}

/// The level of every graph net: 0 for a net a port or a sequential cell drives, else one more
/// than the highest level of the nets on the input pins of its driver. Nets in a loop keep 0.
fn levelise(
    tr: &sc_timing::TimingReady<'_>,
    design: &sc_db::Design,
    libs: &sc_db::LibSet,
    at: &dyn sc_db::PlacementView,
) -> Vec<u32> {
    let n = tr.net_count() as usize;
    let fan: Vec<Vec<u32>> = map_range(n, |i| {
        let Ok(flat) = u32::try_from(i) else {
            return Vec::new();
        };
        let Some(pin) = tr.net_driver(flat).and_then(|v| tr.vertex_pin(v)) else {
            return Vec::new();
        };
        let Some(lp) = tr.leaf_pin(Scenario(0), pin, at) else {
            return Vec::new();
        };
        if libs.master(lp.cell).seq.is_some() {
            return Vec::new();
        }
        let inst = *design.pins.inst.get(pin.raw());
        let mut v: Vec<u32> = design
            .pins_of(inst)
            .into_iter()
            .filter_map(|q| {
                let l = tr.leaf_pin(Scenario(0), q, at)?;
                (libs
                    .master(l.cell)
                    .pins
                    .get(usize::from(l.lib_pin))?
                    .direction
                    == PinDirection::Input)
                    .then_some(())?;
                tr.flat_net((*design.pins.net.get(q.raw()))?)
            })
            .collect();
        v.sort_unstable();
        v.dedup();
        v
    });
    let mut off = vec![0_u32; n + 1];
    for f in &fan {
        for &s in f {
            off[s as usize + 1] += 1;
        }
    }
    for i in 0..n {
        off[i + 1] += off[i];
    }
    let mut pos = off.clone();
    let mut adj = vec![0_u32; off[n] as usize];
    let mut indeg = vec![0_u32; n];
    for (i, f) in fan.iter().enumerate() {
        indeg[i] = u32::try_from(f.len()).unwrap_or(u32::MAX);
        for &s in f {
            adj[pos[s as usize] as usize] = u32::try_from(i).unwrap_or(0);
            pos[s as usize] += 1;
        }
    }
    let mut level = vec![0_u32; n];
    let mut queue: Vec<u32> = (0..n)
        .filter(|&i| indeg[i] == 0)
        .map(|i| u32::try_from(i).unwrap_or(0))
        .collect();
    let mut head = 0;
    while head < queue.len() {
        let x = queue[head] as usize;
        head += 1;
        for k in off[x]..off[x + 1] {
            let y = adj[k as usize] as usize;
            level[y] = level[y].max(level[x] + 1);
            indeg[y] -= 1;
            if indeg[y] == 0 {
                queue.push(u32::try_from(y).unwrap_or(0));
            }
        }
    }
    level
}

impl<'a> Drv<'a> {
    fn new(
        db: &'a mut Db,
        an: &mut Analyses,
        env: &'a mut Env,
        pass: &'a RepairDesign,
        check: bool,
    ) -> Result<Self, Diagnostic> {
        let mut key = TimingKey::of(env)?;
        key.bound = u32::try_from(HfnKnobs::from_values(&env.knobs)?.threshold).unwrap_or(u32::MAX);
        let timing = an.lease::<Timing>(db, env, (), key)?;
        let hier = an.lease::<HierState>(db, env, (), false)?;
        let placer = if pass.legalize {
            Some(an.lease::<PassPlacer>(db, env, pass.label, ())?)
        } else {
            None
        };
        Ok(Drv {
            db,
            env,
            timing,
            hier,
            placer,
            pass,
            check,
            faults: DrvFaults {
                no_clamp: armed(Fault::NoClamp),
                resize_largest: armed(Fault::ResizeLargest),
                no_slew_cap: armed(Fault::NoSlewCap),
                fixed_shape: armed(Fault::FixedShape),
                region_flat: armed(Fault::RegionFlat),
                walk: wire::Faults {
                    junction_other: armed(Fault::JunctionOther),
                    no_length_margin: armed(Fault::NoLengthMargin),
                },
            },
            out: DrvOutcome::default(),
            levels: Vec::new(),
            hidden: BTreeSet::new(),
            bufs: Vec::new(),
            tgt: [0.0; 2],
            marks: DontTouch::default(),
            params: None,
            first_stall: None,
            first_below: None,
        })
    }

    /// Reads the violations, the levels, the buffers and the limits of the run.
    fn start(&mut self) -> Result<Start, Diagnostic> {
        let snap = self.db.snapshot();
        let design = &snap.design;
        let Some(libs) = design.libs.as_deref() else {
            return Err(Diagnostic::new(
                sc_timing::codes::NO_LIBRARY,
                "the design has no library set",
            ));
        };
        let at = DesignPlacement::of(self.db.id(), &snap);
        let pass = self.pass;
        let faults = self.faults;
        let hier = &mut self.hier;
        with_ready(&mut self.timing, self.db, self.env, pass.rules, |tr| {
            let drc = tr.drc()?;
            let rep = drc.design_rules(DrcNets::All);
            let count = |c: DrcClass| rep.of(c).count() as u64;
            let counts = Counts {
                slew: count(DrcClass::Transition),
                cap: count(DrcClass::Capacitance),
                fanout: count(DrcClass::Fanout),
            };
            let calc = tr.stage()?;
            let pruned = pruned_buffers(tr.timer(), libs, &calc, &pass.buffers);
            let (bufs, _) = buffer_set(tr.timer(), libs, &pruned);
            let tgt = calc.target_slews(&pruned, TARGET_LOAD_FACTOR);
            let positive = |x: &f64| *x > 0.0;
            let r_strongest = bufs
                .iter()
                .map(|b| calc.drive_resistance_pin(b.cell, b.timing.out_pin, None))
                .filter(positive)
                .fold(f64::INFINITY, f64::min);
            let min_buf_cap = bufs
                .iter()
                .map(|b| b.timing.in_cap_ff)
                .fold(f64::INFINITY, f64::min);
            let shape = if faults.fixed_shape {
                9.0_f64.ln() * 1.1
            } else {
                shape_factor(libs)
            };
            let mut work: BTreeMap<u32, BTreeSet<NetId>> = BTreeMap::new();
            let mut hidden = BTreeSet::new();
            let mut levels = Vec::new();
            if !rep.records.is_empty() {
                levels = levelise(tr, design, libs, &at);
                for r in &rep.records {
                    let Some(k) = key_of(tr, design, r.net) else {
                        continue;
                    };
                    let lvl = levels.get(r.net as usize).copied().unwrap_or(0);
                    work.entry(lvl).or_default().insert(k);
                    if r.class == DrcClass::Transition
                        && tr.net_driver(r.net).is_some_and(|d| d != r.vertex)
                    {
                        hidden.insert(k);
                    }
                }
            }
            let marks = hier.marks(|| tr.timer().dont_touch());
            Ok(Start {
                counts,
                work,
                hidden,
                levels,
                bufs,
                tgt,
                marks,
                r_strongest: if r_strongest.is_finite() {
                    r_strongest
                } else {
                    0.0
                },
                min_buf_cap: if min_buf_cap.is_finite() {
                    min_buf_cap
                } else {
                    0.0
                },
                shape,
                unit: i64::from(libs.dbu_per_micron()),
            })
        })
    }

    fn run(mut self) -> Result<Done, Diagnostic> {
        let st = self.start()?;
        self.out.start = st.counts;
        self.levels = st.levels;
        self.hidden = st.hidden;
        self.bufs = st.bufs;
        self.tgt = st.tgt;
        self.marks = st.marks;
        #[allow(
            clippy::cast_possible_truncation,
            reason = "a length in database units"
        )]
        #[allow(clippy::cast_precision_loss, reason = "database units per micron")]
        let max_length = (self.pass.max_wire_length_um * st.unit as f64) as i64;
        self.params = Some(Params {
            // The timer's limits carry the margins (`Rules::margin`), so the plans apply none.
            slew_margin: 0.0,
            cap_margin: 0.0,
            shape: st.shape,
            max_length,
            unit: st.unit,
            r_strongest: st.r_strongest,
            min_buf_cap: st.min_buf_cap,
            faults: self.faults,
        });
        let mut work = st.work;
        {
            let _p = self.env.live.clone().phase("repair");
            while let Some((lvl, set)) = work.pop_last() {
                self.out.levels += 1;
                let nets: Vec<NetId> = set.into_iter().collect();
                let groups: Vec<Vec<NetId>> = if self.pass.serial {
                    nets.iter().map(|&n| vec![n]).collect()
                } else {
                    vec![nets]
                };
                for mut g in groups {
                    self.level(lvl, &mut g, &mut work)?;
                }
            }
        }
        self.out.end = self.count()?;
        self.report();
        let Drv {
            out,
            timing,
            hier,
            placer,
            ..
        } = self;
        Ok((out, timing, hier, placer))
    }

    fn count(&mut self) -> Result<Counts, Diagnostic> {
        with_ready(&mut self.timing, self.db, self.env, self.pass.rules, |tr| {
            let rep = tr.drc()?.design_rules(DrcNets::All);
            let count = |c: DrcClass| rep.of(c).count() as u64;
            Ok(Counts {
                slew: count(DrcClass::Transition),
                cap: count(DrcClass::Capacitance),
                fanout: count(DrcClass::Fanout),
            })
        })
    }

    fn level(
        &mut self,
        lvl: u32,
        g: &mut Vec<NetId>,
        work: &mut BTreeMap<u32, BTreeSet<NetId>>,
    ) -> Result<(), Diagnostic> {
        // Fanout: the repeaters join the level.
        let planned = self.read(Kind::Fanout, g)?;
        if let Some(a) = self.commit(&planned)? {
            let outs = self.out_nets(&a.buffers.iter().map(|b| b.0).collect::<Vec<_>>())?;
            g.extend(outs);
        }
        // Resize: the nets on the input pins load more and join the work at their level.
        let planned = self.read(Kind::Resize, g)?;
        if self.commit(&planned)?.is_some() {
            for p in &planned {
                if p.edit.is_some() {
                    for &(net, l) in &p.upstream {
                        if l < lvl {
                            work.entry(l).or_default().insert(net);
                        }
                    }
                }
            }
        }
        // Tree.
        let planned = self.read(Kind::Tree, g)?;
        self.commit(&planned)?;
        Ok(())
    }

    /// The output nets of the cells `insts`, after the sync that followed their commit.
    fn out_nets(&mut self, insts: &[InstId]) -> Result<Vec<NetId>, Diagnostic> {
        if insts.is_empty() {
            return Ok(Vec::new());
        }
        let snap = self.db.snapshot();
        let design = &snap.design;
        let Some(libs) = design.libs.as_deref() else {
            return Ok(Vec::new());
        };
        let at = DesignPlacement::of(self.db.id(), &snap);
        with_ready(&mut self.timing, self.db, self.env, self.pass.rules, |tr| {
            let mut v = Vec::new();
            for &i in insts {
                for q in design.pins_of(i) {
                    let Some(lp) = tr.leaf_pin(Scenario(0), q, &at) else {
                        continue;
                    };
                    let out = libs
                        .master(lp.cell)
                        .pins
                        .get(usize::from(lp.lib_pin))
                        .is_some_and(|p| p.direction == PinDirection::Output);
                    if out && let Some(n) = *design.pins.net.get(q.raw()) {
                        v.push(n);
                    }
                }
            }
            Ok(v)
        })
    }

    /// Reads and plans the nets of one sub-wave in parallel, in net order.
    fn read(&mut self, kind: Kind, nets: &[NetId]) -> Result<Vec<Planned>, Diagnostic> {
        let snap = self.db.snapshot();
        let design = &snap.design;
        let Some(libs) = design.libs.as_deref() else {
            return Ok(Vec::new());
        };
        let at = DesignPlacement::of(self.db.id(), &snap);
        let (pass, bufs, tgt, levels, hidden) =
            (self.pass, &self.bufs, self.tgt, &self.levels, &self.hidden);
        let Some(params) = self.params.as_ref() else {
            return Ok(Vec::new());
        };
        let fallback = pass.rules.fanout_fallback;
        let planned = with_ready(&mut self.timing, self.db, self.env, pass.rules, |tr| {
            let basis = Basis::new(*tr, design, libs, &at, fallback)?;
            let rd = basis.reader();
            let calc = basis.model()?;
            let cx = Cx {
                rd: &rd,
                calc: &calc,
                design,
                libs,
                sizes: &pass.sizes,
                bufs,
                tgt,
                levels,
                p: params,
            };
            try_map_costed(
                nets,
                |&id| tr.flat_net(id).map_or(1, |f| tr.net_sinks(f) as u64 + 1),
                |_, &id| {
                    let Some(n) = net::open(&cx, id)? else {
                        return Ok(Planned::default());
                    };
                    let f: Facts = net::facts(&cx, &n)?;
                    match kind {
                        Kind::Fanout => net::plan_fanout(&cx, &n, &f),
                        Kind::Resize => net::plan_resize(&cx, &n, &f),
                        Kind::Tree => net::plan_tree(&cx, &n, &f, hidden.contains(&n.id)),
                    }
                },
            )
        })?;
        for (p, &id) in planned.iter().zip(nets) {
            self.out.stalls += p.stalls.len() as u64;
            if self.first_stall.is_none()
                && let Some(s) = p.stalls.first()
            {
                self.first_stall = Some((id, *s));
            }
            self.out.below += p.below.len() as u64;
            if self.first_below.is_none()
                && let Some(b) = p.below.first()
            {
                self.first_below = Some((id, b.0, b.1));
            }
            self.out.left_module += u64::from(p.left);
        }
        Ok(planned)
    }

    /// Makes the edits of a sub-wave in one transaction, places the new cells and syncs the
    /// timer. `None` when no net has an edit.
    fn commit(&mut self, planned: &[Planned]) -> Result<Option<Applied>, Diagnostic> {
        let edits: Vec<Edit> = planned.iter().filter_map(|p| p.edit.clone()).collect();
        if edits.is_empty() {
            return Ok(None);
        }
        let snap = self.db.snapshot();
        let design = &snap.design;
        let Some(libs) = design.libs.as_deref() else {
            return Ok(None);
        };
        let hier = self.hier.get(snap.epoch, design, libs)?;
        let modules = modules_of(&edits);
        let names = if modules.is_empty() {
            Names::none()
        } else {
            Names::scan(design, &modules)
        };
        let guard_marks = &self.marks;
        let mut cx = ApplyCx {
            libs,
            names,
            guard: crate::guard::Guard::new(design, guard_marks),
            marks: guard_marks,
            hier: &hier,
            origin: InstOrigin::Repair,
            place: true,
            check: self.check,
            remove_guard: &crate::remove::Guard::default(),
        };
        let mut txn = self.db.begin();
        let applied = match apply(&mut txn, &mut cx, &edits) {
            Ok(a) => a,
            Err(e) => {
                drop(txn);
                return Err(e);
            }
        };
        let ApplyCx { guard, .. } = cx;
        let delta = HierDelta::of(design, txn.design(), txn.ops());
        let change = txn.commit(self.pass.label);
        self.hier.commit = Some((snap.epoch, change.epoch, delta));
        let blocked = guard.finish();
        self.hier.keep(hier, snap.epoch);
        self.hier.blocked.merge(blocked);
        self.out.nets += edits.len() as u64 - applied.left_out.len() as u64;
        self.out.left_guard += applied.left_out.len() as u64;
        self.out.buffers += applied.buffers.len() as u64;
        self.out.resizes += applied.resizes.len() as u64;
        self.out.syncs += 1;
        let buffers: Vec<InstId> = applied.buffers.iter().map(|b| b.0).collect();
        let resized: Vec<InstId> = applied.resizes.iter().map(|r| r.inst).collect();
        if let Some(pl) = self.placer.as_deref_mut() {
            pl.add(self.db, &buffers)?;
            let cells: Vec<InstId> = resized.iter().chain(&buffers).copied().collect();
            let epoch0 = self.db.snapshot().epoch;
            let r = pl.place(
                self.db,
                self.env,
                &cells,
                "opt.repair_design place the cells of a wave",
            )?;
            if r.did {
                self.hier.advance(epoch0, self.db.snapshot().epoch);
            }
        }
        with_ready(&mut self.timing, self.db, self.env, self.pass.rules, |_| {
            Ok(())
        })?;
        Ok(Some(applied))
    }

    /// The notes of the run.
    fn report(&mut self) {
        let name = |id: NetId| {
            let d = self.db.snapshot().design;
            d.names.get(d.nets.name.get(id.raw()).raw()).to_string()
        };
        if let Some((id, s)) = self.first_stall {
            let msg = format!(
                "{} segments given up, first on net `{}`: a repeater pin drives {:.3} ps against a slew budget of {:.3} ps",
                self.out.stalls,
                name(id),
                s.drive_slew,
                s.budget
            );
            self.env.emit(Diagnostic::new(DRV_NO_PROGRESS, msg));
        }
        if let Some((id, limit, best)) = self.first_below {
            let msg = format!(
                "{} limits are below what the strongest buffer meets, first on net `{}`: limit {:.3}, best {:.3}",
                self.out.below,
                name(id),
                limit,
                best
            );
            self.env.emit(Diagnostic::new(DRV_LIMIT_BELOW_BUFFER, msg));
        }
        let o = &self.out;
        let msg = format!(
            "repaired {} nets over {} levels: {} buffers, {} resizes; {} plans left (a load in another module), {} edits left out by marks; slew {} -> {}, capacitance {} -> {}, fanout {} -> {}",
            o.nets,
            o.levels,
            o.buffers,
            o.resizes,
            o.left_module,
            o.left_guard,
            o.start.slew,
            o.end.slew,
            o.start.cap,
            o.end.cap,
            o.start.fanout,
            o.end.fanout
        );
        self.env.emit(Diagnostic::new(DRV_SUMMARY, msg));
    }
}

impl Pass<NetlistSubject> for RepairDesign {
    type Evidence = ();

    fn meta(&self) -> PassMeta {
        Self::META
    }

    fn run(&mut self, subject: &mut NetlistSubject, env: &mut Env) -> Result<(), Diagnostic> {
        self.out = DrvOutcome::default();
        let check = sc_synth::self_check_on(&env.knobs)?;
        let mut an = sc_kernel::take(env);
        let r = {
            let this: &RepairDesign = self;
            match Drv::new(subject.db_mut(), &mut an, env, this, check) {
                Ok(d) => d.run(),
                Err(e) => Err(e),
            }
        };
        match r {
            Ok((out, timing, hier, placer)) => {
                an.give_back(subject.db_mut(), timing);
                an.give_back(subject.db_mut(), hier);
                if let Some(pl) = placer {
                    an.discard(pl);
                }
                env.analyses = an;
                self.out = out;
                Ok(())
            }
            Err(e) => {
                an.fail();
                env.analyses = an;
                Err(e)
            }
        }
    }
}

#[allow(
    dead_code,
    reason = "keeps the vertex type in the imports for the plans"
)]
type _V = VertexId;
#[allow(dead_code, reason = "keeps the net type in the imports for the plans")]
type _N = Net;
