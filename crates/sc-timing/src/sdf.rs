//! The delays and timing checks of a timer as an SDF file (IEEE Std 1497-2001, SDF 3.0), for a
//! gate-level simulator.
//!
//! [`sdf`] reads a timer whose scenarios are up to date and returns the model of `sc-sdf`
//! (`sc_sdf::Sdf`) and a [`SdfReport`]. What it writes, per leaf instance of the netlist:
//!
//! - an `IOPATH` (5.4.6, p. 28) for every delay arc of the library (combinational, clock to
//!   output, clear and preset): the rise and fall values of the output, from the delays the
//!   timer stored for the arc at the slews and loads it saw. An arc that starts at a clock edge
//!   carries `posedge` or `negedge` on its input, because an edge-qualified `IOPATH` annotates
//!   only a model path with the same edge (5.4.6, p. 29). Any other arc has no edge and merges
//!   the delays of the two input edges the way the timer merges arcs (late takes the larger,
//!   early the smaller). The condition is the `sdf_cond` of the arc as it stands, else its
//!   `when` condition converted by `cond` (5.4.7, p. 30; a simulator matches it to the
//!   conditional specify path of the cell model, IEEE Std 1800-2023 Clause 32, p. 925). A path
//!   without a condition is written before the conditional paths of the same two pins, because
//!   it annotates all of them (5.4.6, p. 29) and a later entry wins.
//! - a timing check for every constraint arc (5.5, p. 39): `SETUP`, `HOLD`, `RECOVERY`,
//!   `REMOVAL`, and `SETUPHOLD` or `RECREM` when the library has both arcs for the same pins and
//!   clock edge and the same conditions (5.5.6, p. 45; 5.5.9, p. 48); `WIDTH` and `PERIOD`
//!   (5.5.12 and 5.5.13, p. 51) from the minimum pulse width arcs and the `min_pulse_width` and
//!   `minimum_period` groups of the pins. The clock port carries the edge of the arc. A data
//!   edge is written when `sdf_edges` asks for it, and for recovery and removal (the release edge
//!   of the asynchronous pin); else the limit is the largest over the data edges. The limit is
//!   read from the constraint table at the data slew of the timer (late for setup and
//!   recovery, early for hold and removal, the rule of the timer's own checks) and the clock
//!   slew at the clock pin. The conditions: `sdf_cond_start` is the stamp event and
//!   `sdf_cond_end` the check event (5.5.1, p. 42); in `SETUPHOLD` and `RECREM` they are `SCOND`
//!   and `CCOND`, in the single checks they are the `COND` of the port of the event (the data
//!   port for the start of a setup, the clock port for the start of a hold).
//! - an `INTERCONNECT` (5.4.11, p. 33) from each driver pin to each load pin of a net, from the
//!   net arcs of the timer, in the cell of the design top.
//!
//! Columns. The values are `min:typ:max` triples (5.4.1, p. 24) of up to three corners, named in
//! [`SdfOpts`] and found among the scenarios of the timer. The minimum is the early side of its
//! corner, the typical and maximum values the late side. With one corner or none named the file
//! has single values, the late side of that corner (the first scenario without a name).
//!
//! Nothing is dropped silently. An arc, check or net the writer leaves out is counted in the
//! [`SdfReport`], named by cell and arc or by instance, with a code of its own (`TIM0812` to
//! `TIM0819`): no form in the subset, a condition that cannot be written, limits SDF cannot
//! hold, no value in the timer.
//!
//! Parallelism and memory. [`sdf_to`] hands the cells to a [`SdfSink`] in file order and holds no
//! more than a wave of them. The instances are cut in chunks of a fixed number; a wave is
//! `WAVE_PER_THREAD` chunks for each thread of the pool, made in parallel (started in order of
//! their number of arcs), then passed to the sink in instance order and dropped. So the cells
//! alive at once are at most `WAVE_PER_THREAD * threads * CHUNK` (`SdfReport::peak_cells`), and
//! the bytes are the same at any thread count. The nets are cut the same way, one cell of the
//! design top for each chunk of 512 nets, so a net chunk is bounded by its nets and their sinks. The
//! counts and lists of the report are bounded by the library and by `LISTED`, not by the design.
//! The serial parts are the hand-over to the sink, which writes the file and is inherently
//! ordered (its cost is the size of the file), and the choice of the columns. [`sdf`] collects
//! the cells into one model, for tests and small designs.

mod cond;
#[cfg(test)]
mod tests;

use std::cell::Cell as Flag;
use std::collections::BTreeMap;
use std::ops::Range;

use craft_api::diag::{Code, Diagnostic};
use craft_core::id::{InstId, LibCellId, PortId};
use craft_db::library::{ArcKind, Master, SdfEdges, TimingArc};
use craft_db::{Design, LibSet, MasterRef};
use craft_kernel::{run_at, try_map_costed};
use sc_sdf::{
    Cell, CheckKind, Divider, Edge, Entry, Header, Instance, PortSpec, PortTchk, RValue,
    ScaleNumber, ScaleUnit, Sdf, TimeScale, TimingCheck,
};

use crate::codes::{
    SDF_CHECK_COND, SDF_COND_UNWRITABLE, SDF_CORNER_DIFFERS, SDF_CORNER_UNKNOWN,
    SDF_CORNERS_DEFAULT, SDF_EDGE_UNUSED, SDF_EDGES_CLASH, SDF_EDGES_DEFAULT, SDF_LIMIT, SDF_MODE,
    SDF_NET_SOURCE, SDF_NO_FORM, SDF_OPTION, SDF_SELF_NET, SDF_UNTIMED, SDF_WHEN,
};
use crate::delay::{ArcModel, DelayCalc, calc};
use crate::graph::{ArcKind as GArc, Graph, NO_PIN, NONE, Values};
use crate::para::RcState;
use crate::prop::merge_into;
use crate::timer::{Timer, invariant};
use crate::types::{El, Rf, VertexId};

/// The most instances named in the lists of the report (untimed arcs and checks).
const LISTED: usize = 100;
/// The most distinct (cell, arc) pairs of [`SdfReport::unexpressed`].
const UNEXPRESSED_LISTED: usize = 10_000;

/// The count and the first cells of one code of unexpressed items.
type Listed = (Code, usize, Vec<(String, String)>);
/// Instances in a chunk of work.
const CHUNK: usize = 128;
/// Nets in a chunk of work.
const NET_CHUNK: usize = 512;
/// Chunks of one wave for each thread: enough that the threads of a wave do not wait for one
/// large chunk, few enough to bound the memory.
const WAVE_PER_THREAD: usize = 4;

/// The names of the written netlist, which the caller supplies so that the file names exactly
/// what `io.write_verilog` writes (escaping included).
pub trait Names: Sync {
    /// The path of the leaf instance `inst`, the instance names of its hierarchy from the top
    /// joined by `divider`, each as the netlist writer writes it.
    fn instance(&self, design: &Design, inst: InstId, divider: char) -> String;
    /// A cell type: the name of a library cell, or of the top module.
    fn celltype(&self, name: &str) -> String;
    /// A pin of a library cell, by its name in the library, as the netlist writer writes the
    /// port of the cell.
    fn pin(&self, master: &Master, name: &str) -> String;
    /// A port of the top module.
    fn port(&self, design: &Design, port: PortId) -> String;
}

