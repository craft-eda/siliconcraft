//! The ground truth of the adder selection: one candidate adder mapped by the area map of the
//! flow (`sc_synth::map_design`, the mapper of the stage `map`, with its library and options) and
//! timed by the netlist timer (`sc_timing::Timer`, the Liberty tables at the real loads, no
//! wire, the delay mode `correlate`) with the operands at their real arrival times and the
//! outputs at their real required times and loads. It is what a direct map and timer call
//! measured for a candidate, so the selection that ranks by it agrees with a direct call.
//!
//! The candidate is built alone in a Bit IR module: one input per distinct leaf of the operands
//! (a leaf read in both polarities, or by both operands, is one input), the sums and the carry
//! out as outputs. The leaves arrive through a driving cell, the smallest inverter of the
//! library, and an output without a load of its own carries the fanout-of-4 load of that
//! inverter, as in a direct call. The map of a candidate depends on its [`StructKey`] only, so a step
//! maps each distinct structure once ([`Truth::map`]) and times it at each set of times
//! ([`Truth::time`], a timer on the shared packed library): the cost of the ranks is one map per
//! structure plus one timer build per distinct (structure, times), each of the size of the adder.

use std::sync::Arc;

use craft_api::diag::Diagnostic;
use craft_bit::{BitIr, Lit};
use craft_db::constraints::{
    Cmd, Constraint, IoDir, LoadKind, MinMax, ObjSpec, Query, QueryKind, RiseFall, SrcSpan, Unit,
};
use craft_db::library::PinDirection;
use craft_db::{Db, LibSet};
use craft_kernel::Job;
use sc_synth::adders::{BitSink, build_adder_as};
use sc_synth::prefix::{AdderArch, PrefixGraph};
use sc_synth::{FS_INF, Fs, MapOpts, MatchLib, map_design};
use sc_timing::{El, Scenario, SharedPack, Timer, TimingKnobs, WireKnobs};

use crate::codes::ADDER_TRUTH_FAILED as TRUTH_FAILED;

/// The mapper and the timer of the ground truth, and the reference driver and load.
pub struct Truth<'a> {
    libs: &'a LibSet,
    lib: &'a MatchLib,
    opts: &'a MapOpts,
    tk: TimingKnobs,
    wk: WireKnobs,
    /// The driving cell of the leaves: its name and its output pin.
    drive: (String, String),
    /// The load of an output with none of its own in fF.
    load_ff: f64,
    /// The packed library of `libs`, shared by every timer of the ground truth once
    /// [`Truth::prepare`] has made it; without it each timer packs for itself.
    packed: Option<Arc<SharedPack>>,
}

/// The Bit IR of one candidate and its leaf and output counts.
struct Built {
    ir: BitIr,
    leaves: usize,
    outs: usize,
}

/// One candidate mapped and ready to be timed: the database of the mapped adder with the library
/// set and no constraints, the mapped area, and the number of leaves and outputs. It is read-only
/// once made (a rank forks it), so one value serves every rank of the same [`StructKey`] from any
/// thread. Its size is that of one mapped adder.
pub struct Mapped {
    db: Db,
    area_um2: f64,
    leaves: usize,
    outs: usize,
}

/// The operands and the outputs of one region, in region literals.
pub struct Spec<'a> {
    /// The operand literals of bit 0 upward.
    pub a: &'a [Lit],
    /// The second operand.
    pub b: &'a [Lit],
    /// The carry-in (constant false for none).
    pub cin: Lit,
    /// The output positions: `Some(bit)` a sum, `None` the carry out.
    pub want: &'a [Option<u32>],
    /// The arrival of a leaf literal in fs (0 without an entry).
    pub arrive: &'a (dyn Fn(Lit) -> Fs + Sync),
    /// The required time of each output, `FS_INF` for none.
    pub required: &'a [Fs],
    /// The load of each output in fF, 0 for none of its own.
    pub load: &'a [f64],
    /// The prefix graph of the candidate when no architecture names it (a graph built for the
    /// arrival profile, ranked as `AdderArch::Profile`); `None` for the graph of the architecture.
    pub graph: Option<&'a PrefixGraph>,
}

/// Everything the mapped candidate depends on, with the leaves named by their first use. The map
/// of [`Truth::map`] reads the architecture, the leaf, polarity and constant of each operand
/// literal and the outputs asked for (`want`) and nothing else of a [`Spec`]: not the arrivals,
/// the required times or the loads, which the constraints carry and which are added after the
/// map. The library, the usable cells and the map options are those of the [`Truth`], fixed
/// for its life. Two specs with equal keys have the same mapped candidate.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct StructKey {
    arch: u32,
    /// The cells and the outputs of the graph of [`Spec::graph`], empty for an architecture.
    graph: (Vec<(usize, usize)>, Vec<usize>),
    /// For each literal of `a`, `b` and `cin`: its leaf (`u32::MAX` for a constant) and polarity.
    shape: Vec<(u32, bool)>,
    want: Vec<Option<u32>>,
}

