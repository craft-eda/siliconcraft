//! `insert_ties`: tie cells for constant nets, a pass on the netlist subject.
//!
//! A constant net (`<const0>`, `<const1>`, or a net marked by an `assign`) has no form in DEF
//! or Bookshelf. The pass moves the loads of such nets onto tie cells of the loaded library:
//! one tie cell per constant value per module (one cell for both values when the chosen cell
//! has an output for each), split where the `max_capacitance` of the tie output pin (or
//! `tie.max_fanout`) demands it.
//!
//! The pass reads the design once (`plan`: the loads of the constant nets by one scan of the
//! nets, the choice of the cells, then the groups of each module, one task per module, put
//! together in module order) and writes it in one transaction (`apply`, serial). The scan of
//! the nets and pins is serial and linear in the design. `apply` is in proportion to the loads
//! moved, plus one scan of the instance and net rows for the names that are taken
//! (`used_names`, linear in the design and read-only; the names of a module that gets a cell
//! are kept, the others are dropped). Names are `tie_lo_<k>`, `tie_hi_<k>` and `tie_both_<k>`,
//! each free in its module. A constant net that a move empties and that is no `<const0>` or
//! `<const1>` net (the net of an `assign`) loses its constant mark, so the writer states no
//! second driver for its port. The self-check is [`crate::netlist::NetlistRefinement`]: every
//! load of the input reads the same constant afterwards.
//!
//! A design with a module that several instances share (every such module a block,
//! `design.block`) is done per block, inner blocks first: each block is a copy of its own
//! ([`craft_db::block::BlockCopy`]) and the plain pass runs on the copy, reading only the modules
//! its top reaches. A block keeps its ports, but a port on a constant net may move to the net
//! of a new tie (the write-back allows that one change, `DB0229`), which is what the plain pass
//! does with a port load. The edits of each copy are written back, then the plain pass runs on
//! the design and edits only the modules that no copy covered. One mark of the database takes
//! everything back on an error. The rows of each module are listed once for the run (`Index`:
//! one pass over the instance, net and port columns, one `u32` per live row), and the steps of
//! the pass on a copy (the scan of the constants, the pins, the used names) read only the rows
//! of the modules the copy reaches, so they cost in proportion to the copy. The bound that
//! remains is that of `BlockCopy` (`craft-db`): making a copy and writing it back each read the
//! instance, net and port columns of the design once, so that part grows with blocks times
//! design. The count of tie cells in the design weights each cell by the occurrences of its
//! module under the top (`Index::weight`).

use std::collections::{BTreeMap, BTreeSet};

use craft_api::diag::{Diagnostic, Severity};
use craft_api::fact::Fact;
use craft_api::knob::Knobs as _;
use craft_core::id::{InstId, LibCellId, ModuleId, NetId, PinId, PortId};
use craft_core::names::NameLookup;
use craft_db::block::BlockCopy;
use craft_db::library::Master;
use craft_db::{Db, Design, LibSet, MasterRef};
use craft_kernel::{Env, try_map_costed};
use craft_pass::{CheckKind, IrKind, OutputBy, Pass, PassMeta};

use crate::codes::{
    TIE_CELL_CHOICE, TIE_CELL_EXCLUDED, TIE_CELL_FLAGGED, TIE_CONSTANT_DRIVEN, TIE_NO_CELL,
};
use crate::matchlib::{DontUse, best_tie, tie_cell};
use crate::netlist::NetlistSubject;
use craft_db::{PinRole, PortDirs, is_supply_pin, pin_role, port_dirs, port_dirs_of};

craft_api::knobs! {
    /// Knobs of tie insertion.
    pub struct TieKnobs in "tie" {
        /// Tie cells by name, each with the constants it is used for: `low`, `high` or `both`.
        /// A constant with no entry takes the library cell chosen by function.
        cell: std::collections::BTreeMap<String, String> = std::collections::BTreeMap::new(), one_of("low", "high", "both"), proposed, experimental, semantic;
        /// The most loads one tie cell drives, on top of the library limit
        /// (`max_capacitance` of the tie output pin). 0 sets no extra limit.
        max_fanout: i64 = 0, range(0, 1_000_000), proposed, experimental, semantic;
    }
}

/// What the last run of [`InsertTies`] did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TiesReport {
    /// The tie cells added for constant 0.
    pub ties_low: u32,
    /// The tie cells added for constant 1.
    pub ties_high: u32,
    /// The tie cells that serve both constants (counted in `ties_low` and `ties_high` too).
    pub ties_both: u32,
    /// The loads moved off a constant net.
    pub loads: u32,
    /// The tie cell used for constant 0, if any was added.
    pub cell_low: Option<String>,
    /// The tie cell used for constant 1, if any was added.
    pub cell_high: Option<String>,
    /// The tie cells of the design counted once for each occurrence of the module they are in
    /// (the instances below the top): `ties_low + ties_high - ties_both` count each cell once
    /// (per definition), this counts the cells that the netlist holds. Equal to that number when
    /// no module is shared.
    pub cells_in_design: u32,
}

/// A test-only fault of [`InsertTies`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TieFault {
    /// The loads of constant 1 are tied to the cell output of constant 0.
    WrongValue,
    /// The first load of the first group is left on its constant net and not moved.
    SkipLoad,
}