/// Where the cells of the file go, in file order. [`sdf_to`] gives the header once and then the
/// cells, one at a time, from one thread.
pub trait SdfSink: Send {
    /// The header, before the first cell.
    ///
    /// # Errors
    /// The diagnostic that stops the run.
    fn header(&mut self, header: &Header) -> Result<(), Diagnostic>;
    /// The next cell.
    ///
    /// # Errors
    /// The diagnostic that stops the run.
    fn cell(&mut self, cell: Cell) -> Result<(), Diagnostic>;
}

/// A sink that keeps everything: the model of [`sdf`].
#[derive(Default)]
struct Collect {
    header: Option<Header>,
    cells: Vec<Cell>,
}

impl SdfSink for Collect {
    fn header(&mut self, header: &Header) -> Result<(), Diagnostic> {
        self.header = Some(header.clone());
        Ok(())
    }
    fn cell(&mut self, cell: Cell) -> Result<(), Diagnostic> {
        self.cells.push(cell);
        Ok(())
    }
}

/// What the file is made of.
#[derive(Clone, Debug)]
pub struct SdfOpts {
    /// The mode the file is asked for; the timer must be of it.
    pub mode: Option<String>,
    /// The corner of the first value of every triple.
    pub min_corner: Option<String>,
    /// The corner of the second value.
    pub typ_corner: Option<String>,
    /// The corner of the third value.
    pub max_corner: Option<String>,
    /// The divider of hierarchical names: `/` or `.`.
    pub divider: char,
    /// The unit of the file in ps: 1, 10, 100 or 1000.
    pub timescale_ps: u32,
}

impl Default for SdfOpts {
    fn default() -> Self {
        SdfOpts {
            mode: None,
            min_corner: None,
            typ_corner: None,
            max_corner: None,
            divider: '/',
            timescale_ps: 1,
        }
    }
}

/// Where the interconnect delays come from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NetSource {
    /// Stored (extracted) parasitics, for every net that has a network; the other nets are
    /// timed with the estimate.
    Extracted,
    /// The wire estimate of the timer.
    Estimated,
    /// The timer has no wire model: the net delays are zero.
    NoWire,
}

/// What [`sdf`] wrote and what it left out.
#[derive(Clone, Debug)]
pub struct SdfReport {
    /// The cells written, the interconnect cells included.
    pub cells: usize,
    /// The most cells held at once, made and not yet passed to the sink. It is at most
    /// `4 * threads * 128` and so depends on the thread count, as the bound does; the file does
    /// not.
    pub peak_cells: usize,
    /// The `IOPATH` entries.
    pub iopaths: usize,
    /// The timing checks.
    pub checks: usize,
    /// The `INTERCONNECT` entries.
    pub interconnects: usize,
    /// The arcs, checks and conditions left out because the subset cannot express them, by
    /// library cell and arc, with the code, in order of cell and arc; at most 10000.
    pub unexpressed: Vec<(String, String, Code)>,
    /// How many times each code of `unexpressed` happened, counting every instance.
    pub unexpressed_counts: BTreeMap<String, usize>,
    /// Delay arcs the timer has no value for.
    pub untimed_arcs: usize,
    /// Timing checks the timer has no value for.
    pub untimed_checks: usize,
    /// Net arcs the timer has no value for.
    pub untimed_nets: usize,
    /// The first of them by instance (or net) and arc.
    pub untimed: Vec<(String, String)>,
    /// Where the interconnect delays come from.
    pub net_source: NetSource,
    /// Nets timed with stored parasitics, with the estimate for lack of them, with the
    /// estimate because their network is not usable.
    pub nets_by_origin: [u64; 3],
    /// The corner of each of the three places of a triple; for single values only the third.
    pub corners: [Option<String>; 3],
    /// Whether the values are single values.
    pub single: bool,
    /// The notes and warnings of the run, in a fixed order.
    pub notes: Vec<Diagnostic>,
}

/// The corners of the columns, as scenario indices.
#[derive(Clone, Copy, Debug)]
struct Cols {
    scen: [Option<usize>; 3],
    single: bool,
}

/// The side of a corner that column `col` reads for a delay.
fn delay_el(col: usize) -> El {
    if col == 0 { El::Early } else { El::Late }
}

impl Cols {
    fn used(&self) -> Vec<usize> {
        let mut u: Vec<usize> = self.scen.iter().flatten().copied().collect();
        u.sort_unstable();
        u.dedup();
        u
    }

    /// `f(scenario, column)` for each column that has a corner.
    fn eval(&self, f: &dyn Fn(usize, usize) -> Option<f64>) -> [Option<f64>; 3] {
        let mut out = [None; 3];
        for (c, s) in self.scen.iter().enumerate() {
            if let Some(s) = *s {
                out[c] = f(s, c).filter(|v| v.is_finite());
            }
        }
        out
    }

    fn pack(&self, v: [Option<f64>; 3]) -> RValue {
        if self.single {
            return v[2].map_or(RValue::Empty, RValue::Single);
        }
        if v.iter().all(Option::is_none) {
            return RValue::Empty;
        }
        RValue::Triple {
            min: v[0],
            typ: v[1],
            max: v[2],
        }
    }

    fn rvalue(&self, f: &dyn Fn(usize, usize) -> Option<f64>) -> RValue {
        self.pack(self.eval(f))
    }
}

/// The columns named in `opts`, and the note that says what the file holds.
fn columns(
    timer: &Timer,
    opts: &SdfOpts,
) -> Result<(Cols, [Option<String>; 3], Diagnostic), Diagnostic> {
    let scen = timer.scenarios();
    let have: Vec<&str> = scen.iter().map(|s| s.corner.as_str()).collect();
    let find = |name: &str| {
        scen.iter().position(|s| s.corner == name).ok_or_else(|| {
            Diagnostic::new(
                SDF_CORNER_UNKNOWN,
                format!(
                    "`{name}` is not the corner of a scenario of the timer (corners: {})",
                    have.join(", ")
                ),
            )
        })
    };
    let given = [&opts.min_corner, &opts.typ_corner, &opts.max_corner];
    let mut idx = [None; 3];
    for (i, g) in given.iter().enumerate() {
        if let Some(n) = g {
            idx[i] = Some(find(n)?);
        }
    }
    let n = idx.iter().flatten().count();
    let name = |s: usize| scen[s].corner.clone();
    if n <= 1 {
        let s = idx.iter().flatten().next().copied().unwrap_or(0);
        let what = if n == 0 {
            "no corner is named (min_corner, typ_corner, max_corner)"
        } else {
            "one corner is named"
        };
        let note = Diagnostic::new(
            SDF_CORNERS_DEFAULT,
            format!(
                "{what}: the file has single values of the late side of corner {}",
                name(s)
            ),
        );
        return Ok((
            Cols {
                scen: [None, None, Some(s)],
                single: true,
            },
            [None, None, Some(name(s))],
            note,
        ));
    }
    let places = ["min", "typ", "max"];
    let empty: Vec<&str> = idx
        .iter()
        .zip(places)
        .filter(|(i, _)| i.is_none())
        .map(|(_, p)| p)
        .collect();
    let message = if empty.is_empty() {
        "three corners are named: the file has min:typ:max triples".to_owned()
    } else {
        format!(
            "no corner is named for {}: that place of every triple is empty",
            empty.join(", ")
        )
    };
    let names = [idx[0].map(name), idx[1].map(name), idx[2].map(name)];
    Ok((
        Cols {
            scen: idx,
            single: false,
        },
        names,
        Diagnostic::new(SDF_CORNERS_DEFAULT, message),
    ))
}

/// A sort key of the entries of a cell: the order of the file.
type Key = (u8, u32, u32, u32);