/// Everything [`Truth::rank`] reads from an architecture and a [`Spec`], with the leaves named by
/// their first use: two ranks with equal keys are equal, so the work is done once for them.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct RankKey {
    structure: StructKey,
    /// The arrival of each distinct leaf, in order of first use.
    arrive: Vec<Fs>,
    required: Vec<Fs>,
    /// The bits of the load of each output as the rank reads it (0 for none of its own).
    load: Vec<u64>,
}

impl RankKey {
    /// The part of the key that the mapped candidate depends on.
    #[must_use]
    pub fn structure(&self) -> &StructKey {
        &self.structure
    }
}

impl Spec<'_> {
    /// The distinct leaf nodes of `a`, `b` and `cin` in order of first use (constants are none).
    fn leaf_nodes(&self) -> Vec<u32> {
        let mut leaves: Vec<u32> = Vec::new();
        for &l in self
            .a
            .iter()
            .chain(self.b)
            .chain(std::iter::once(&self.cin))
        {
            if l.node().raw() != 0 && !leaves.contains(&l.node().raw()) {
                leaves.push(l.node().raw());
            }
        }
        leaves
    }

    /// The key of the rank of `arch` for this spec.
    #[must_use]
    pub fn key(&self, arch: AdderArch) -> RankKey {
        let leaves = self.leaf_nodes();
        let arrive: Vec<Fs> = leaves
            .iter()
            .map(|&n| (self.arrive)(Lit::new(craft_bit::NodeId::new(n), false)))
            .collect();
        let shape: Vec<(u32, bool)> = self
            .a
            .iter()
            .chain(self.b)
            .chain(std::iter::once(&self.cin))
            .map(|l| {
                if l.node().raw() == 0 {
                    (u32::MAX, l.is_compl())
                } else {
                    let k = leaves
                        .iter()
                        .position(|&n| n == l.node().raw())
                        .unwrap_or(0);
                    (u32::try_from(k).unwrap_or(u32::MAX - 1), l.is_compl())
                }
            })
            .collect();
        let n = self.want.len();
        RankKey {
            structure: StructKey {
                arch: arch.code(),
                graph: self
                    .graph
                    .map(|g| (g.combs.clone(), g.top.clone()))
                    .unwrap_or_default(),
                shape,
                want: self.want.to_vec(),
            },
            arrive,
            required: (0..n)
                .map(|k| self.required.get(k).copied().unwrap_or(FS_INF))
                .collect(),
            load: (0..n)
                .map(|k| {
                    let c = self
                        .load
                        .get(k)
                        .copied()
                        .filter(|c| *c > 0.0)
                        .unwrap_or(0.0);
                    c.to_bits()
                })
                .collect(),
        }
    }
}

