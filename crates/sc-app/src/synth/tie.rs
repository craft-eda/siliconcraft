//! `synth.insert_ties`: tie cells for constant nets.
//!
//! A constant net (`<const0>`, `<const1>`, or a net marked by an `assign`) has no form in DEF
//! or Bookshelf. This command moves the loads of such nets onto tie cells of the loaded
//! library: one tie cell per constant value per module (one cell for both values when the
//! chosen cell has an output for each), split where the library's `max_capacitance` of the tie
//! output pin (or `tie.max_fanout`) demands it.

use std::collections::{BTreeMap, BTreeSet};

use sc_api::command::{Command, CommandKind, CommandMeta, Example, Stability};
use sc_api::diag::Diagnostic;
use sc_api::fact::Fact;
use sc_api::knob::Knobs;
use sc_core::id::{LibCellId, ModuleId, NetId, PinId, PortId};
use sc_core::names::NameLookup;
use sc_db::library::{Master, PinDirection};
use sc_db::{Design, LibSet, MasterRef, PlaceStatus, PortDir};
use sc_kernel::Ctx;
use sc_synth::{DontUse, best_tie, tie_cell, tie_output};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::stats::{NetlistStats, netlist_stats};
use crate::builtin::fail;
use crate::codes::{
    TIE_CELL_CHOICE, TIE_CELL_EXCLUDED, TIE_CELL_FLAGGED, TIE_CONSTANT_DRIVEN, TIE_NO_CELL,
    TIE_UNPLACED,
};

sc_api::knobs! {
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

pub(super) fn add(reg: &mut dyn sc_api::command::Registry<sc_kernel::Ctx>) {
    sc_api::command::Registry::add_knobs(reg, TieKnobs::defs());
    reg.add(Box::new(InsertTiesCmd));
}

/// The parameters of `synth.insert_ties`: none. The knobs `tie.cell` and `tie.max_fanout`
/// steer it.
#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct InsertTiesParams {}

/// The output of `synth.insert_ties`.
#[derive(Debug, Serialize, JsonSchema)]
pub struct TiesInserted {
    /// The number of tie cells added for constant 0.
    pub ties_low: u32,
    /// The number of tie cells added for constant 1.
    pub ties_high: u32,
    /// The number of tie cells that serve both constants (counted in `ties_low` and
    /// `ties_high` too).
    pub ties_both: u32,
    /// The number of loads (instance pins and module ports) moved off a constant net.
    pub loads: u32,
    /// The tie cell used for constant 0, if any was added.
    pub cell_low: Option<String>,
    /// The tie cell used for constant 1, if any was added.
    pub cell_high: Option<String>,
    /// The statistics of the netlist after the command: `netlist.*` counts every module instance, a module instantiated `n` times counts `n` times; `netlist.ports` are the ports of the top module and `netlist.instance_pins` leave out power and ground pins. Absent when no library is loaded.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub netlist: Option<NetlistStats>,
}

pub(crate) struct InsertTiesCmd;

impl Command<Ctx> for InsertTiesCmd {
    type Params = InsertTiesParams;
    type Output = TiesInserted;

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "synth.insert_ties",
            "Replace constant nets with tie cells",
            CommandKind::Mutation,
            Stability::Experimental,
            &["tie", "synth.dont_use"],
            &[],
        )
        .with_description(
            "Moves the loads of each constant net onto the output of a tie cell of the loaded library. The cell is chosen by function: a usable cell with no signal input and an output that is constant 0 or constant 1, the smallest area first. A cell is usable when its Liberty `dont_use` flag is off and no pattern of `synth.dont_use` matches its name. The knob `tie.cell` names cells instead; a named cell wins over the Liberty `dont_use` flag (a note), but a cell excluded by a pattern of `synth.dont_use` and named is an error.\n\n\
            Each constant value of each module gets one tie cell. One cell serves both values of a module when the chosen cell gives both from two outputs. A new cell starts where the sum of the load pin capacitances would pass `max_capacitance` of the tie output, or where `tie.max_fanout` loads are reached.\n\n\
            New cells are unplaced. Names are `tie_lo_<k>` and `tie_hi_<k>` per module, and `tie_both_<k>` for a cell that serves both values, with the nets `tie_both_<k>_lo_net` and `tie_both_<k>_hi_net`. A constant net with a driver is an error, and so is a missing tie cell. Running it again changes nothing. The statistics in the output count every module instance, and `logic_depth` is the largest depth of one module: paths that cross a module boundary are not followed.",
        )
        .with_examples(const { &[
            Example::flow(
                "Tie a constant input",
                r#"[[step]]
path = "load"
command = "lib.load"
params = { corner = "tt", sclib = ["out/help/hd.sclib"] }

[[step]]
path = "netlist"
command = "io.read_verilog"
params = { files = ["crates/sc-app/help/data/consts.v"] }

[[step]]
path = "ties"
command = "synth.insert_ties"
"#,
            ),
        ]})
        .with_see_also(&["io.read_verilog", "place.global"])
        .with_diagnostics(&["APP0901", "APP0902", "APP0903", "APP0904", "APP0905", "APP0906", "SYN0303"])
        .with_undoable(true)
        .with_facts(
            &[Fact::Library, Fact::Netlist],
            &[],
            &[Fact::Placed, Fact::Legal, Fact::Parasitics, Fact::GlobalRouted],
        )
    }

    fn run(&self, ctx: &mut Ctx, _: InsertTiesParams) -> Result<TiesInserted, Diagnostic> {
        let knobs = TieKnobs::from_values(&ctx.env.knobs)?;
        let dont_use = match DontUse::from_knobs(&ctx.env.knobs) {
            Ok(d) => d,
            Err(diags) => return Err(fail(ctx, diags, "reading synth.dont_use")),
        };
        let max_fanout = match usize::try_from(knobs.max_fanout) {
            Ok(n) if n > 0 => n,
            _ => usize::MAX,
        };
        let snap = ctx.db.snapshot();
        let design = &snap.design;
        let mut plan = match plan(design, &knobs.cell, &dont_use, max_fanout) {
            Ok(plan) => plan,
            Err(diags) => return Err(fail(ctx, diags, "inserting tie cells")),
        };
        for note in plan.notes.drain(..) {
            ctx.env.emit(note);
        }
        let mut out = TiesInserted {
            ties_low: plan.count(false),
            ties_high: plan.count(true),
            ties_both: plan.shared(),
            loads: plan.groups.iter().flat_map(|g| &g.outs).fold(0, |n, o| {
                n.saturating_add(u32::try_from(o.loads.len()).unwrap_or(u32::MAX))
            }),
            cell_low: plan.cell_name(design, false),
            cell_high: plan.cell_name(design, true),
            netlist: None,
        };
        // Groups exist only when the plan found a library.
        let libs = design.libs.as_deref().filter(|_| !plan.groups.is_empty());
        let Some(libs) = libs else {
            out.netlist = netlist_stats(&ctx.db);
            return Ok(out);
        };
        let mut t = ctx.db.begin();
        if let Err(e) = apply(&mut t, design, libs, &plan) {
            drop(t);
            return Err(Diagnostic::from(e));
        }
        let _ = t.commit("synth.insert_ties");
        out.netlist = netlist_stats(&ctx.db);
        let placed = (0..design.insts.len()).any(|i| {
            *design.insts.alive.get(i) && *design.insts.status.get(i) != PlaceStatus::Unplaced
        });
        if placed {
            ctx.env.emit(Diagnostic::new(
                TIE_UNPLACED,
                format!(
                    "{} tie cells are unplaced in a placed design",
                    out.ties_low + out.ties_high - out.ties_both
                ),
            ));
        }
        Ok(out)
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
#[derive(Clone, Copy)]
struct Choice {
    cell: LibCellId,
    pin: usize,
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
fn pick_from<'a>(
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
    tie_output(libs.master(id), value).map(|pin| Choice { cell: id, pin })
}

fn value_text(value: bool) -> &'static str {
    if value { "1" } else { "0" }
}