/// The counts and lists of one chunk of work.
#[derive(Default)]
struct Stats {
    iopaths: usize,
    checks: usize,
    interconnects: usize,
    untimed_arcs: usize,
    untimed_checks: usize,
    untimed_nets: usize,
    untimed: Vec<(String, String)>,
    unexpressed: BTreeMap<(String, String, String), (Code, usize)>,
    nets: [u64; 3],
}

impl Stats {
    fn unexpressed(&mut self, cell: &str, arc: String, code: &Code) {
        let key = (cell.to_owned(), arc, code.as_str().to_owned());
        self.unexpressed.entry(key).or_insert((code.clone(), 0)).1 += 1;
    }

    fn untimed(&mut self, what: &str, inst: impl FnOnce() -> String, arc: String) {
        match what {
            "arc" => self.untimed_arcs += 1,
            "check" => self.untimed_checks += 1,
            _ => self.untimed_nets += 1,
        }
        if self.untimed.len() < LISTED {
            self.untimed.push((inst(), arc));
        }
    }

    fn merge(&mut self, o: Stats) {
        self.iopaths += o.iopaths;
        self.checks += o.checks;
        self.interconnects += o.interconnects;
        self.untimed_arcs += o.untimed_arcs;
        self.untimed_checks += o.untimed_checks;
        self.untimed_nets += o.untimed_nets;
        let room = LISTED.saturating_sub(self.untimed.len());
        self.untimed.extend(o.untimed.into_iter().take(room));
        for (k, (c, n)) in o.unexpressed {
            self.unexpressed.entry(k).or_insert((c, 0)).1 += n;
        }
        for (a, b) in self.nets.iter_mut().zip(o.nets) {
            *a += b;
        }
    }
}

/// The description of an arc for a message: its pins and kind.
fn arc_desc(master: &Master, arc: &TimingArc) -> String {
    let pin = |i: u16| {
        master
            .pins
            .get(usize::from(i))
            .map_or("?", |p| p.name.as_str())
    };
    format!("{} -> {} ({:?})", pin(arc.from), pin(arc.to), arc.kind)
}

fn edge_of(rf: Rf) -> Edge {
    match rf {
        Rf::Rise => Edge::Posedge,
        Rf::Fall => Edge::Negedge,
    }
}

/// The graph arc of library arc `global` between the vertices `vf` and `vt`.
fn graph_arc(g: &Graph, vf: u32, vt: u32, global: u32) -> Option<usize> {
    g.fanin
        .row(vt as usize)
        .iter()
        .map(|a| a.0 as usize)
        .find(|&a| {
            g.arcs.from[a] == vf
                && match g.arcs.kind[a] {
                    GArc::Cell(m) | GArc::Check(m) => g.models[m as usize] == ArcModel::Lib(global),
                    GArc::Net(_) => false,
                }
        })
}

/// What the work of every chunk reads.
struct Shared<'a> {
    timer: &'a Timer,
    design: &'a Design,
    libs: &'a LibSet,
    names: &'a dyn Names,
    cols: Cols,
    used: Vec<usize>,
    div: char,
    /// The index in `Design::corners` of the corner of each scenario.
    corner_of: Vec<usize>,
    calc: &'static dyn DelayCalc,
    pin_base: u32,
}

/// Which pair of checks a constraint arc belongs to.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Family {
    SetupHold,
    RecRem,
}

/// One constraint arc, ready to be written alone or joined with its partner.
struct Part {
    idx: u32,
    from: u16,
    to: u16,
    clk: Rf,
    data_edge: Option<Rf>,
    family: Family,
    /// The hold or removal half.
    second: bool,
    start: Option<String>,
    end: Option<String>,
    vals: [Option<f64>; 3],
}

type Failure = (Code, String);

/// The context of one instance.
struct Cx<'s, 'a> {
    sh: &'s Shared<'a>,
    inst: u32,
    lc: LibCellId,
    master: &'a Master,
    base: u32,
    vert: Vec<Option<u32>>,
    /// The clock-to-output paths written without an edge so far: pins, condition and arc.
    bare: Vec<((u16, u16), Option<String>, String)>,
    st: &'s mut Stats,
}

impl Cx<'_, '_> {
    fn pin_name(&self, i: u16) -> String {
        let n = self
            .master
            .pins
            .get(usize::from(i))
            .map_or("", |p| p.name.as_str());
        self.sh.names.pin(self.master, n)
    }

    fn unexpressed(&mut self, arc: &TimingArc, code: &Code) {
        let d = arc_desc(self.master, arc);
        let name = self.master.name.clone();
        self.st.unexpressed(&name, d, code);
    }

    fn untimed(&mut self, what: &str, arc: &TimingArc, why: &str) {
        let d = format!("{} [{why}]", arc_desc(self.master, arc));
        let (sh, inst) = (self.sh, self.inst);
        self.st.untimed(
            what,
            || sh.names.instance(sh.design, InstId::new(inst), sh.div),
            d,
        );
    }

    /// The condition of a delay arc.
    fn path_cond(&self, arc: &TimingArc) -> Result<Option<String>, Failure> {
        if let Some(c) = arc.sdf.as_ref().and_then(|s| s.cond.as_ref()) {
            return if sc_sdf::path_condition_ok(c) {
                Ok(Some(c.clone()))
            } else {
                Err((SDF_COND_UNWRITABLE, format!("`{c}`")))
            };
        }
        let Some(w) = &arc.when else {
            return Ok(None);
        };
        let (names, master) = (self.sh.names, self.master);
        match cond::when_to_sdf(w, &|n| names.pin(master, n)) {
            Ok(c) if sc_sdf::path_condition_ok(&c) => Ok(Some(c)),
            Ok(c) => Err((SDF_WHEN, format!("`{w}` gives `{c}`"))),
            Err(why) => Err((SDF_WHEN, format!("`{w}`: {why}"))),
        }
    }

    /// The start and end conditions of a timing check arc.
    fn check_conds(arc: &TimingArc) -> Result<(Option<String>, Option<String>), Failure> {
        let sdf = arc.sdf.as_ref();
        let (start, end) = (
            sdf.and_then(|s| s.cond_start.clone()),
            sdf.and_then(|s| s.cond_end.clone()),
        );
        for c in [&start, &end].into_iter().flatten() {
            if !sc_sdf::check_condition_ok(c) {
                return Err((SDF_COND_UNWRITABLE, format!("`{c}`")));
            }
        }
        if start.is_none() && end.is_none() {
            // `sdf_cond` of a check group (Reference Manual R-2020.09, p. 327) is the
            // condition of the state-dependent group: it holds at both events.
            if let Some(c) = sdf.and_then(|s| s.cond.clone()) {
                if !sc_sdf::check_condition_ok(&c) {
                    return Err((SDF_COND_UNWRITABLE, format!("`{c}`")));
                }
                return Ok((Some(c.clone()), Some(c)));
            }
            if arc.when.is_some() {
                return Err((SDF_CHECK_COND, "a condition without an event".to_owned()));
            }
        }
        Ok((start, end))
    }