impl<'a> Truth<'a> {
    /// The ground truth for `libs`, mapped with `opts`, the leaves driven by the cell `driver`
    /// (an inverter; the smallest inverter of the usable library without one). `None` for a
    /// driver that is not in the library or has no input and output pin.
    #[must_use]
    pub fn new(
        libs: &'a LibSet,
        lib: &'a MatchLib,
        opts: &'a MapOpts,
        tk: &TimingKnobs,
        wk: &WireKnobs,
        driver: Option<&str>,
    ) -> Option<Truth<'a>> {
        let cell = match driver {
            Some(n) => libs.cell(n)?,
            None => lib.inverter().0,
        };
        let m = libs.master(cell);
        let out = m
            .pins
            .iter()
            .find(|p| p.direction == PinDirection::Output)?;
        let cin = m
            .pins
            .iter()
            .find(|p| p.direction == PinDirection::Input)?
            .cap_ff;
        let mut tk = tk.clone();
        "correlate".clone_into(&mut tk.delay_calc);
        "none".clone_into(&mut tk.wire);
        Some(Truth {
            libs,
            lib,
            opts,
            tk,
            wk: wk.clone(),
            drive: (m.name.clone(), out.name.clone()),
            load_ff: 4.0 * cin,
            packed: None,
        })
    }

    /// The Bit IR of candidate `arch` for `spec`, one input per distinct leaf. `None` when the
    /// candidate has a constant or bare input as an output.
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_precision_loss,
        clippy::many_single_char_names,
        clippy::items_after_statements,
        reason = "ps and fs of a few seconds at most; one candidate from build to rank"
    )]
    fn build(arch: AdderArch, spec: &Spec<'_>) -> Result<Option<Built>, Diagnostic> {
        let fail = |what: &str, d: &Diagnostic| {
            Diagnostic::new(
                TRUTH_FAILED,
                format!("the ground truth of {}: {what}: {}", arch.name(), d.message),
            )
        };
        // The inputs: one per distinct leaf node, in order of first use.
        let mut leaves: Vec<u32> = Vec::new();
        let mut inputs: Vec<Lit> = Vec::new();
        let mut ir = BitIr::new();
        let m = ir.add_module("adder");
        let mut first_in = None;
        let mut mine = |l: Lit, ir: &mut BitIr| -> Result<Lit, Diagnostic> {
            if l.node().raw() == 0 {
                return Ok(l);
            }
            let k = if let Some(k) = leaves.iter().position(|&n| n == l.node().raw()) {
                k
            } else {
                let bit = u32::try_from(leaves.len()).unwrap_or(u32::MAX);
                inputs.push(ir.add_input(m, "i", bit)?);
                if bit == 0 {
                    first_in = ir.last_port();
                }
                leaves.push(l.node().raw());
                leaves.len() - 1
            };
            let x = inputs[k];
            Ok(if l.is_compl() { x.not() } else { x })
        };
        let a: Vec<Lit> = spec
            .a
            .iter()
            .map(|&l| mine(l, &mut ir))
            .collect::<Result<_, _>>()
            .map_err(|d| fail("inputs", &d))?;
        let b: Vec<Lit> = spec
            .b
            .iter()
            .map(|&l| mine(l, &mut ir))
            .collect::<Result<_, _>>()
            .map_err(|d| fail("inputs", &d))?;
        let cin = mine(spec.cin, &mut ir).map_err(|d| fail("inputs", &d))?;
        let need_cout = spec.want.iter().any(Option::is_none);
        let (sums, cout) = {
            let mut s = BitSink::new(&mut ir, m, None);
            build_adder_as(&mut s, arch, spec.graph, &a, &b, cin, need_cout)
                .map_err(|d| fail("build", &d))?
        };
        let mut outs: Vec<Lit> = Vec::with_capacity(spec.want.len());
        for bit in spec.want {
            let l = match bit {
                Some(i) => sums.get(*i as usize).copied(),
                None => cout,
            };
            let Some(l) = l else { return Ok(None) };
            if l.node().raw() == 0 || inputs.iter().any(|x| x.node() == l.node()) {
                return Ok(None);
            }
            outs.push(l);
        }
        for (k, &l) in outs.iter().enumerate() {
            ir.add_output(m, "o", u32::try_from(k).unwrap_or(u32::MAX), l)
                .map_err(|d| fail("outputs", &d))?;
        }
        // The constraints name every port bit as `i[k]` or `o[k]`, which a port of one bit
        // matches only when it is declared with a range.
        if leaves.len() == 1
            && let Some(p) = first_in
        {
            ir.set_port_vector(p).map_err(|d| fail("inputs", &d))?;
        }
        if outs.len() == 1
            && let Some(p) = ir.last_port()
        {
            ir.set_port_vector(p).map_err(|d| fail("outputs", &d))?;
        }
        Ok(Some(Built {
            ir,
            leaves: leaves.len(),
            outs: outs.len(),
        }))
    }

    /// Maps a built candidate into a database with the library set and no constraints.
    fn map_built(&self, arch: AdderArch, built: Built) -> Result<Mapped, Diagnostic> {
        let fail = |what: &str, d: &Diagnostic| {
            Diagnostic::new(
                TRUTH_FAILED,
                format!("the ground truth of {}: {what}: {}", arch.name(), d.message),
            )
        };
        let ir = Arc::new(built.ir);
        let mut db = Db::new();
        let mut t = db.begin();
        t.set_libs(self.libs.clone())
            .map_err(|e| fail("library", &Diagnostic::new(TRUTH_FAILED, format!("{e:?}"))))?;
        let mapped = map_design(&ir, self.lib, self.libs, self.opts, &mut t).map_err(|d| {
            fail(
                "map",
                d.first()
                    .unwrap_or(&Diagnostic::new(TRUTH_FAILED, "no diagnostic")),
            )
        })?;
        let _ = t.commit("truth");
        Ok(Mapped {
            db,
            area_um2: mapped.stats.area_um2,
            leaves: built.leaves,
            outs: built.outs,
        })
    }

    /// Candidate `arch` for `spec` mapped, with no constraints: it depends on the [`StructKey`] of
    /// the spec alone, so one result serves every spec with that key ([`Truth::time`]). `None`
    /// when the candidate has a constant or bare input as an output.
    ///
    /// # Errors
    /// `APP1450` when the build or the map fails.
    pub fn map(&self, arch: AdderArch, spec: &Spec<'_>) -> Result<Option<Mapped>, Diagnostic> {
        match Self::build(arch, spec)? {
            Some(b) => self.map_built(arch, b).map(Some),
            None => Ok(None),
        }
    }

    /// Packs the library set once, for the timers of every later [`Truth::time`]. Call it before
    /// the parallel part, so that no timer packs.
    ///
    /// # Errors
    /// `APP1450` with the error of the packing.
    pub fn prepare(&mut self) -> Result<(), Diagnostic> {
        let pack = SharedPack::new(self.libs, &Job::new(None)).map_err(|d| {
            Diagnostic::new(
                TRUTH_FAILED,
                format!("the ground truth: the library: {}", d.message),
            )
        })?;
        self.packed = Some(Arc::new(pack));
        Ok(())
    }

    /// The constraints of one rank: the arrivals and required times in ps, a period far above
    /// both, the driving cell on every input and the load of every output.
    #[allow(
        clippy::cast_precision_loss,
        clippy::items_after_statements,
        reason = "fs to ps"
    )]
    fn constraints(&self, spec: &Spec<'_>, leaves: &[u32], outs: usize) -> Vec<Constraint> {
        // The constraints: the arrivals and required times in ps, a period far above both.
        const PERIOD: f64 = 1.0e9;
        let ps = |f: Fs| f as f64 / 1000.0;
        {
            let at = SrcSpan { start: 0, end: 0 };
            let port = |name: &str, k: usize| {
                let bit = u32::try_from(k).unwrap_or(u32::MAX); // leaves are indexed by 32-bit node IDs
                let pats = vec![craft_core::names::bus_bit_name(name, bit)];
                vec![ObjSpec::Query(Query::plain(QueryKind::Ports, pats, at))]
            };
            let clock = || {
                Some(ObjSpec::Name {
                    text: "clk".to_owned(),
                    at,
                })
            };
            let io = |dir: IoDir, value: f64, ports: Vec<ObjSpec>| Cmd::SetIoDelay {
                dir,
                value,
                clock: clock(),
                clock_fall: false,
                add_delay: false,
                source_latency_included: false,
                network_latency_included: false,
                reference_pin: None,
                rf: RiseFall::Both,
                mm: MinMax::Both,
                ports,
            };
            let unit = |u: &str| Unit {
                multiplier: 1.0,
                unit: u.to_owned(),
            };
            let mut cmds = vec![
                Cmd::SetUnits {
                    time: Some(unit("ps")),
                    capacitance: Some(unit("fF")),
                    resistance: None,
                    voltage: None,
                    current: None,
                    power: None,
                },
                Cmd::CreateClock {
                    name: Some("clk".to_owned()),
                    period: PERIOD,
                    waveform: None,
                    sources: Vec::new(),
                    add: false,
                },
                Cmd::SetDrivingCell {
                    lib_cell: self.drive.0.clone(),
                    library: None,
                    pin: Some(self.drive.1.clone()),
                    from_pin: None,
                    rf: RiseFall::Both,
                    mm: MinMax::Both,
                    input_transition_rise: None,
                    input_transition_fall: None,
                    ports: vec![ObjSpec::Query(Query::plain(
                        QueryKind::AllInputs,
                        Vec::new(),
                        at,
                    ))],
                },
            ];
            for (k, &n) in leaves.iter().enumerate() {
                let t = (spec.arrive)(Lit::new(craft_bit::NodeId::new(n), false));
                cmds.push(io(IoDir::Input, ps(t), port("i", k)));
            }
            for k in 0..outs {
                let c = spec
                    .load
                    .get(k)
                    .copied()
                    .filter(|c| *c > 0.0)
                    .unwrap_or(self.load_ff);
                let r = spec.required.get(k).copied().unwrap_or(FS_INF);
                let od = if r == FS_INF { 0.0 } else { PERIOD - ps(r) };
                cmds.push(Cmd::SetLoad {
                    value: c,
                    mm: MinMax::Both,
                    kind: LoadKind::Total,
                    objects: port("o", k),
                });
                cmds.push(io(IoDir::Output, od, port("o", k)));
            }
            cmds.into_iter()
                .map(|cmd| Constraint { file: 0, at, cmd })
                .collect::<Vec<_>>()
        }
    }

    /// The rank of a mapped candidate for `spec`: the worst output slack in fs (`FS_INF` when no
    /// output is constrained) and the area of the mapped candidate in um2. `mapped` is the
    /// result of [`Truth::map`] for a spec with the same [`StructKey`] as `spec`.
    ///
    /// # Errors
    /// `APP1450` when the constraints or the timer fail.
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_precision_loss,
        clippy::too_many_lines,
        clippy::many_single_char_names,
        clippy::items_after_statements,
        reason = "ps and fs of a few seconds at most; the constraints of one candidate"
    )]
    pub fn time(
        &self,
        arch: AdderArch,
        mapped: &Mapped,
        spec: &Spec<'_>,
    ) -> Result<(Fs, f64), Diagnostic> {
        let fail = |what: &str, d: &Diagnostic| {
            Diagnostic::new(
                TRUTH_FAILED,
                format!("the ground truth of {}: {what}: {}", arch.name(), d.message),
            )
        };
        let leaves = spec.leaf_nodes();
        if leaves.len() != mapped.leaves || spec.want.len() != mapped.outs {
            return Err(fail(
                "invariant",
                &Diagnostic::new(
                    TRUTH_FAILED,
                    format!(
                        "the spec has {} leaves and {} outputs, the mapped candidate {} and {}",
                        leaves.len(),
                        spec.want.len(),
                        mapped.leaves,
                        mapped.outs
                    ),
                ),
            ));
        }
        let cmds = self.constraints(spec, &leaves, mapped.outs);
        // The map is shared and read-only: this rank adds its constraints to a scratch copy.
        let mut db = mapped.db.fork();
        let mut t = db.begin();
        t.add_constraints("adder.sdc", "default", cmds)
            .map_err(|e| {
                fail(
                    "constraints",
                    &Diagnostic::new(TRUTH_FAILED, format!("{e:?}")),
                )
            })?;
        let _ = t.commit("truth");
        let snap = db.snapshot();
        let job = Job::new(None);
        let (mut timer, _) = match &self.packed {
            Some(p) => Timer::new_packed(&snap, &self.tk, &self.wk, p, &job),
            None => Timer::new_buffered(&snap, &self.tk, &self.wk, None, &job),
        }
        .map_err(|e| fail("timer", &e))?;
        timer.update_full(&job).map_err(|e| fail("timer", &e))?;

        let (wns, _) = timer
            .wns_tns(Scenario(0), El::Late)
            .map_err(|e| fail("timer", &e))?;
        let slack = wns.map_or(FS_INF, |w| (w * 1000.0).round() as Fs);
        Ok((slack, mapped.area_um2))
    }

    /// The rank of candidate `arch` for `spec`: [`Truth::map`] and [`Truth::time`] in one, for
    /// one spec. `None` when the candidate has a constant or bare input as an output.
    ///
    /// # Errors
    /// `APP1450` when the map or the timer fails.
    pub fn rank(&self, arch: AdderArch, spec: &Spec<'_>) -> Result<Option<(Fs, f64)>, Diagnostic> {
        match self.map(arch, spec)? {
            Some(m) => self.time(arch, &m, spec).map(Some),
            None => Ok(None),
        }
    }

    /// The rank of candidate `arch` for `spec` as the first version made it: the library, the
    /// map and the constraints in one transaction of one database, a timer that packs for itself.
    /// It is the reference that [`Truth::rank`] (a map, a fork with the constraints, a shared
    /// pack) is tested against.
    ///
    /// # Errors
    /// `APP1450` when the build, the map or the timer fails.
    #[doc(hidden)]
    #[allow(clippy::cast_possible_truncation, reason = "ps to fs")]
    pub fn rank_one_transaction(
        &self,
        arch: AdderArch,
        spec: &Spec<'_>,
    ) -> Result<Option<(Fs, f64)>, Diagnostic> {
        let fail = |what: &str, d: &Diagnostic| {
            Diagnostic::new(
                TRUTH_FAILED,
                format!("the ground truth of {}: {what}: {}", arch.name(), d.message),
            )
        };
        let Some(built) = Self::build(arch, spec)? else {
            return Ok(None);
        };
        let cmds = self.constraints(spec, &spec.leaf_nodes(), built.outs);
        let ir = Arc::new(built.ir);
        let mut db = Db::new();
        let mut t = db.begin();
        let as_diag = |e: craft_db::DbError| Diagnostic::new(TRUTH_FAILED, format!("{e:?}"));
        t.set_libs(self.libs.clone())
            .map_err(|e| fail("library", &as_diag(e)))?;
        let mapped = map_design(&ir, self.lib, self.libs, self.opts, &mut t).map_err(|d| {
            fail(
                "map",
                d.first()
                    .unwrap_or(&Diagnostic::new(TRUTH_FAILED, "no diagnostic")),
            )
        })?;
        t.add_constraints("adder.sdc", "default", cmds)
            .map_err(|e| fail("constraints", &as_diag(e)))?;
        let _ = t.commit("truth");
        let snap = db.snapshot();
        let job = Job::new(None);
        let (mut timer, _) = Timer::new_buffered(&snap, &self.tk, &self.wk, None, &job)
            .map_err(|e| fail("timer", &e))?;
        timer.update_full(&job).map_err(|e| fail("timer", &e))?;
        let (wns, _) = timer
            .wns_tns(Scenario(0), El::Late)
            .map_err(|e| fail("timer", &e))?;
        let slack = wns.map_or(FS_INF, |w| (w * 1000.0).round() as Fs);
        Ok(Some((slack, mapped.stats.area_um2)))
    }
}