/// The ports of the design by `(module, name, bit)`.
type PortDirs = BTreeMap<(u32, u32, Option<i32>), PortDir>;

fn port_dirs(d: &Design) -> PortDirs {
    let t = &d.ports;
    (0..t.len())
        .filter(|&i| *t.alive.get(i))
        .map(|i| {
            let id = PortId::new(i);
            (
                (t.module.get(i).raw(), t.name.get(i).raw(), t.bit_of(id)),
                *t.dir.get(i),
            )
        })
        .collect()
}

/// Whether the pin drives its net (it is an output of its master).
fn drives(d: &Design, libs: &LibSet, dirs: &PortDirs, pin: PinId) -> bool {
    let t = &d.pins;
    let name = *t.port.get(pin.raw());
    match *d.insts.master.get(t.inst.get(pin.raw()).raw()) {
        MasterRef::LibCell(c) => {
            let text = d.name(name);
            libs.master(c)
                .pins
                .iter()
                .any(|p| p.name == text && p.direction == PinDirection::Output)
        }
        MasterRef::Module(m) => {
            dirs.get(&(m.raw(), name.raw(), t.bit_of(pin))) == Some(&PortDir::Output)
        }
    }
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

/// The loads of the constant nets: `(value, module, load)` in net-ID order, pins before ports.
/// A driver on a constant net is an error in `diags`.
fn constant_loads(d: &Design, diags: &mut Vec<Diagnostic>) -> Vec<(bool, ModuleId, Load)> {
    let pins = d.net_pins();
    let mut ports: BTreeMap<u32, Vec<PortId>> = BTreeMap::new();
    for i in 0..d.ports.len() {
        let id = PortId::new(i);
        if !*d.ports.alive.get(i) {
            continue;
        }
        if let Some(n) = d.ports.net_of(id).filter(|n| d.nets.is_alive(*n))
            && d.nets.constant_of(n).is_some()
        {
            ports.entry(n.raw()).or_default().push(id);
        }
    }
    let libs = d.libs.as_deref();
    let dirs = port_dirs(d);
    let mut loads = Vec::new();
    for n in 0..d.nets.len() {
        let id = NetId::new(n);
        let Some(value) = d.nets.constant_of(id).filter(|_| d.nets.is_alive(id)) else {
            continue;
        };
        let module = *d.nets.parent.get(n);
        let net_name = d.name(*d.nets.name.get(n));
        for &p in pins.row(n as usize) {
            if libs.is_some_and(|l| drives(d, l, &dirs, p)) {
                diags.push(Diagnostic::new(
                    TIE_CONSTANT_DRIVEN,
                    format!(
                        "net `{net_name}` is constant {} and pin `{}` of instance `{}` drives it",
                        value_text(value),
                        d.name(*d.pins.port.get(p.raw())),
                        d.name(*d.insts.name.get(d.pins.inst.get(p.raw()).raw())),
                    ),
                ));
            } else {
                loads.push((value, module, Load::Pin(p)));
            }
        }
        for &port in ports.get(&n).map_or(&[][..], Vec::as_slice) {
            let pname = d.name(*d.ports.name.get(port.raw()));
            if *d.ports.dir.get(port.raw()) == PortDir::Input {
                diags.push(Diagnostic::new(
                    TIE_CONSTANT_DRIVEN,
                    format!(
                        "net `{net_name}` is constant {} and input port `{pname}` drives it",
                        value_text(value),
                    ),
                ));
            } else {
                loads.push((value, module, Load::Port(port)));
            }
        }
    }
    loads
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
            chunks[usize::from(value)] =
                split(d, libs, &loads[usize::from(value)], limit, max_fanout);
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

/// Checks everything and lists the groups to make. Nothing changes the design.
fn plan(
    d: &Design,
    cells: &BTreeMap<String, String>,
    dont_use: &DontUse,
    max_fanout: usize,
) -> Result<Plan, Vec<Diagnostic>> {
    let mut diags = Vec::new();
    let loads = constant_loads(d, &mut diags);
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
    let mut by_module: BTreeMap<u32, [Vec<Load>; 2]> = BTreeMap::new();
    for (value, module, load) in loads {
        by_module.entry(module.raw()).or_default()[usize::from(value)].push(load);
    }
    for (module, loads) in by_module {
        plan.add_module(d, libs, ModuleId::new(module), &loads, max_fanout);
    }
    Ok(plan)
}

/// The instance and net names of each module of `modules`, in one pass over each table, so
/// the cost does not grow with the number of modules times the design (a uniquified design has
/// a copy per instance).
pub(crate) fn used_names(d: &Design, modules: &BTreeSet<u32>) -> BTreeMap<u32, BTreeSet<String>> {
    let mut out: BTreeMap<u32, BTreeSet<String>> =
        modules.iter().map(|&m| (m, BTreeSet::new())).collect();
    for i in 0..d.insts.len() {
        if *d.insts.alive.get(i)
            && let Some(names) = out.get_mut(&d.insts.parent.get(i).raw())
        {
            names.insert(d.name(*d.insts.name.get(i)).to_owned());
        }
    }
    for i in 0..d.nets.len() {
        if *d.nets.alive.get(i)
            && let Some(names) = out.get_mut(&d.nets.parent.get(i).raw())
        {
            names.insert(d.name(*d.nets.name.get(i)).to_owned());
        }
    }
    out
}

fn apply(
    t: &mut sc_db::Txn<'_>,
    d: &Design,
    libs: &LibSet,
    plan: &Plan,
) -> Result<(), sc_db::DbError> {
    let modules: BTreeSet<u32> = plan.groups.iter().map(|g| g.module.raw()).collect();
    let mut used = used_names(d, &modules);
    let mut counters: BTreeMap<(u32, &str), u32> = BTreeMap::new();
    for g in &plan.groups {
        let names = used.entry(g.module.raw()).or_default();
        let stem = match g.outs.as_slice() {
            [o] if o.value => "tie_hi",
            [_] => "tie_lo",
            _ => "tie_both",
        };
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
            if !names.contains(&inst_name) && !net_names.iter().any(|n| names.contains(n)) {
                break (inst_name, net_names);
            }
        };
        names.insert(inst_name.clone());
        names.extend(net_names.iter().cloned());
        let inst = t.add_inst(&inst_name, g.module, MasterRef::LibCell(g.cell))?;
        for (o, net_name) in g.outs.iter().zip(&net_names) {
            let pin_name = libs.master(g.cell).pins[o.pin].name.clone();
            let tie_pin = t.add_pin(inst, &pin_name)?;
            let net = t.add_net(net_name, g.module)?;
            t.connect(tie_pin, Some(net))?;
            for load in &o.loads {
                match *load {
                    Load::Pin(p) => t.connect(p, Some(net))?,
                    Load::Port(p) => t.connect_port(p, Some(net))?,
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod built;
#[cfg(test)]
mod tests;