/// The pass that puts tie cells on the constant nets.
#[derive(Debug, Default)]
pub struct InsertTies {
    /// A fault for the tests of the pass; `None` in every flow.
    pub fault: Option<TieFault>,
    /// What the last run did.
    pub report: TiesReport,
}

impl InsertTies {
    /// The description of the pass.
    pub const META: PassMeta = PassMeta::new(
        "insert_ties",
        "Move the loads of constant nets onto tie cells of the library",
        IrKind::Netlist,
    )
    .with_parts(&[Fact::Netlist], &[Fact::Netlist])
    .with_knobs(&[
        "tie",
        "synth.dont_use",
        "synth.self_check_patterns",
        "run.self_check",
    ])
    .with_codes(&[
        "APP0901", "APP0902", "APP0903", "APP0905", "APP0906", "SYN0303",
    ])
    .with_options(&[
        ("max_fanout", "tie.max_fanout"),
        ("dont_use", "synth.dont_use"),
    ])
    .with_phases(&["plan", "apply"])
    .with_facts(
        &[Fact::Library, Fact::Netlist],
        &[],
        &[
            Fact::Placed,
            Fact::Legal,
            Fact::Parasitics,
            Fact::GlobalRouted,
        ],
    )
    .with_check(CheckKind::Output {
        by: OutputBy::Simulate {
            patterns: "synth.self_check_patterns",
        },
    });
}

/// Emits all diagnostics but the first error, and returns that error, so the runner records
/// it once. Without an error the failure is `what` (an internal fault).
fn first_error(env: &mut Env, diags: Vec<Diagnostic>, what: &str) -> Diagnostic {
    let first = diags.iter().position(|d| d.severity() == Severity::Error);
    let mut failure = None;
    for (i, d) in diags.into_iter().enumerate() {
        if Some(i) == first {
            failure = Some(d);
        } else {
            env.emit(d);
        }
    }
    // Every failing plan holds an error; the fallback is never taken.
    failure.unwrap_or_else(|| {
        Diagnostic::new(
            TIE_NO_CELL,
            format!("{what} failed without an error diagnostic"),
        )
    })
}

impl Pass<NetlistSubject> for InsertTies {
    type Evidence = ();

    fn meta(&self) -> PassMeta {
        Self::META
    }

    fn run(&mut self, subject: &mut NetlistSubject, env: &mut Env) -> Result<(), Diagnostic> {
        env.job.check()?;
        self.report = TiesReport::default();
        let blocks = sc_synth_blocks(&subject.design());
        if blocks.is_empty() {
            self.report = self.ties_on(subject.db_mut(), env, None, false)?;
            return Ok(());
        }
        // One mark for the whole run: the copies, the write-back and the plain pass.
        let db = subject.db_mut();
        let mark = db.mark();
        match self.per_block(db, env, &blocks) {
            Ok(r) => {
                self.report = r;
                db.release_mark(mark).map_err(Diagnostic::from)
            }
            Err(mut e) => {
                if let Err(u) = db.back_to(mark) {
                    e.message = format!(
                        "{} (and the commits of the run could not be taken back: {})",
                        e.message, u
                    );
                }
                Err(e)
            }
        }
    }
}

/// The shared modules when every one is the definition of a block (ascending), else none: a
/// shared module that is no block is left to the plain pass, which refuses it as it did.
fn sc_synth_blocks(d: &Design) -> Vec<ModuleId> {
    let shared = crate::shared_modules(d);
    let blocks: BTreeSet<&str> = d
        .ext::<craft_db::HierRecord>(&craft_db::HIER)
        .map(|rec| craft_db::blocks(rec).collect())
        .unwrap_or_default();
    let is_block = |m: &ModuleId| blocks.contains(d.name(*d.modules.name.get(m.raw())));
    if shared.iter().all(is_block) {
        shared
    } else {
        Vec::new()
    }
}

impl TiesReport {
    /// Adds the report of one part of a design: a block copy, or the rest of the design.
    fn add(&mut self, r: TiesReport) {
        self.ties_low += r.ties_low;
        self.ties_high += r.ties_high;
        self.ties_both += r.ties_both;
        self.loads += r.loads;
        self.cells_in_design = self.cells_in_design.saturating_add(r.cells_in_design);
        if self.cell_low.is_none() {
            self.cell_low = r.cell_low;
        }
        if self.cell_high.is_none() {
            self.cell_high = r.cell_high;
        }
    }
}

/// The live rows of each module and the occurrences of each module under the top, made once for
/// a run on a design with blocks. A copy of a block reads the rows of its own modules through
/// it, so no step of a copy scans a column of the design.
struct Index {
    rows: BTreeMap<u32, ModuleRows>,
    /// Instances of each module under the top, by path (the top is 1). Empty without a top.
    occurrences: BTreeMap<u32, u32>,
    has_top: bool,
}

/// The live rows of one module, ascending.
#[derive(Default)]
struct ModuleRows {
    insts: Vec<u32>,
    nets: Vec<u32>,
    ports: Vec<u32>,
    /// The modules of its instances (a module twice for two instances).
    children: Vec<u32>,
}