    fn delay_arc(
        &mut self,
        k: u32,
        arc: &TimingArc,
        entries: &mut Vec<(Key, Entry)>,
        pairs: &mut Vec<((u16, u16), u32)>,
    ) {
        let sh = self.sh;
        let (Some(vf), Some(vt)) = (
            self.vert.get(usize::from(arc.from)).copied().flatten(),
            self.vert.get(usize::from(arc.to)).copied().flatten(),
        ) else {
            self.untimed("arc", arc, "a pin is not connected");
            return;
        };
        let Some(ga) = graph_arc(&sh.timer.graph, vf, vt, self.base + k) else {
            self.untimed("arc", arc, "the graph has no arc");
            return;
        };
        let cond = match self.path_cond(arc) {
            Ok(c) => c,
            Err((code, _)) => {
                self.unexpressed(arc, &code);
                return;
            }
        };
        let edge = match arc.kind {
            ArcKind::RisingEdge => Some(Rf::Rise),
            ArcKind::FallingEdge => Some(Rf::Fall),
            _ => None,
        };
        // The clock edge of the path is the start event of the arc: `sdf_edges` asks for it with
        // `start_edge` or `both_edges` and drops it with `noedge`. An arc without the attribute
        // keeps it, although the Liberty reference gives `noedge` as the default (p. 328): a path
        // without an edge annotates every specify path between its pins (5.4.6, p. 29; IEEE Std
        // 1800-2023 32.4.1, p. 926), so a cell with a rising and a falling clock arc on one pair
        // of pins would get the delay written last on both. The note `TIM0821` says so.
        // `end_edge` is an edge
        // on the output, which an `IOPATH` has no place for (5.4.6, p. 28): the rise and fall
        // values already say which output edge each is for. The delays are those of the clock
        // edge of the arc whatever is written.
        let written = edge.filter(|_| {
            !matches!(
                arc.sdf.as_ref().and_then(|s| s.edges),
                Some(SdfEdges::NoEdge | SdfEdges::EndEdge)
            )
        });
        let asked = arc.sdf.as_ref().and_then(|s| s.edges);
        if edge.is_some() && asked.is_none() {
            self.unexpressed(arc, &SDF_EDGES_DEFAULT);
        }
        if edge.is_none() && matches!(asked, Some(SdfEdges::StartEdge | SdfEdges::BothEdges)) {
            self.unexpressed(arc, &SDF_EDGE_UNUSED);
        }
        let value = |out: Rf| {
            sh.cols.rvalue(&|s, col| {
                let el = delay_el(col);
                let ad = sh.timer.sv[s].arc_delay.get(ga);
                let mut cur = f64::NAN;
                for inp in Rf::ALL {
                    if edge.is_some_and(|e| e != inp) {
                        continue;
                    }
                    merge_into(el, &mut cur, ad[el.idx()][inp.idx()][out.idx()]);
                }
                (!cur.is_nan()).then_some(cur)
            })
        };
        let (rise, fall) = (value(Rf::Rise), value(Rf::Fall));
        if rise == RValue::Empty && fall == RValue::Empty {
            self.untimed("arc", arc, "the timer has no delay");
            return;
        }
        let pair = (arc.from, arc.to);
        if edge.is_some() && written.is_none() {
            let desc = arc_desc(self.master, arc);
            if let Some(b) = self.bare.iter().find(|b| b.0 == pair && b.1 == cond) {
                // The path written first is replaced by this one in the simulator.
                let both = format!("{} replaced by {desc}", b.2);
                let name = self.master.name.clone();
                self.st.unexpressed(&name, both, &SDF_EDGES_CLASH);
            }
            self.bare.push((pair, cond.clone(), desc));
        }
        let first = if let Some(p) = pairs.iter().find(|p| p.0 == pair) {
            p.1
        } else {
            pairs.push((pair, k));
            k
        };
        let key = (0, first, u32::from(cond.is_some()), k);
        entries.push((
            key,
            Entry::IoPath {
                cond,
                input: PortSpec {
                    edge: written.map(edge_of),
                    port: self.pin_name(arc.from),
                },
                output: self.pin_name(arc.to),
                values: vec![rise, fall],
            },
        ));
        self.st.iopaths += 1;
    }

    /// The limit of the constraint arc at global index `global` for scenario `s`.
    fn check_value(
        &self,
        s: usize,
        global: u32,
        (vf, vt): (u32, u32),
        setup_like: bool,
        clk: Rf,
        rfs: &[Rf],
    ) -> Option<f64> {
        let st = &self.sh.timer.sv[s];
        let rec = &st.lib.arcs[global as usize];
        let el = if setup_like { El::Late } else { El::Early };
        let (cs, _) = self
            .sh
            .timer
            .env_of(s)
            .clocks()
            .clock_slew(VertexId(vf), el, clk);
        let mut best: Option<f64> = None;
        for &rf in rfs {
            if !rec.has_constraint(rf) {
                continue;
            }
            let slew = st.vals.slew[Values::slew_ix(vt as usize, el, rf)];
            if !slew.is_finite() {
                continue;
            }
            if let Some(v) = self.sh.calc.check(&st.lib, rec, slew, cs, rf)
                && v.is_finite()
            {
                best = Some(best.map_or(v, |b| b.max(v)));
            }
        }
        best
    }

    fn check_arc(&mut self, k: u32, arc: &TimingArc, parts: &mut Vec<Part>) {
        let (setup_like, clk, family) = match arc.kind {
            ArcKind::SetupRising => (true, Rf::Rise, Family::SetupHold),
            ArcKind::SetupFalling => (true, Rf::Fall, Family::SetupHold),
            ArcKind::HoldRising => (false, Rf::Rise, Family::SetupHold),
            ArcKind::HoldFalling => (false, Rf::Fall, Family::SetupHold),
            ArcKind::RecoveryRising => (true, Rf::Rise, Family::RecRem),
            ArcKind::RecoveryFalling => (true, Rf::Fall, Family::RecRem),
            ArcKind::RemovalRising => (false, Rf::Rise, Family::RecRem),
            _ => (false, Rf::Fall, Family::RecRem),
        };
        let (start, end) = match Self::check_conds(arc) {
            Ok(c) => c,
            Err((code, _)) => {
                self.unexpressed(arc, &code);
                return;
            }
        };
        let sh = self.sh;
        let (Some(vf), Some(vt)) = (
            self.vert.get(usize::from(arc.from)).copied().flatten(),
            self.vert.get(usize::from(arc.to)).copied().flatten(),
        ) else {
            self.untimed("check", arc, "a pin is not connected");
            return;
        };
        let global = self.base + k;
        let rec0 = &sh.timer.sv[sh.used[0]].lib.arcs[global as usize];
        let existing: Vec<Rf> = Rf::ALL
            .into_iter()
            .filter(|&r| rec0.has_constraint(r))
            .collect();
        if existing.is_empty() {
            self.untimed("check", arc, "the arc has no constraint table");
            return;
        }
        let asked = arc.sdf.as_ref().and_then(|s| s.edges).is_some_and(|e| {
            if setup_like {
                matches!(e, SdfEdges::StartEdge | SdfEdges::BothEdges)
            } else {
                matches!(e, SdfEdges::EndEdge | SdfEdges::BothEdges)
            }
        });
        let groups: Vec<Option<Rf>> = if asked || family == Family::RecRem {
            existing.iter().copied().map(Some).collect()
        } else {
            vec![None]
        };
        for g in groups {
            let rfs: Vec<Rf> = g.map_or_else(|| existing.clone(), |r| vec![r]);
            let vals = sh
                .cols
                .eval(&|s, _| self.check_value(s, global, (vf, vt), setup_like, clk, &rfs));
            if vals.iter().all(Option::is_none) {
                self.untimed("check", arc, "the timer has no data slew");
                continue;
            }
            parts.push(Part {
                idx: k,
                from: arc.from,
                to: arc.to,
                clk,
                data_edge: g,
                family,
                second: !setup_like,
                start: start.clone(),
                end: end.clone(),
                vals,
            });
        }
    }