/// The ground truth for the test of the selection (`sc-app` `tests/it/adder_truth.rs`): the
/// library, the usable cells and the map options of the flow's defaults, owned, so a candidate is
/// ranked by `slack` with no step around it.
#[doc(hidden)]
pub struct BenchTruth {
    driver: String,
    libs: LibSet,
    lib: MatchLib,
    opts: MapOpts,
}

impl BenchTruth {
    /// The ground truth for `libs` with the leaves driven by `driver` (the reference inverter of
    /// the kit) and the usable cells that `dont_use` leaves, mapped as the
    /// flow maps (multi-output cells on, the default cut size and priority cuts).
    ///
    /// # Errors
    /// The message of the first diagnostic of the usable library.
    pub fn new(
        libs: &LibSet,
        dont_use: &sc_synth::DontUse,
        driver: &str,
    ) -> Result<BenchTruth, String> {
        let lib = MatchLib::new(libs, dont_use)
            .map_err(|d| d.first().map_or_else(String::new, |x| x.message.clone()))?;
        Ok(BenchTruth {
            driver: driver.to_owned(),
            libs: libs.clone(),
            lib,
            // As the stage `map` at its defaults: the exact passes until one gains nothing.
            opts: MapOpts {
                multi_output: true,
                exact_passes: u8::try_from(sc_synth::MapKnobs::default().exact_passes)
                    .unwrap_or(u8::MAX),
                exact_stop: true,
                ..MapOpts::default()
            },
        })
    }