impl Index {
    /// One pass over each of the instance, net and port columns.
    fn of(d: &Design) -> Self {
        let mut rows: BTreeMap<u32, ModuleRows> = BTreeMap::new();
        for i in 0..d.insts.len() {
            if *d.insts.alive.get(i) {
                let r = rows.entry(d.insts.parent.get(i).raw()).or_default();
                r.insts.push(i);
                if let MasterRef::Module(c) = *d.insts.master.get(i) {
                    r.children.push(c.raw());
                }
            }
        }
        for n in 0..d.nets.len() {
            if *d.nets.alive.get(n) {
                rows.entry(d.nets.parent.get(n).raw())
                    .or_default()
                    .nets
                    .push(n);
            }
        }
        for p in 0..d.ports.len() {
            if *d.ports.alive.get(p) {
                rows.entry(d.ports.module.get(p).raw())
                    .or_default()
                    .ports
                    .push(p);
            }
        }
        let mut index = Self {
            rows,
            occurrences: BTreeMap::new(),
            has_top: d.top.is_some(),
        };
        if let Some(top) = d.top {
            index.occurrences = index.count_occurrences(top.raw());
        }
        index
    }

    fn children(&self, m: u32) -> &[u32] {
        self.rows.get(&m).map_or(&[], |r| r.children.as_slice())
    }

    /// The modules below `m` (`m` included), ascending.
    fn below(&self, m: u32) -> BTreeSet<u32> {
        let mut seen = BTreeSet::new();
        let mut todo = vec![m];
        while let Some(x) = todo.pop() {
            if seen.insert(x) {
                todo.extend_from_slice(self.children(x));
            }
        }
        seen
    }

    /// The number of instance paths from `top` to each module it reaches: the modules in
    /// topological order (reverse post-order of a walk), each adding its count to its children
    /// once for every instance.
    fn count_occurrences(&self, top: u32) -> BTreeMap<u32, u32> {
        let mut post: Vec<u32> = Vec::new();
        let mut seen = BTreeSet::from([top]);
        let mut stack: Vec<(u32, usize)> = vec![(top, 0)];
        while let Some((m, k)) = stack.pop() {
            if let Some(&c) = self.children(m).get(k) {
                stack.push((m, k + 1));
                if seen.insert(c) {
                    stack.push((c, 0));
                }
            } else {
                post.push(m);
            }
        }
        let mut count: BTreeMap<u32, u32> = BTreeMap::from([(top, 1)]);
        for &m in post.iter().rev() {
            let here = count.get(&m).copied().unwrap_or(0);
            for &c in self.children(m) {
                let e = count.entry(c).or_insert(0);
                *e = e.saturating_add(here);
            }
        }
        count
    }

    /// How many cells of module `m` the netlist holds for one cell of its definition.
    fn weight(&self, m: ModuleId) -> u32 {
        if self.has_top {
            self.occurrences.get(&m.raw()).copied().unwrap_or(0)
        } else {
            1
        }
    }
}

impl InsertTies {
    /// The ties of each block on a copy of it, written back at once, then the plain pass. A
    /// block that holds another is done after it, on a copy made from the design with the inner
    /// block tied: inside the copy of the outer block the inner one has several occurrences,
    /// which the guard of the copy (`DB0021`) leaves no edit in.
    fn per_block(
        &self,
        db: &mut Db,
        env: &mut Env,
        blocks: &[ModuleId],
    ) -> Result<TiesReport, Diagnostic> {
        let mut report = TiesReport::default();
        let index = Index::of(&db.snapshot().design);
        // The modules below a block include the modules below the blocks in it, so an inner
        // block has fewer: ascending by that count is inner first.
        let mut order: Vec<(usize, ModuleId)> = blocks
            .iter()
            .map(|&b| (index.below(b.raw()).len(), b))
            .collect();
        order.sort_unstable();
        // One block at a time: the memory is one copy of a block on top of the design.
        for (_, m) in order {
            env.job.check()?;
            let mut copy = BlockCopy::new(db, m).map_err(Diagnostic::from)?;
            let r = self.ties_on(copy.db_mut(), env, Some(&index), true)?;
            if r.ties_low + r.ties_high > 0 {
                let mut t = db.begin();
                if let Err(e) = copy.write_back(&mut t) {
                    drop(t);
                    return Err(Diagnostic::from(e));
                }
                let _ = t.commit("synth.insert_ties block");
            }
            report.add(r);
        }
        report.add(self.ties_on(db, env, Some(&index), false)?);
        Ok(report)
    }