    /// Joins the halves and writes the checks of the parts.
    fn finish_checks(
        &mut self,
        master_arcs: &[TimingArc],
        parts: &[Part],
        entries: &mut Vec<(Key, Entry)>,
    ) {
        let sh = self.sh;
        let same = |a: &Part, b: &Part| {
            (a.from, a.to, a.clk, a.data_edge, a.family, &a.start, &a.end)
                == (b.from, b.to, b.clk, b.data_edge, b.family, &b.start, &b.end)
        };
        let mut used = vec![false; parts.len()];
        for i in 0..parts.len() {
            if used[i] {
                continue;
            }
            used[i] = true;
            let p = &parts[i];
            let arc = &master_arcs[p.idx as usize];
            let partner = (i + 1..parts.len())
                .find(|&j| !used[j] && parts[j].second != p.second && same(p, &parts[j]));
            let (dname, cname) = (self.pin_name(p.to), self.pin_name(p.from));
            let data = |edge: Option<Rf>, cond: Option<String>| PortTchk {
                spec: PortSpec {
                    edge: edge.map(edge_of),
                    port: dname.clone(),
                },
                cond,
            };
            let refr = |cond: Option<String>| PortTchk {
                spec: PortSpec {
                    edge: Some(edge_of(p.clk)),
                    port: cname.clone(),
                },
                cond,
            };
            if let Some(j) = partner {
                used[j] = true;
                let q = &parts[j];
                let (first, second) = if p.second { (q, p) } else { (p, q) };
                let sum_ok = (0..3).all(|c| match (first.vals[c], second.vals[c]) {
                    (Some(a), Some(b)) => a + b > 0.0,
                    _ => true,
                });
                if !sum_ok {
                    // SETUPHOLD needs a positive sum: the halves that are not negative stand
                    // alone, the others are counted.
                    let (fa, sa) = (
                        &master_arcs[first.idx as usize],
                        &master_arcs[second.idx as usize],
                    );
                    self.single(first, fa, entries);
                    self.single(second, sa, entries);
                    continue;
                }
                let kind = if p.family == Family::SetupHold {
                    CheckKind::SetupHold
                } else {
                    CheckKind::RecRem
                };
                entries.push((
                    (0, p.idx.min(q.idx), 2, 0),
                    Entry::Check(TimingCheck {
                        kind,
                        data: Some(data(p.data_edge, None)),
                        reference: refr(None),
                        scond: p.start.clone(),
                        ccond: p.end.clone(),
                        values: vec![sh.cols.pack(first.vals), sh.cols.pack(second.vals)],
                    }),
                ));
                self.st.checks += 1;
                continue;
            }
            self.single(p, arc, entries);
        }
    }

    /// One check of one half, on its own.
    fn single(&mut self, p: &Part, arc: &TimingArc, entries: &mut Vec<(Key, Entry)>) {
        let sh = self.sh;
        let (dname, cname) = (self.pin_name(p.to), self.pin_name(p.from));
        if p.vals.iter().flatten().any(|v| *v < 0.0) {
            self.unexpressed(arc, &SDF_LIMIT);
            return;
        }
        let kind = match (p.family, p.second) {
            (Family::SetupHold, false) => CheckKind::Setup,
            (Family::SetupHold, true) => CheckKind::Hold,
            (Family::RecRem, false) => CheckKind::Recovery,
            (Family::RecRem, true) => CheckKind::Removal,
        };
        let (dc, rc) = if p.second {
            (p.end.clone(), p.start.clone())
        } else {
            (p.start.clone(), p.end.clone())
        };
        entries.push((
            (0, p.idx, 2, 0),
            Entry::Check(TimingCheck {
                kind,
                data: Some(PortTchk {
                    spec: PortSpec {
                        edge: p.data_edge.map(edge_of),
                        port: dname,
                    },
                    cond: dc,
                }),
                reference: PortTchk {
                    spec: PortSpec {
                        edge: Some(edge_of(p.clk)),
                        port: cname,
                    },
                    cond: rc,
                },
                scond: None,
                ccond: None,
                values: vec![sh.cols.pack(p.vals)],
            }),
        ));
        self.st.checks += 1;
    }

    /// A minimum pulse width arc of the library: `WIDTH` of the phase that starts with each edge.
    fn width_arc(&mut self, k: u32, arc: &TimingArc, entries: &mut Vec<(Key, Entry)>) {
        let sh = self.sh;
        let Some(v) = self.vert.get(usize::from(arc.from)).copied().flatten() else {
            self.untimed("check", arc, "the pin is not connected");
            return;
        };
        let cond = match Self::check_conds(arc) {
            Ok((s, e)) => {
                if s.is_some() && e.is_some() && s != e {
                    self.unexpressed(arc, &SDF_CHECK_COND);
                    return;
                }
                s.or(e)
            }
            Err((code, _)) => {
                self.unexpressed(arc, &code);
                return;
            }
        };
        let global = self.base + k;
        for rf in Rf::ALL {
            let val = |s: usize, _| {
                let st = &sh.timer.sv[s];
                let rec = &st.lib.arcs[global as usize];
                if !rec.has_constraint(rf) {
                    return None;
                }
                let slew = st.vals.slew[Values::slew_ix(v as usize, El::Late, rf)];
                if !slew.is_finite() {
                    return None;
                }
                // At a clock pin the width is read at the clock slew of the check.
                let slew = sh
                    .timer
                    .env_of(s)
                    .clocks()
                    .pin_slew(VertexId(v), El::Late, rf, slew);
                sh.calc.check(&st.lib, rec, slew, slew, rf)
            };
            let rec0 = &sh.timer.sv[sh.used[0]].lib.arcs[global as usize];
            if !rec0.has_constraint(rf) {
                continue;
            }
            let vals = sh.cols.eval(&val);
            if vals.iter().all(Option::is_none) {
                self.untimed("check", arc, "the timer has no slew");
                continue;
            }
            if vals.iter().flatten().any(|x| *x < 0.0) {
                self.unexpressed(arc, &SDF_LIMIT);
                continue;
            }
            entries.push((
                (0, k, 3, u32::from(rf == Rf::Fall)),
                Entry::Check(TimingCheck {
                    kind: CheckKind::Width,
                    data: None,
                    reference: PortTchk {
                        spec: PortSpec {
                            edge: Some(edge_of(rf)),
                            port: self.pin_name(arc.from),
                        },
                        cond: cond.clone(),
                    },
                    scond: None,
                    ccond: None,
                    values: vec![sh.cols.pack(vals)],
                }),
            ));
            self.st.checks += 1;
        }
    }

    /// The master of the cell in the corner of scenario `s`.
    fn master_in(&self, s: usize) -> Option<&Master> {
        let c = self.sh.corner_of[s];
        if c == 0 {
            return Some(self.master);
        }
        let corner = &self.sh.design.corners[c];
        let id = (*corner.map.get(self.lc.raw() as usize)?)?;
        Some(corner.libs.master(id))
    }