    /// The slack in ps of the worst output and the area in um2 of `arch` over `width` bits (no
    /// carry-in) with bit `i` of the operands arriving at `arrive_ps[i]` (a, b) and every output
    /// required at `required_ps`, mapped and timed alone as the selection does.
    ///
    /// # Errors
    /// The message of the failed map or timer.
    pub fn slack(
        &self,
        arch: AdderArch,
        width: usize,
        arrive_ps: &[(f64, f64)],
        required_ps: f64,
    ) -> Result<(f64, f64), String> {
        let want = all_outputs(width);
        self.slack_of(arch, width, arrive_ps, required_ps, &want)
    }

    /// Like `slack`, with only the outputs `want` (`Some(bit)` a sum, `None` the carry out).
    ///
    /// # Errors
    /// The message of the failed map or timer.
    pub fn slack_of(
        &self,
        arch: AdderArch,
        width: usize,
        arrive_ps: &[(f64, f64)],
        required_ps: f64,
        want: &[Option<u32>],
    ) -> Result<(f64, f64), String> {
        let r = self.profiles(
            arch,
            width,
            std::slice::from_ref(&arrive_ps.to_vec()),
            required_ps,
            want,
            Path::Rank,
        )?;
        Ok(r[0])
    }

    /// The slacks and the area of `arch` over `width` bits for each profile of `arrive_ps`, the
    /// candidate mapped once and timed at each ([`Truth::map`], [`Truth::time`], the packed
    /// library shared): equal to [`BenchTruth::slack`] called for each profile.
    ///
    /// # Errors
    /// The message of the failed map or timer.
    pub fn slacks_mapped_once(
        &self,
        arch: AdderArch,
        width: usize,
        profiles: &[Vec<(f64, f64)>],
        required_ps: f64,
    ) -> Result<Vec<(f64, f64)>, String> {
        self.profiles(
            arch,
            width,
            profiles,
            required_ps,
            &all_outputs(width),
            Path::MappedOnce,
        )
    }