    /// The plain pass on `db`. With `copy` the database is a block copy: only the modules its
    /// top reaches are read, through `index`. The cells are weighted by `index`.
    fn ties_on(
        &self,
        db: &mut Db,
        env: &mut Env,
        index: Option<&Index>,
        copy: bool,
    ) -> Result<TiesReport, Diagnostic> {
        let knobs = TieKnobs::from_values(&env.knobs)?;
        let dont_use = match DontUse::from_knobs(&env.knobs) {
            Ok(d) => d,
            Err(diags) => return Err(first_error(env, diags, "reading synth.dont_use")),
        };
        let max_fanout = match usize::try_from(knobs.max_fanout) {
            Ok(0) => usize::MAX,
            Ok(n) => n,
            Err(_) => {
                return Err(Diagnostic::new(
                    craft_api::diag::API0004,
                    format!(
                        "knob `tie.max_fanout` expects an integer of at least 0, got {}",
                        knobs.max_fanout
                    ),
                ));
            }
        };
        let design = db.snapshot().design;
        let scope = index.filter(|_| copy);
        let phase = env.live.phase("plan");
        let mut plan = match plan(&design, (&knobs.cell, &dont_use, max_fanout), scope) {
            Ok(plan) => plan,
            Err(diags) => return Err(first_error(env, diags, "inserting tie cells")),
        };
        drop(phase);
        // The notes of the choice are those of the plain pass, once.
        for note in plan.notes.drain(..) {
            if !copy {
                env.emit(note);
            }
        }
        match self.fault {
            Some(TieFault::WrongValue) => {
                for g in &mut plan.groups {
                    for o in &mut g.outs {
                        if o.value
                            && let Some(c) = plan.low
                        {
                            o.pin = c.pin;
                        }
                    }
                }
            }
            Some(TieFault::SkipLoad) => {
                if let Some(o) = plan.groups.first_mut().and_then(|g| g.outs.first_mut()) {
                    o.loads.remove(0);
                }
            }
            None => {}
        }
        let mut report = TiesReport {
            ties_low: plan.count(false),
            ties_high: plan.count(true),
            ties_both: plan.shared(),
            loads: plan.groups.iter().flat_map(|g| &g.outs).fold(0, |n, o| {
                n.saturating_add(u32::try_from(o.loads.len()).unwrap_or(u32::MAX))
            }),
            cell_low: plan.cell_name(&design, false),
            cell_high: plan.cell_name(&design, true),
            cells_in_design: 0,
        };
        report.cells_in_design = plan.groups.iter().fold(0, |n, g| {
            n.saturating_add(index.map_or(1, |x| x.weight(g.module)))
        });
        // Groups exist only when the plan found a library.
        let libs = design.libs.as_deref().filter(|_| !plan.groups.is_empty());
        let Some(libs) = libs else {
            return Ok(report);
        };
        let _phase = env.live.phase("apply");
        let mut t = db.begin();
        if let Err(e) = apply(&mut t, &design, libs, &plan, scope) {
            drop(t);
            return Err(Diagnostic::from(e));
        }
        let _ = t.commit("synth.insert_ties");
        Ok(report)
    }
}

/// A load on a constant net.
#[derive(Clone, Copy)]
enum Load {
    Pin(PinId),
    Port(PortId),
}

/// The loads that one output of a tie cell drives.
struct Out {
    value: bool,
    /// The index of the output pin in the master.
    pin: usize,
    loads: Vec<Load>,
}

/// One tie cell to add: one output for one value, or one output per value when a cell serves
/// both constants of a module.
struct Group {
    module: ModuleId,
    cell: LibCellId,
    outs: Vec<Out>,
}

impl Group {
    fn serves(&self, value: bool) -> bool {
        self.outs.iter().any(|o| o.value == value)
    }
}

/// The tie cell for one value: the cell and the index of its output pin.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Choice {
    /// The library cell.
    pub cell: LibCellId,
    /// The index of its output pin in the master.
    pub pin: usize,
}

struct Plan {
    low: Option<Choice>,
    high: Option<Choice>,
    groups: Vec<Group>,
    /// Notes about the choice, emitted when the plan is used.
    notes: Vec<Diagnostic>,
}

impl Plan {
    fn count(&self, value: bool) -> u32 {
        let n = self.groups.iter().filter(|g| g.serves(value)).count();
        u32::try_from(n).unwrap_or(u32::MAX)
    }

    /// The number of tie cells that serve both constants.
    fn shared(&self) -> u32 {
        let n = self.groups.iter().filter(|g| g.outs.len() > 1).count();
        u32::try_from(n).unwrap_or(u32::MAX)
    }

    fn choice(&self, value: bool) -> Option<Choice> {
        if value { self.high } else { self.low }
    }

    fn cell_name(&self, d: &Design, value: bool) -> Option<String> {
        let libs = d.libs.as_deref()?;
        if self.count(value) == 0 {
            return None;
        }
        Some(libs.master(self.choice(value)?.cell).name.clone())
    }
}

/// The tie cell for `value` among `masters`, chosen by function (`sc_synth::tie_cell` and
/// `best_tie`): usable, smallest area, lowest ID.
///
/// The pass picks its cell with this function; the tests of the rule call it on hand-built
/// libraries.
#[must_use]
pub fn pick_from<'a>(
    masters: impl Iterator<Item = (LibCellId, &'a Master)>,
    value: bool,
    dont_use: &DontUse,
) -> Option<Choice> {
    let ties: Vec<_> = masters
        .filter_map(|(id, m)| tie_cell(id, m, dont_use))
        .collect();
    best_tie(&ties, value).map(|(cell, pin)| Choice { cell, pin })
}

fn pick(libs: &LibSet, value: bool, dont_use: &DontUse) -> Option<Choice> {
    pick_from(
        (0..libs.cell_count()).map(|i| (LibCellId::new(i), libs.master(LibCellId::new(i)))),
        value,
        dont_use,
    )
}