    /// The `min_pulse_width` and `minimum_period` groups of the pins.
    fn pulse_checks(&mut self, entries: &mut Vec<(Key, Entry)>) {
        let sh = self.sh;
        let master = self.master;
        for (pi, pin) in master.pins.iter().enumerate() {
            let pi = u32::try_from(pi).unwrap_or(u32::MAX);
            for (j, g) in pin.pulse.min_pulse_width.iter().enumerate() {
                let j32 = u32::try_from(j).unwrap_or(u32::MAX);
                let Some(cond) = self.pulse_cond(
                    &pin.name,
                    g.when.as_ref(),
                    g.sdf_cond.as_ref(),
                    "min_pulse_width",
                    j,
                ) else {
                    continue;
                };
                for (n, (edge, high)) in [(Edge::Posedge, true), (Edge::Negedge, false)]
                    .into_iter()
                    .enumerate()
                {
                    if (if high { g.high_ps } else { g.low_ps }).is_none() {
                        continue;
                    }
                    let differs = Flag::new(false);
                    let vals = sh.cols.eval(&|s, _| {
                        let m = self.master_in(s)?;
                        let p = m.pins.iter().find(|p| p.name == pin.name)?;
                        let Some(h) = p.pulse.min_pulse_width.get(j) else {
                            differs.set(true);
                            return None;
                        };
                        if h.when != g.when || h.sdf_cond != g.sdf_cond {
                            differs.set(true);
                            return None;
                        }
                        if high { h.high_ps } else { h.low_ps }
                    });
                    self.pulse_entry(
                        entries,
                        (1, pi, j32 * 4 + u32::try_from(n).unwrap_or(0), 0),
                        (CheckKind::Width, Some(edge)),
                        (&pin.name, &cond),
                        vals,
                        differs.get(),
                        format!("pin {} min_pulse_width {j}", pin.name),
                    );
                }
            }
            for (j, g) in pin.pulse.minimum_period.iter().enumerate() {
                let j32 = u32::try_from(j).unwrap_or(u32::MAX);
                let Some(cond) = self.pulse_cond(
                    &pin.name,
                    g.when.as_ref(),
                    g.sdf_cond.as_ref(),
                    "minimum_period",
                    j,
                ) else {
                    continue;
                };
                if g.period_ps.is_none() {
                    continue;
                }
                let differs = Flag::new(false);
                let vals = sh.cols.eval(&|s, _| {
                    let m = self.master_in(s)?;
                    let p = m.pins.iter().find(|p| p.name == pin.name)?;
                    let Some(h) = p.pulse.minimum_period.get(j) else {
                        differs.set(true);
                        return None;
                    };
                    if h.when != g.when || h.sdf_cond != g.sdf_cond {
                        differs.set(true);
                        return None;
                    }
                    h.period_ps
                });
                self.pulse_entry(
                    entries,
                    (2, pi, j32, 0),
                    (CheckKind::Period, None),
                    (&pin.name, &cond),
                    vals,
                    differs.get(),
                    format!("pin {} minimum_period {j}", pin.name),
                );
            }
        }
    }

    /// The condition of a pulse group; `None` when the group cannot be written (counted).
    #[allow(
        clippy::option_option,
        reason = "`None` is a group that cannot be written, `Some(None)` a group without a condition"
    )]
    fn pulse_cond(
        &mut self,
        pin: &str,
        when: Option<&String>,
        sdf_cond: Option<&String>,
        group: &str,
        j: usize,
    ) -> Option<Option<String>> {
        let name = self.master.name.clone();
        let d = format!("pin {pin} {group} {j}");
        match (sdf_cond, when) {
            (Some(c), _) if sc_sdf::check_condition_ok(c) => Some(Some(c.clone())),
            (Some(_), _) => {
                self.st.unexpressed(&name, d, &SDF_COND_UNWRITABLE);
                None
            }
            (None, Some(_)) => {
                self.st.unexpressed(&name, d, &SDF_CHECK_COND);
                None
            }
            (None, None) => Some(None),
        }
    }

    #[allow(clippy::too_many_arguments, reason = "the pieces of one check entry")]
    fn pulse_entry(
        &mut self,
        entries: &mut Vec<(Key, Entry)>,
        key: Key,
        (kind, edge): (CheckKind, Option<Edge>),
        (pin, cond): (&str, &Option<String>),
        vals: [Option<f64>; 3],
        differs: bool,
        desc: String,
    ) {
        let name = self.master.name.clone();
        if differs {
            self.st
                .unexpressed(&name, desc.clone(), &SDF_CORNER_DIFFERS);
        }
        if vals.iter().all(Option::is_none) {
            return;
        }
        if vals.iter().flatten().any(|x| *x < 0.0) {
            self.st.unexpressed(&name, desc, &SDF_LIMIT);
            return;
        }
        entries.push((
            key,
            Entry::Check(TimingCheck {
                kind,
                data: None,
                reference: PortTchk {
                    spec: PortSpec {
                        edge,
                        port: self.sh.names.pin(self.master, pin),
                    },
                    cond: cond.clone(),
                },
                scond: None,
                ccond: None,
                values: vec![self.sh.cols.pack(vals)],
            }),
        ));
        self.st.checks += 1;
    }
}