    /// As [`BenchTruth::slacks_mapped_once`], each profile ranked by [`Truth::rank_one_transaction`],
    /// the map, the constraints and the timer of one transaction and no shared pack.
    ///
    /// # Errors
    /// The message of the failed map or timer.
    pub fn slacks_one_transaction(
        &self,
        arch: AdderArch,
        width: usize,
        profiles: &[Vec<(f64, f64)>],
        required_ps: f64,
    ) -> Result<Vec<(f64, f64)>, String> {
        self.profiles(
            arch,
            width,
            profiles,
            required_ps,
            &all_outputs(width),
            Path::OneTransaction,
        )
    }

    /// The slack in ps and the area of `arch` for each profile, by `path`. The operand bits are
    /// the nodes 1.. of a scratch module: the leaf of bit i of a is node 2 i + 1 and of b node
    /// 2 i + 2.
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_precision_loss,
        clippy::many_single_char_names,
        reason = "ps and fs; operand names of an adder"
    )]
    fn profiles(
        &self,
        arch: AdderArch,
        width: usize,
        profiles: &[Vec<(f64, f64)>],
        required_ps: f64,
        want: &[Option<u32>],
        path: Path,
    ) -> Result<Vec<(f64, f64)>, String> {
        let tk = TimingKnobs::default();
        let wk = WireKnobs::default();
        let mut truth = Truth::new(
            &self.libs,
            &self.lib,
            &self.opts,
            &tk,
            &wk,
            Some(&self.driver),
        )
        .ok_or_else(|| "the library has no inverter".to_owned())?;
        if path == Path::MappedOnce {
            truth.prepare().map_err(|d| d.message)?;
        }
        let node = |k: usize| craft_bit::NodeId::new(u32::try_from(k).unwrap_or(u32::MAX));
        let a: Vec<Lit> = (0..width)
            .map(|i| Lit::new(node(2 * i + 1), false))
            .collect();
        let b: Vec<Lit> = (0..width)
            .map(|i| Lit::new(node(2 * i + 2), false))
            .collect();
        let req = vec![(required_ps * 1000.0).round() as Fs; want.len()];
        let mut mapped: Option<Mapped> = None;
        let mut out = Vec::new();
        for p in profiles {
            let arrive = |l: Lit| {
                let k = l.node().raw() as usize;
                let (x, y) = p.get((k - 1) / 2).copied().unwrap_or((0.0, 0.0));
                ((if k % 2 == 1 { x } else { y }) * 1000.0).round() as Fs
            };
            let spec = Spec {
                a: &a,
                b: &b,
                cin: Lit::FALSE,
                want,
                arrive: &arrive,
                required: &req,
                load: &[],
                graph: None,
            };
            let r = match path {
                Path::Rank => truth.rank(arch, &spec),
                Path::OneTransaction => truth.rank_one_transaction(arch, &spec),
                Path::MappedOnce => {
                    if mapped.is_none() {
                        mapped = truth.map(arch, &spec).map_err(|d| d.message)?;
                    }
                    match &mapped {
                        Some(m) => truth.time(arch, m, &spec).map(Some),
                        None => Ok(None),
                    }
                }
            }
            .map_err(|d| d.message)?
            .ok_or_else(|| "a constant output".to_owned())?;
            out.push((r.0 as f64 / 1000.0, r.1));
        }
        Ok(out)
    }
}