/// The tie cell named by `tie.cell` for `value`.
fn named(libs: &LibSet, name: &str, value: bool) -> Option<Choice> {
    let id = libs.cell(name)?;
    libs.master(id)
        .tie_output(value)
        .map(|pin| Choice { cell: id, pin })
}

fn value_text(value: bool) -> &'static str {
    if value { "1" } else { "0" }
}

/// The input capacitance in fF that a load puts on the tie output. A pin of a module
/// instance and a port have none that the library knows.
fn load_cap(d: &Design, libs: &LibSet, load: Load) -> f64 {
    let Load::Pin(pin) = load else {
        return 0.0;
    };
    let t = &d.pins;
    let MasterRef::LibCell(c) = *d.insts.master.get(t.inst.get(pin.raw()).raw()) else {
        return 0.0;
    };
    let text = d.name(*t.port.get(pin.raw()));
    libs.master(c)
        .pins
        .iter()
        .find(|p| p.name == text)
        .map_or(0.0, |p| p.cap_ff)
}

/// The constant nets of a design and what is on them: `(value, module, load)` in net-ID order
/// (module by module when a scope is given), pins before ports.
type Constants = Vec<(bool, ModuleId, Load)>;

/// The pins of each constant net.
enum NetPins {
    /// The pin table of the whole design, by net row.
    All(craft_db::Csr<PinId>),
    /// The pins of the constant nets of some modules, ascending by pin.
    Some(BTreeMap<u32, Vec<PinId>>),
}

impl NetPins {
    fn row(&self, n: u32) -> &[PinId] {
        match self {
            NetPins::All(c) => c.row(n as usize),
            NetPins::Some(m) => m.get(&n).map_or(&[], Vec::as_slice),
        }
    }
}

/// The loads of the constant nets. A driver on a constant net is an error in `diags`. With a
/// `scope` (an index and the modules to read) only the nets, ports and instances of those
/// modules are read, through the index; otherwise the whole design is.
fn constant_loads(
    d: &Design,
    scope: Option<(&Index, &BTreeSet<u32>)>,
    diags: &mut Vec<Diagnostic>,
) -> Constants {
    let (nets, port_rows): (Vec<u32>, Vec<u32>) = match scope {
        None => (
            (0..d.nets.len()).collect(),
            (0..d.ports.len())
                .filter(|&p| *d.ports.alive.get(p))
                .collect(),
        ),
        Some((index, modules)) => {
            let rows = |f: fn(&ModuleRows) -> &Vec<u32>| {
                modules
                    .iter()
                    .filter_map(|m| index.rows.get(m))
                    .flat_map(|r| f(r).iter().copied())
                    .collect::<Vec<u32>>()
            };
            (rows(|r| &r.nets), rows(|r| &r.ports))
        }
    };
    let mut ports: BTreeMap<u32, Vec<PortId>> = BTreeMap::new();
    for i in port_rows.iter().copied() {
        let id = PortId::new(i);
        if let Some(n) = d.ports.net_of(id).filter(|n| d.nets.is_alive(*n))
            && d.nets.constant_of(n).is_some()
        {
            ports.entry(n.raw()).or_default().push(id);
        }
    }
    let libs = d.libs.as_deref();
    let (pins, dirs): (NetPins, PortDirs) = match scope {
        None => (NetPins::All(d.net_pins()), port_dirs(d)),
        Some((index, modules)) => {
            let mut map: BTreeMap<u32, Vec<PinId>> = BTreeMap::new();
            for &i in modules
                .iter()
                .filter_map(|m| index.rows.get(m))
                .flat_map(|r| &r.insts)
            {
                for pin in d.pins_of(InstId::new(i)) {
                    if let Some(n) = *d.pins.net.get(pin.raw())
                        && d.nets.constant_of(n).is_some()
                    {
                        map.entry(n.raw()).or_default().push(pin);
                    }
                }
            }
            for v in map.values_mut() {
                v.sort_unstable();
            }
            (
                NetPins::Some(map),
                port_dirs_of(d, port_rows.iter().copied()),
            )
        }
    };
    let mut out = Constants::new();
    for n in nets {
        let id = craft_core::id::NetId::new(n);
        let Some(value) = d.nets.constant_of(id).filter(|_| d.nets.is_alive(id)) else {
            continue;
        };
        let module = *d.nets.parent.get(n);
        let net_name = d.net_name(n);
        // The constant drives the net: a bidirectional terminal never does (`drives(true)`). A
        // supply pin of a master is neither a driver nor a load: it is left on the net.
        for &p in pins.row(n) {
            if is_supply_pin(d, libs, p) {
                continue;
            }
            if pin_role(d, libs, &dirs, p).drives(true) {
                diags.push(Diagnostic::new(
                    TIE_CONSTANT_DRIVEN,
                    format!(
                        "net `{net_name}` is constant {} and pin `{}` of instance `{}` drives it",
                        value_text(value),
                        d.name(*d.pins.port.get(p.raw())),
                        d.inst_name(d.pins.inst.get(p.raw()).raw()),
                    ),
                ));
            } else {
                out.push((value, module, Load::Pin(p)));
            }
        }
        for &port in ports.get(&n).map_or(&[][..], Vec::as_slice) {
            let pname = d.name(*d.ports.name.get(port.raw()));
            if PinRole::of_top_port(*d.ports.dir.get(port.raw())).drives(true) {
                diags.push(Diagnostic::new(
                    TIE_CONSTANT_DRIVEN,
                    format!(
                        "net `{net_name}` is constant {} and input port `{pname}` drives it",
                        value_text(value),
                    ),
                ));
            } else {
                out.push((value, module, Load::Port(port)));
            }
        }
    }
    out
}