impl Shared<'_> {
    /// The cells of the instances `insts`, in order.
    fn cells(&self, insts: &[u32], st: &mut Stats) -> Vec<Cell> {
        let mut out = Vec::new();
        for &inst in insts {
            if let Some(c) = self.cell(inst, st) {
                out.push(c);
            }
        }
        out
    }

    fn cell(&self, inst: u32, st: &mut Stats) -> Option<Cell> {
        let MasterRef::LibCell(lc) = *self.design.insts.master.get(inst) else {
            return None;
        };
        let master = self.libs.master(lc);
        let rec = &self.timer.sv[self.used[0]].lib.cells[lc.raw() as usize];
        let mut vert: Vec<Option<u32>> = vec![None; master.pins.len()];
        for pid in self.design.pins_of(InstId::new(inst)) {
            let name: &str = self
                .design
                .names
                .get(self.design.pins.port.get(pid.raw()).raw());
            if let Some(i) = master.pins.iter().position(|p| p.name == name) {
                vert[i] = self.timer.pin_vertex(pid).map(|v| v.0);
            }
        }
        let mut cx = Cx {
            sh: self,
            inst,
            lc,
            master,
            base: rec.arcs.start,
            vert,
            bare: Vec::new(),
            st,
        };
        let mut entries: Vec<(Key, Entry)> = Vec::new();
        let mut pairs: Vec<((u16, u16), u32)> = Vec::new();
        let mut parts: Vec<Part> = Vec::new();
        for (k, arc) in master.arcs.iter().enumerate() {
            let k = u32::try_from(k).unwrap_or(u32::MAX);
            match arc.kind {
                ArcKind::Combinational
                | ArcKind::RisingEdge
                | ArcKind::FallingEdge
                | ArcKind::Clear
                | ArcKind::Preset => cx.delay_arc(k, arc, &mut entries, &mut pairs),
                ArcKind::ThreeStateEnable
                | ArcKind::ThreeStateDisable
                | ArcKind::NonSeqSetupRising
                | ArcKind::NonSeqHoldRising => cx.unexpressed(arc, &SDF_NO_FORM),
                ArcKind::MinPulseWidth => cx.width_arc(k, arc, &mut entries),
                _ => cx.check_arc(k, arc, &mut parts),
            }
        }
        cx.finish_checks(&master.arcs, &parts, &mut entries);
        cx.pulse_checks(&mut entries);
        if entries.is_empty() {
            return None;
        }
        entries.sort_by_key(|e| e.0);
        let path = self
            .names
            .instance(self.design, InstId::new(inst), self.div);
        Some(Cell {
            celltype: self.names.celltype(&master.name),
            instance: Instance::Path(path),
            entries: entries.into_iter().map(|e| e.1).collect(),
        })
    }

    /// The name of the pin or port of vertex `v`.
    fn vertex_name(&self, v: u32) -> Option<String> {
        let src = self.timer.graph.vertex_src[v as usize];
        if src == NO_PIN {
            return None;
        }
        if src.0 >= self.pin_base {
            return Some(
                self.names
                    .port(self.design, PortId::new(src.0 - self.pin_base)),
            );
        }
        let d = self.design;
        let inst = *d.pins.inst.get(src.0);
        let pin: &str = d.names.get(d.pins.port.get(src.0).raw());
        let MasterRef::LibCell(lc) = *d.insts.master.get(inst.raw()) else {
            return None;
        };
        Some(format!(
            "{}{}{}",
            self.names.instance(d, inst, self.div),
            self.div,
            self.names.pin(self.libs.master(lc), pin)
        ))
    }

    /// The interconnects of the nets `range`, in net order.
    #[allow(
        clippy::many_single_char_names,
        reason = "net, driver and arc of one loop"
    )]
    fn nets(&self, range: Range<usize>, st: &mut Stats) -> Vec<Entry> {
        let g = &self.timer.graph;
        let mut out = Vec::new();
        for n in range {
            if let Some(nw) = self
                .timer
                .wire
                .as_ref()
                .and_then(|w| w.nets.get(n))
                .and_then(Option::as_ref)
            {
                st.nets[match nw.rc {
                    RcState::Stored => 0,
                    RcState::Estimated => 1,
                    RcState::Unusable => 2,
                }] += 1;
            }
            let d = g.nets.driver[n];
            if d == NONE {
                if !g.nets.sinks.row(n).is_empty() {
                    st.untimed(
                        "net",
                        || format!("net {n}"),
                        "[the net has no driver]".to_owned(),
                    );
                }
                continue;
            }
            let Some(from) = self.vertex_name(d) else {
                st.untimed(
                    "net",
                    || format!("net {n}"),
                    "[the driver has no pin]".to_owned(),
                );
                continue;
            };
            for &v in g.nets.sinks.row(n) {
                let arc = g
                    .fanin
                    .row(v as usize)
                    .iter()
                    .map(|a| a.0 as usize)
                    .find(|&a| {
                        g.arcs.from[a] == d
                            && g.arcs.kind[a]
                                == GArc::Net(crate::types::NetIdx(u32::try_from(n).unwrap_or(NONE)))
                    });
                let Some(to) = self.vertex_name(v) else {
                    st.untimed("net", || from.clone(), "-> [a sink has no pin]".to_owned());
                    continue;
                };
                let Some(a) = arc else {
                    st.untimed(
                        "net",
                        || from.clone(),
                        format!("-> {to} [the graph has no arc]"),
                    );
                    continue;
                };
                if from == to {
                    st.unexpressed("", format!("{from} -> {to}"), &SDF_SELF_NET);
                    continue;
                }
                let value = |out: Rf| {
                    self.cols.rvalue(&|s, col| {
                        let el = delay_el(col);
                        let x = self.timer.sv[s].arc_delay.get(a)[el.idx()][out.idx()][out.idx()];
                        (!x.is_nan()).then_some(x)
                    })
                };
                let (r, f) = (value(Rf::Rise), value(Rf::Fall));
                if r == RValue::Empty && f == RValue::Empty {
                    st.untimed(
                        "net",
                        || from.clone(),
                        format!("-> {to} [the timer has no delay]"),
                    );
                    continue;
                }
                st.interconnects += 1;
                out.push(Entry::Interconnect {
                    from: from.clone(),
                    to,
                    values: vec![r, f],
                });
            }
        }
        out
    }
}

/// The message of the note of a code with its count and the first cells and arcs.
fn unexpressed_note(code: &Code, count: usize, first: &[(String, String)]) -> Diagnostic {
    let what = match code.as_str() {
        "TIM0812" => "library arcs have no SDF form and are left out",
        "TIM0813" => "arcs have a `when` condition that is not an SDF condition and are left out",
        "TIM0814" => {
            "arcs or checks have an SDF condition the grammar does not hold and are left out"
        }
        "TIM0815" => {
            "timing checks have a condition without a start or end condition and are left out"
        }
        "TIM0816" => "timing checks have limits SDF cannot hold and are left out",
        "TIM0821" => "clock-to-output arcs have no `sdf_edges` and keep their clock edge",
        "TIM0822" => {
            "clock-to-output paths are written without an edge on a pin pair that has another; the \
             first is lost"
        }
        "TIM0823" => "arcs without a clock edge have a start edge, which is not written",
        "TIM0818" => {
            "pulse width or period groups differ between corners; the value of that corner is left empty"
        }
        _ => "interconnects have the same pin at both ends and are left out",
    };
    let list: Vec<String> = first
        .iter()
        .take(10)
        .map(|(c, a)| {
            if c.is_empty() {
                format!("`{a}`")
            } else {
                format!("`{c}` {a}")
            }
        })
        .collect();
    Diagnostic::new(code.clone(), format!("{count} {what}: {}", list.join(", ")))
}

/// The delays and checks of `timer` as SDF, with the names of `names`, as one model: the cells of
/// [`sdf_to`] collected. For tests and small designs; a command writes with [`sdf_to`].
///
/// # Errors
/// As [`sdf_to`].
pub fn sdf(
    timer: &mut Timer,
    design: &Design,
    libs: &LibSet,
    opts: &SdfOpts,
    names: &dyn Names,
    threads: usize,
) -> Result<(Sdf, SdfReport), Diagnostic> {
    let mut sink = Collect::default();
    let report = sdf_to(timer, design, libs, opts, names, threads, &mut sink)?;
    let header = sink
        .header
        .ok_or_else(|| invariant("the SDF run gave no header"))?;
    Ok((
        Sdf {
            header,
            cells: sink.cells,
        },
        report,
    ))
}