/// How [`BenchTruth`] ranks a profile.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Path {
    /// [`Truth::rank`].
    Rank,
    /// One [`Truth::map`] for all the profiles, [`Truth::time`] on the shared pack for each.
    MappedOnce,
    /// [`Truth::rank_one_transaction`].
    OneTransaction,
}

/// The outputs of an adder of `width` bits: every sum bit and the carry out.
fn all_outputs(width: usize) -> Vec<Option<u32>> {
    (0..=width)
        .map(|k| (k < width).then(|| u32::try_from(k).unwrap_or(0)))
        .collect()
}

#[cfg(test)]
mod tests {
    use craft_bit::NodeId;

    use super::*;

    fn lit(n: u32, c: bool) -> Lit {
        Lit::new(NodeId::new(n), c)
    }

    /// The key of a 2-bit adder over the leaves `leaves` (a0 a1 b0 b1), arriving at `at`.
    fn key_of(leaves: [u32; 4], at: &[(u32, Fs)], required: &[Fs], load: &[f64]) -> RankKey {
        let a = [lit(leaves[0], false), lit(leaves[1], false)];
        let b = [lit(leaves[2], false), lit(leaves[3], false)];
        let want = [Some(0), Some(1), None];
        let arrive = |l: Lit| {
            at.iter()
                .find(|(n, _)| *n == l.node().raw())
                .map_or(0, |x| x.1)
        };
        Spec {
            a: &a,
            b: &b,
            cin: lit(0, false),
            want: &want,
            arrive: &arrive,
            required,
            load,
            graph: None,
        }
        .key(AdderArch::BrentKung)
    }

    /// The key of the 2-bit adder of `arch` with the given polarity of a0, the carry-in, and the outputs.
    fn key_with(arch: AdderArch, a0_compl: bool, cin: Lit, want: &[Option<u32>]) -> RankKey {
        let a = [lit(2, a0_compl), lit(3, false)];
        let b = [lit(4, false), lit(5, false)];
        let arrive = |_: Lit| 10;
        Spec {
            a: &a,
            b: &b,
            cin,
            want,
            arrive: &arrive,
            required: &REQ,
            load: &LOAD,
            graph: None,
        }
        .key(arch)
    }