/// The cell names that `tie.cell` gives to constant 0 and constant 1.
fn named_cells(cells: &BTreeMap<String, String>, value: bool) -> Vec<&str> {
    let which: &[&str] = if value {
        &["high", "both"]
    } else {
        &["low", "both"]
    };
    cells
        .iter()
        .filter(|(_, w)| which.contains(&w.as_str()))
        .map(|(n, _)| n.as_str())
        .collect()
}

/// Checks every entry of `tie.cell`, also those for constants the design does not use: the
/// cell exists, gives each constant it claims, no pattern of `synth.dont_use` excludes it, and
/// no constant has two cells. A cell the library flags `dont_use` is used as named, with a
/// note: an explicit choice wins over the flag.
fn check_cells(
    libs: Option<&LibSet>,
    cells: &BTreeMap<String, String>,
    dont_use: &DontUse,
    diags: &mut Vec<Diagnostic>,
    notes: &mut Vec<Diagnostic>,
) {
    for (name, which) in cells {
        if let Some(m) = libs.and_then(|l| l.cell(name).map(|id| l.master(id))) {
            if dont_use.matches(name) {
                diags.push(Diagnostic::new(
                    TIE_CELL_EXCLUDED,
                    format!(
                        "cell `{name}` is named in `tie.cell` and excluded by a pattern of \
                         `synth.dont_use`; remove one of the two"
                    ),
                ));
                continue;
            }
            if m.dont_use {
                notes.push(Diagnostic::new(
                    TIE_CELL_FLAGGED,
                    format!(
                        "cell `{name}` of `tie.cell` has its Liberty `dont_use` flag set; it is \
                         used as named"
                    ),
                ));
            }
        }
        let claimed: &[bool] = match which.as_str() {
            "low" => &[false],
            "high" => &[true],
            _ => &[false, true],
        };
        for &value in claimed {
            if libs.is_none_or(|l| named(l, name, value).is_none()) {
                diags.push(Diagnostic::new(
                    TIE_CELL_CHOICE,
                    format!(
                        "cell `{name}` of `tie.cell` is not a library cell with no signal \
                         input and a constant {} output",
                        value_text(value)
                    ),
                ));
            }
        }
    }
    for value in [false, true] {
        let names = named_cells(cells, value);
        if names.len() > 1 {
            diags.push(Diagnostic::new(
                TIE_CELL_CHOICE,
                format!(
                    "`tie.cell` gives constant {} to more than one cell: {}",
                    value_text(value),
                    names.join(", ")
                ),
            ));
        }
    }
}

/// The tie cell for `value`, from `tie.cell` or by function. Problems go to `diags`.
fn choose(
    libs: Option<&LibSet>,
    cells: &BTreeMap<String, String>,
    dont_use: &DontUse,
    value: bool,
    diags: &mut Vec<Diagnostic>,
) -> Option<Choice> {
    let v = value_text(value);
    let Some(libs) = libs else {
        diags.push(Diagnostic::new(
            TIE_NO_CELL,
            format!("no library is loaded, so there is no tie cell for constant {v}"),
        ));
        return None;
    };
    match named_cells(cells, value).as_slice() {
        [] => {
            let c = pick(libs, value, dont_use);
            if c.is_none() {
                diags.push(Diagnostic::new(
                    TIE_NO_CELL,
                    format!(
                        "the library has no tie cell for constant {v}; a tie cell needs a \
                         Liberty output function that is constant, and a LEF class alone is \
                         not enough"
                    ),
                ));
            }
            c
        }
        [name] => {
            let c = named(libs, name, value);
            if c.is_none() {
                diags.push(Diagnostic::new(
                    TIE_CELL_CHOICE,
                    format!(
                        "cell `{name}` of `tie.cell` is not a library cell with no signal \
                         input and a constant {v} output"
                    ),
                ));
            }
            c
        }
        names => {
            diags.push(Diagnostic::new(
                TIE_CELL_CHOICE,
                format!(
                    "`tie.cell` gives constant {v} to more than one cell: {}",
                    names.join(", ")
                ),
            ));
            None
        }
    }
}

/// Cuts the loads of one constant value of one module into groups: a new group starts when the
/// load capacitances would pass `limit_ff` or the group would pass `max_fanout` loads. A load
/// that is over the limit alone gets a group of its own.
fn split(
    d: &Design,
    libs: &LibSet,
    loads: &[Load],
    limit_ff: Option<f64>,
    max_fanout: usize,
) -> Vec<Vec<Load>> {
    let mut groups: Vec<Vec<Load>> = Vec::new();
    let mut sum = 0.0;
    for &load in loads {
        let cap = load_cap(d, libs, load);
        let full = groups
            .last()
            .is_none_or(|g| g.len() >= max_fanout || limit_ff.is_some_and(|max| sum + cap > max));
        if full {
            groups.push(Vec::new());
            sum = 0.0;
        }
        if let Some(g) = groups.last_mut() {
            g.push(load);
        }
        sum += cap;
    }
    groups
}