/// The delays and checks of `timer` as SDF, with the names of `names`, given to `sink` in file
/// order: the header, the cells of the instances in instance order, then the interconnect cells.
///
/// The scenarios of the columns are brought up to date first. `threads` is the size of the pool
/// the work runs in (0 is the available parallelism); the cells do not depend on it. Memory: the
/// cells of one wave, see the module documentation.
///
/// # Errors
/// `TIM0807` for a corner that is no scenario of the timer; `TIM0809` for a divider or time
/// scale outside its list; `TIM0810` for a timer of another mode than `opts.mode`; the errors of
/// the update of the timer and of the sink.
#[allow(
    clippy::too_many_lines,
    reason = "options, columns, header, waves of instances, waves of nets: one sequence"
)]
pub fn sdf_to(
    timer: &mut Timer,
    design: &Design,
    libs: &LibSet,
    opts: &SdfOpts,
    names: &dyn Names,
    threads: usize,
    sink: &mut dyn SdfSink,
) -> Result<SdfReport, Diagnostic> {
    let divider = match opts.divider {
        '/' => Divider::Slash,
        '.' => Divider::Period,
        c => {
            return Err(Diagnostic::new(
                SDF_OPTION,
                format!("the divider `{c}` is not `/` or `.`"),
            ));
        }
    };
    let timescale = match opts.timescale_ps {
        1 => (ScaleNumber::One, ScaleUnit::Ps),
        10 => (ScaleNumber::Ten, ScaleUnit::Ps),
        100 => (ScaleNumber::Hundred, ScaleUnit::Ps),
        1000 => (ScaleNumber::One, ScaleUnit::Ns),
        t => {
            return Err(Diagnostic::new(
                SDF_OPTION,
                format!("the time scale of {t} ps is not 1, 10, 100 or 1000 ps"),
            ));
        }
    };
    if let (Some(want), Some(have)) = (&opts.mode, timer.scenarios().first().map(|s| &s.mode))
        && want != have
    {
        return Err(Diagnostic::new(
            SDF_MODE,
            format!("the timer is of the mode `{have}`, not `{want}`"),
        ));
    }
    let (cols, corner_names, cols_note) = columns(timer, opts)?;
    let used = cols.used();
    let list: Vec<u16> = used
        .iter()
        .map(|&s| u16::try_from(s).unwrap_or(u16::MAX))
        .collect();
    timer.ensure_scenarios(&list)?;
    let timer: &Timer = timer;
    let corner_of: Vec<usize> = timer
        .scenarios()
        .iter()
        .map(|s| {
            design
                .corners
                .iter()
                .position(|c| c.name == s.corner)
                .ok_or_else(|| {
                    invariant(format!(
                        "the corner {} is not a corner of the design",
                        s.corner
                    ))
                })
        })
        .collect::<Result<_, _>>()?;
    let nl = timer
        .src
        .as_netlist()
        .ok_or_else(|| invariant("the SDF writer needs a timer on the netlist of a design"))?;
    let sh = Shared {
        timer,
        design,
        libs,
        names,
        cols,
        used,
        div: opts.divider,
        corner_of,
        calc: calc(timer.mode),
        pin_base: nl.pin_base(),
    };
    let header = Header {
        design: design
            .top
            .map(|t| names.celltype(design.names.get(design.modules.name.get(t.raw()).raw()))),
        vendor: Some("SiliconCraft".to_owned()),
        program: Some("SiliconCraft".to_owned()),
        program_version: Some(env!("CARGO_PKG_VERSION").to_owned()),
        divider,
        voltage: None,
        process: None,
        temperature: None,
        timescale: TimeScale {
            number: timescale.0,
            unit: timescale.1,
        },
    };
    let top_type = header.design.clone().unwrap_or_default();
    sink.header(&header)?;
    let (cells, peak, stats) =
        run_at(threads, || -> Result<(usize, usize, Stats), Diagnostic> {
            let wave = craft_kernel::threads().max(1) * WAVE_PER_THREAD;
            let insts = nl.leaf_instances();
            let chunks: Vec<Range<usize>> = (0..insts.len())
                .step_by(CHUNK)
                .map(|a| a..(a + CHUNK).min(insts.len()))
                .collect();
            let cost = |r: &Range<usize>| -> u64 {
                insts[r.clone()]
                    .iter()
                    .map(|&i| match *design.insts.master.get(i) {
                        MasterRef::LibCell(lc) => 1 + libs.master(lc).arcs.len() as u64,
                        MasterRef::Module(_) => 1,
                    })
                    .sum()
            };
            let mut stats = Stats::default();
            let (mut written, mut peak) = (0usize, 0usize);
            for group in chunks.chunks(wave) {
                let parts = try_map_costed(group, cost, |_, r| {
                    let mut st = Stats::default();
                    let cells = sh.cells(&insts[r.clone()], &mut st);
                    Ok::<_, Diagnostic>((cells, st))
                })?;
                peak = peak.max(parts.iter().map(|(c, _)| c.len()).sum());
                for (c, st) in parts {
                    for cell in c {
                        sink.cell(cell)?;
                        written += 1;
                    }
                    stats.merge(st);
                }
            }
            let nn = timer.graph.nets.driver.len();
            let net_chunks: Vec<Range<usize>> = (0..nn)
                .step_by(NET_CHUNK)
                .map(|a| a..(a + NET_CHUNK).min(nn))
                .collect();
            for group in net_chunks.chunks(wave) {
                let parts = try_map_costed(
                    group,
                    |r| {
                        r.clone()
                            .map(|n| 1 + timer.graph.nets.sinks.row(n).len() as u64)
                            .sum()
                    },
                    |_, r| {
                        let mut st = Stats::default();
                        let e = sh.nets(r.clone(), &mut st);
                        Ok::<_, Diagnostic>((e, st))
                    },
                )?;
                // One cell of the top for each chunk of nets, so the cells do not depend on the
                // size of the wave.
                for (inter, st) in parts {
                    stats.merge(st);
                    if !inter.is_empty() {
                        sink.cell(Cell {
                            celltype: top_type.clone(),
                            instance: Instance::Top,
                            entries: inter,
                        })?;
                        written += 1;
                    }
                }
            }
            Ok((written, peak, stats))
        })??;
    Ok(report(&sh, cells, peak, stats, corner_names, cols_note))
}

fn report(
    sh: &Shared<'_>,
    cells: usize,
    peak_cells: usize,
    stats: Stats,
    corners: [Option<String>; 3],
    cols_note: Diagnostic,
) -> SdfReport {
    let [stored, estimated, unusable] = stats.nets;
    let net_source = if stored > 0 {
        NetSource::Extracted
    } else if sh.timer.wire.is_some() {
        NetSource::Estimated
    } else {
        NetSource::NoWire
    };
    let source_text = match net_source {
        NetSource::Extracted => "stored parasitics",
        NetSource::Estimated => "the wire estimate",
        NetSource::NoWire => "no wire model (the net delays are zero)",
    };
    let mut notes = vec![
        cols_note,
        Diagnostic::new(
            SDF_NET_SOURCE,
            format!(
                "the interconnect delays come from {source_text}: {stored} nets with stored \
                 parasitics, {estimated} with the estimate, {unusable} with the estimate because \
                 their stored network is not usable"
            ),
        ),
    ];
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut by_code: BTreeMap<String, Listed> = BTreeMap::new();
    let mut unexpressed = Vec::new();
    for ((cell, arc, code), (c, n)) in stats.unexpressed {
        *counts.entry(code.clone()).or_default() += n;
        let e = by_code.entry(code).or_insert((c.clone(), 0, Vec::new()));
        e.1 += n;
        if e.2.len() < 10 {
            e.2.push((cell.clone(), arc.clone()));
        }
        if unexpressed.len() < UNEXPRESSED_LISTED {
            unexpressed.push((cell, arc, c));
        }
    }
    for (_, (code, n, first)) in by_code {
        notes.push(unexpressed_note(&code, n, &first));
    }
    let untimed_total = stats.untimed_arcs + stats.untimed_checks + stats.untimed_nets;
    if untimed_total > 0 {
        let first: Vec<String> = stats
            .untimed
            .iter()
            .take(10)
            .map(|(i, a)| format!("`{i}` {a}"))
            .collect();
        notes.push(Diagnostic::new(
            SDF_UNTIMED,
            format!(
                "the timer has no value for {} delay arcs, {} timing checks and {} net arcs, \
                 which are left out: {}",
                stats.untimed_arcs,
                stats.untimed_checks,
                stats.untimed_nets,
                first.join(", ")
            ),
        ));
    }
    SdfReport {
        cells,
        peak_cells,
        iopaths: stats.iopaths,
        checks: stats.checks,
        interconnects: stats.interconnects,
        unexpressed,
        unexpressed_counts: counts,
        untimed_arcs: stats.untimed_arcs,
        untimed_checks: stats.untimed_checks,
        untimed_nets: stats.untimed_nets,
        untimed: stats.untimed,
        net_source,
        nets_by_origin: stats.nets,
        corners,
        single: sh.cols.single,
        notes,
    }
}