    /// The architecture, the polarity of an operand, the carry-in and the outputs asked for are
    /// each part of the key.
    #[test]
    fn the_architecture_polarity_carry_in_and_outputs_are_part_of_the_key() {
        let all = [Some(0), Some(1), None];
        let base = key_with(AdderArch::BrentKung, false, lit(0, false), &all);
        let others = [
            key_with(AdderArch::KoggeStone, false, lit(0, false), &all),
            key_with(AdderArch::BrentKung, true, lit(0, false), &all),
            key_with(AdderArch::BrentKung, false, lit(0, true), &all),
            key_with(AdderArch::BrentKung, false, lit(6, false), &all),
            key_with(
                AdderArch::BrentKung,
                false,
                lit(0, false),
                &[Some(0), Some(1), Some(1)],
            ),
        ];
        for other in others {
            assert_ne!(base, other);
        }
    }

    const REQ: [Fs; 3] = [900, 900, 900];
    const LOAD: [f64; 3] = [0.0, 2.0, 0.0];

    /// Two regions with other leaf nodes and the same times have the same rank, so one key.
    #[test]
    fn regions_with_the_same_shape_and_times_have_one_key() {
        let one = key_of(
            [2, 3, 4, 5],
            &[(2, 10), (3, 20), (4, 10), (5, 20)],
            &REQ,
            &LOAD,
        );
        let two = key_of(
            [12, 13, 14, 15],
            &[(12, 10), (13, 20), (14, 10), (15, 20)],
            &REQ,
            &LOAD,
        );
        assert_eq!(one, two);
    }

    /// A different arrival, required time, load or leaf sharing is another rank.
    #[test]
    fn a_different_time_or_shape_is_another_key() {
        let at = [(2, 10), (3, 20), (4, 10), (5, 20)];
        let base = key_of([2, 3, 4, 5], &at, &REQ, &LOAD);
        let later = key_of(
            [2, 3, 4, 5],
            &[(2, 10), (3, 21), (4, 10), (5, 20)],
            &REQ,
            &LOAD,
        );
        let tighter = key_of([2, 3, 4, 5], &at, &[900, 899, 900], &LOAD);
        let loaded = key_of([2, 3, 4, 5], &at, &REQ, &[0.0, 3.0, 0.0]);
        let shared = key_of([2, 3, 2, 5], &[(2, 10), (3, 20), (5, 20)], &REQ, &LOAD);
        for other in [later, tighter, loaded, shared] {
            assert_ne!(base, other);
        }
    }

    /// The part of the key that the map reads is shared by ranks that differ in their times only,
    /// and told apart by architecture, shape (leaf sharing, polarity, constants) and outputs.
    #[test]
    fn the_structure_ignores_the_times_and_sees_the_shape() {
        let at = [(2, 10), (3, 20), (4, 10), (5, 20)];
        let base = key_of([2, 3, 4, 5], &at, &REQ, &LOAD);
        let times = key_of(
            [2, 3, 4, 5],
            &[(2, 11), (3, 25), (4, 12), (5, 21)],
            &[901, 899, 900],
            &[1.0, 3.0, 0.5],
        );
        assert_ne!(base, times);
        assert_eq!(base.structure(), times.structure());
        // A renamed leaf set is the same structure.
        let renamed = key_of(
            [12, 13, 14, 15],
            &[(12, 10), (13, 20), (14, 10), (15, 20)],
            &REQ,
            &LOAD,
        );
        assert_eq!(base.structure(), renamed.structure());
        // A leaf read twice is another structure.
        let shared = key_of([2, 3, 2, 5], &[(2, 10), (3, 20), (5, 20)], &REQ, &LOAD);
        assert_ne!(base.structure(), shared.structure());
        let all = [Some(0), Some(1), None];
        let kw = |a, c, w: &[Option<u32>]| key_with(a, c, lit(0, false), w).structure().clone();
        let one = kw(AdderArch::BrentKung, false, &all);
        assert_ne!(one, kw(AdderArch::KoggeStone, false, &all));
        assert_ne!(one, kw(AdderArch::BrentKung, true, &all));
        assert_ne!(one, kw(AdderArch::BrentKung, false, &[Some(0), Some(1)]));
    }

    /// A load of 0 and a missing load are the same to the rank.
    #[test]
    fn no_load_is_the_same_as_a_load_of_zero() {
        let at = [(2, 10), (3, 20), (4, 10), (5, 20)];
        assert_eq!(
            key_of([2, 3, 4, 5], &at, &REQ, &LOAD),
            key_of([2, 3, 4, 5], &at, &REQ, &[0.0, 2.0])
        );
    }
}