impl Plan {
    /// Adds the groups of one module: `loads` by value (0 first). One cell serves both
    /// constants when the choices for 0 and 1 are the same cell; the k-th groups of the two
    /// values then share an instance.
    fn add_module(
        &mut self,
        d: &Design,
        libs: &LibSet,
        module: ModuleId,
        loads: &[Vec<Load>; 2],
        max_fanout: usize,
    ) {
        let plan = self;
        let shared = match (plan.low, plan.high) {
            (Some(l), Some(h)) if l.cell == h.cell => Some((l, h)),
            _ => None,
        };
        let mut chunks: [Vec<Vec<Load>>; 2] = [Vec::new(), Vec::new()];
        for value in [false, true] {
            let Some(choice) = plan.choice(value) else {
                continue;
            };
            let limit = libs.master(choice.cell).pins[choice.pin].max_cap_ff;
            let v = usize::from(value);
            chunks[v] = split(d, libs, &loads[v], limit, max_fanout);
        }
        let [low, high] = chunks;
        let (mut low, mut high) = (low.into_iter(), high.into_iter());
        let mut rest: Vec<(bool, Vec<Load>)> = Vec::new();
        loop {
            match (low.next(), high.next()) {
                (Some(l), Some(h)) => {
                    if let Some((lc, hc)) = shared {
                        plan.groups.push(Group {
                            module,
                            cell: lc.cell,
                            outs: vec![
                                Out {
                                    value: false,
                                    pin: lc.pin,
                                    loads: l,
                                },
                                Out {
                                    value: true,
                                    pin: hc.pin,
                                    loads: h,
                                },
                            ],
                        });
                    } else {
                        rest.push((false, l));
                        rest.push((true, h));
                    }
                }
                (l, h) => {
                    rest.extend(l.map(|l| (false, l)));
                    rest.extend(h.map(|h| (true, h)));
                    rest.extend(low.by_ref().map(|l| (false, l)));
                    rest.extend(high.by_ref().map(|h| (true, h)));
                    break;
                }
            }
        }
        // Unpaired loads, constant 0 first.
        rest.sort_by_key(|(v, _)| *v);
        for (value, chunk) in rest {
            let Some(c) = plan.choice(value) else {
                continue;
            };
            plan.groups.push(Group {
                module,
                cell: c.cell,
                outs: vec![Out {
                    value,
                    pin: c.pin,
                    loads: chunk,
                }],
            });
        }
    }
}

/// The loads of one module, by value.
type ByValue = [Vec<Load>; 2];

/// Checks everything and lists the groups to make. Nothing changes the design. With a `scope`
/// only the modules the top reaches are read, through the index.
fn plan(
    d: &Design,
    (cells, dont_use, max_fanout): (&BTreeMap<String, String>, &DontUse, usize),
    scope: Option<&Index>,
) -> Result<Plan, Vec<Diagnostic>> {
    let mut diags = Vec::new();
    let reach = scope.map(|x| (x, d.top.map_or_else(BTreeSet::new, |t| x.below(t.raw()))));
    let loads = constant_loads(d, reach.as_ref().map(|(x, m)| (*x, m)), &mut diags);
    let libs = d.libs.as_deref();
    let mut notes = Vec::new();
    check_cells(libs, cells, dont_use, &mut diags, &mut notes);
    if !diags.is_empty() {
        diags.extend(notes);
        return Err(diags);
    }
    let mut plan = Plan {
        low: None,
        high: None,
        groups: Vec::new(),
        notes,
    };
    for value in [false, true] {
        if !loads.iter().any(|(v, _, _)| *v == value) {
            continue;
        }
        let found = choose(libs, cells, dont_use, value, &mut diags);
        if value {
            plan.high = found;
        } else {
            plan.low = found;
        }
    }
    if !diags.is_empty() {
        diags.append(&mut plan.notes);
        return Err(diags);
    }
    let Some(libs) = libs else {
        return Ok(plan);
    };
    let mut by_module: BTreeMap<u32, ByValue> = BTreeMap::new();
    for (value, module, load) in loads {
        by_module.entry(module.raw()).or_default()[usize::from(value)].push(load);
    }
    // One task per module; the groups are put together in module order, so the plan does not
    // depend on the thread count. Memory: the groups of the largest module for each thread.
    let work: Vec<(u32, ByValue)> = by_module.into_iter().collect();
    let (low, high) = (plan.low, plan.high);
    let per_module = try_map_costed(
        &work,
        |(_, l)| (l[0].len() + l[1].len()) as u64,
        |_, (module, loads)| {
            let mut scratch = Plan {
                low,
                high,
                groups: Vec::new(),
                notes: Vec::new(),
            };
            scratch.add_module(d, libs, ModuleId::new(*module), loads, max_fanout);
            Ok(scratch.groups)
        },
    )
    .map_err(|e| vec![e])?;
    plan.groups = per_module.into_iter().flatten().collect();
    Ok(plan)
}

/// The instance and net names of each module of `modules`. With an index the rows of those
/// modules are read; without one, one pass over each table, so the cost does not grow with the
/// number of modules times the design.
fn used_names(
    d: &Design,
    modules: &BTreeSet<u32>,
    index: Option<&Index>,
) -> BTreeMap<u32, BTreeSet<String>> {
    let mut out: BTreeMap<u32, BTreeSet<String>> =
        modules.iter().map(|&m| (m, BTreeSet::new())).collect();
    if let Some(index) = index {
        for (m, names) in &mut out {
            let Some(rows) = index.rows.get(m) else {
                continue;
            };
            names.extend(rows.insts.iter().map(|&i| d.inst_name(i).into_owned()));
            names.extend(rows.nets.iter().map(|&n| d.net_name(n).into_owned()));
        }
        return out;
    }
    for i in 0..d.insts.len() {
        if *d.insts.alive.get(i)
            && let Some(names) = out.get_mut(&d.insts.parent.get(i).raw())
        {
            names.insert(d.inst_name(i).into_owned());
        }
    }
    for i in 0..d.nets.len() {
        if *d.nets.alive.get(i)
            && let Some(names) = out.get_mut(&d.nets.parent.get(i).raw())
        {
            names.insert(d.net_name(i).into_owned());
        }
    }
    out
}

/// Whether `name` is the name of a shared constant net of a module (`Txn::add_const_net`).
fn is_const_name(name: &str) -> bool {
    name == "<const0>" || name == "<const1>"
}

fn apply(
    t: &mut craft_db::Txn<'_>,
    d: &Design,
    libs: &LibSet,
    plan: &Plan,
    scope: Option<&Index>,
) -> Result<(), craft_db::DbError> {
    let modules: BTreeSet<u32> = plan.groups.iter().map(|g| g.module.raw()).collect();
    let mut used = used_names(d, &modules, scope);
    let mut counters: BTreeMap<(u32, &str), u32> = BTreeMap::new();
    let mut emptied: BTreeSet<NetId> = BTreeSet::new();
    for g in &plan.groups {
        let names = used.entry(g.module.raw()).or_default();
        let stem = match g.outs.as_slice() {
            [o] if o.value => "tie_hi",
            [_] => "tie_lo",
            _ => "tie_both",
        };
        // In a flat design with a record the cell and its nets sit in the common parent scope of
        // its loads (a port is at the top). A cell with no load stays in the top scope, as the
        // cells of the scan chains do.
        let scope = craft_db::common_scope(
            d,
            g.outs.iter().flat_map(|o| &o.loads).map(|l| match *l {
                Load::Pin(p) => *d.insts.scope.get(d.pins.inst.get(p.raw()).raw()),
                Load::Port(_) => craft_core::id::ScopeId::ROOT,
            }),
        );
        let above = d.scopes.path_of(scope).map_or("", |p| d.name(p));
        let k = counters.entry((g.module.raw(), stem)).or_insert(0);
        let (inst_name, net_names) = loop {
            let inst_name = format!("{stem}_{k}");
            let net_names: Vec<String> = g
                .outs
                .iter()
                .map(|o| match (g.outs.len(), o.value) {
                    (1, _) => format!("{inst_name}_net"),
                    (_, true) => format!("{inst_name}_hi_net"),
                    (_, false) => format!("{inst_name}_lo_net"),
                })
                .collect();
            *k += 1;
            let flat = |n: &str| craft_core::hier_name::object(above, n);
            if !names.contains(&flat(&inst_name))
                && !net_names.iter().any(|n| names.contains(&flat(n)))
            {
                break (inst_name, net_names);
            }
        };
        names.insert(craft_core::hier_name::object(above, &inst_name));
        names.extend(
            net_names
                .iter()
                .map(|n| craft_core::hier_name::object(above, n)),
        );
        let inst = t.add_inst(scope, &inst_name, g.module, MasterRef::LibCell(g.cell))?;
        for (o, net_name) in g.outs.iter().zip(&net_names) {
            let pin_name = libs.master(g.cell).pins[o.pin].name.clone();
            let tie_pin = t.add_pin(inst, &pin_name)?;
            let net = t.add_net(scope, net_name, g.module)?;
            t.connect(tie_pin, Some(net))?;
            for load in &o.loads {
                match *load {
                    Load::Pin(p) => {
                        emptied.extend(*d.pins.net.get(p.raw()));
                        t.connect(p, Some(net))?;
                    }
                    Load::Port(p) => {
                        emptied.extend(d.ports.net_of(p));
                        t.connect_port(p, Some(net))?;
                    }
                }
            }
        }
    }
    // Every load of a constant net is in the plan, so these nets are empty now. The shared
    // `<const0>` and `<const1>` nets keep their mark; the net of an `assign` loses it, or the
    // writer would state it as a second driver of its port.
    for n in emptied {
        if !is_const_name(&d.net_name(n)) {
            t.set_net_constant(n, None)?;
        }
    }
    Ok(())
}
