//! What `remove_buffers` with `scope = "all"` keeps besides the netlist rules: the nets of
//! the clock network and the objects the stored constraints name ([`crate::remove::Guard`]).
//!
//! The clock nets come from the clock network timer (`sc_timing::ctx::clock_network_timer`: the build of
//! the timer and its clock pre-pass, no data pass), the one place that finds the clock network
//! without a full timer. A net is a clock net when a pin on it is a member of the network.
//!
//! The named objects come from the same timer: `ClockNetworkTimer::named_objects` resolves every
//! object argument of every stored command with the resolver of the timer, so `-hierarchical`,
//! `-of_objects`, `-filter`, a query with no pattern and hierarchy pins follow the rules of the
//! timing. A query it cannot resolve refuses the scope (`OPT0116`). Each buffer, pin or net found
//! is recorded with the command and its line. Commands that name ports only (I/O delays, driving
//! cells, input transitions) cannot name a removable buffer, because a net with a port stays.
//! The nets of the output ports of the top are found as well, for the repairs that move a port.
//! `set_dont_touch` is not read here: the marks of the timer (`sc_timing::ctx::dont_touch_marks`) keep
//! those trees, as in every other move.
//!
//! Memory: the candidate buffers (their flat names), the objects the commands name and the
//! newline table of each constraint file that a note names.

use std::collections::BTreeMap;

use crate::codes::QUERY_UNSUPPORTED;
use crate::remove::{Guard, Named};
use craft_api::diag::Diagnostic;
use craft_core::id::{InstId, NetId};
use craft_db::constraints::SrcSpan;
use craft_db::{LibSet, Snapshot};
use craft_kernel::Cx;
use sc_timing::source::{ObjRef, SrcPin, TimingSource};

/// The place of a command: the file and the line, with one newline table per file.
struct Lines<'a> {
    files: &'a [String],
    tables: BTreeMap<u32, Option<Vec<usize>>>,
}

impl<'a> Lines<'a> {
    fn new(files: &'a [String]) -> Self {
        Lines {
            files,
            tables: BTreeMap::new(),
        }
    }

    /// The file and line of a command, or its byte offset when the file cannot be read.
    fn place(&mut self, file: u32, at: SrcSpan) -> String {
        let name = self.files.get(file as usize).cloned().unwrap_or_default();
        let table = self.tables.entry(file).or_insert_with(|| {
            std::fs::read(&name).ok().map(|b| {
                b.iter()
                    .enumerate()
                    .filter(|&(_, &x)| x == b'\n')
                    .map(|(i, _)| i)
                    .collect()
            })
        });
        match table {
            Some(nl) => {
                let line = nl.partition_point(|&i| i < at.start as usize) + 1;
                format!("{name}, line {line}")
            }
            None => format!("{name}, byte {}", at.start),
        }
    }
}

/// The guard for the candidate buffers `set` of `snap`.
///
/// # Errors
/// The errors of the timer; `OPT0116` for a query it cannot resolve.
pub fn guard(
    cx: &mut Cx<'_>,
    snap: &Snapshot,
    libs: &LibSet,
    set: &[InstId],
) -> Result<Guard, Diagnostic> {
    let d = &snap.design;
    let mut g = Guard::default();
    // The clock nets: the net of every pin of a candidate that is a member of the network.
    let t = sc_timing::ctx::clock_network_timer_in(cx, None).map_err(|e| {
        // The timer reads the constraints first: a query it cannot resolve leaves open which
        // buffers the constraints name. Errors of the clock network pass through.
        const QUERY_CODES: [&str; 6] = [
            "TIM0201", "TIM0202", "TIM0204", "TIM0216", "TIM0217", "TIM0107",
        ];
        if QUERY_CODES.contains(&e.code().as_str()) {
            Diagnostic::new(
                QUERY_UNSUPPORTED,
                format!(
                    "a constraint query cannot be resolved by the timer ({}: {}); the removal \
                     of every buffer cannot tell which buffers the constraints name",
                    e.code().as_str(),
                    e.message
                ),
            )
        } else {
            e
        }
    })?;
    for &i in set {
        for p in d.pins_of(i) {
            let on = t.pin_vertex(p).is_some_and(|v| t.clock_net().is_member(v));
            if let (true, Some(n)) = (on, *d.pins.net.get(p.raw())) {
                g.clock_nets.insert(n);
            }
        }
    }
    if d.constraints.cmds.is_empty() {
        return Ok(g);
    }
    let mut lines = Lines::new(&d.constraints.files);
    let named = t.named_objects(snap).map_err(|u| {
        Diagnostic::new(
            QUERY_UNSUPPORTED,
            format!(
                "`{}` ({}) has a query that the resolver of the timer cannot answer: {}; the \
                 removal of every buffer cannot tell which buffers it names",
                u.command,
                lines.place(u.file, u.at),
                u.message
            ),
        )
    })?;
    drop(t);
    let cands = Cands {
        snap,
        libs,
        set,
        inputs: false,
    };
    name_objects(&mut g, &cands, &cx.env.job, named, &mut lines)?;
    Ok(g)
}

/// [`guard`] read from `timer`, a timer of `snap` that the caller already has (its clock
/// network and its resolver are those of the clock network timer), so no second timer is
/// built and no note of a build is raised again. With `inputs` the nets on the input pins of
/// the candidates are looked up as well ([`Guard::named_nets`] then holds them too): a caller
/// that joins the loads of a buffer to its input net asks whether a constraint names that net.
///
/// # Errors
/// `OPT0116` for a query the resolver cannot answer; an error of the source.
pub fn guard_on(
    timer: &sc_timing::Timer,
    job: &craft_kernel::Job,
    snap: &Snapshot,
    libs: &LibSet,
    set: &[InstId],
    inputs: bool,
) -> Result<Guard, Diagnostic> {
    let d = &snap.design;
    let mut g = Guard::default();
    for &i in set {
        for p in d.pins_of(i) {
            let on = timer
                .pin_vertex(p)
                .is_some_and(|v| timer.clock_net().is_member(v));
            if let (true, Some(n)) = (on, *d.pins.net.get(p.raw())) {
                g.clock_nets.insert(n);
            }
        }
    }
    if d.constraints.cmds.is_empty() {
        return Ok(g);
    }
    let mut lines = Lines::new(&d.constraints.files);
    let named = timer.named_objects(snap).map_err(|u| {
        Diagnostic::new(
            QUERY_UNSUPPORTED,
            format!(
                "`{}` ({}) has a query that the resolver of the timer cannot answer: {}; the \
                 removal of a buffer cannot tell which buffers it names",
                u.command,
                lines.place(u.file, u.at),
                u.message
            ),
        )
    })?;
    let cands = Cands {
        snap,
        libs,
        set,
        inputs,
    };
    name_objects(&mut g, &cands, job, named, &mut lines)?;
    Ok(g)
}

/// The candidates of a guard: the design, the library, the buffers (ascending) and whether
/// the nets on their input pins are looked up as well.
struct Cands<'a> {
    snap: &'a Snapshot,
    libs: &'a LibSet,
    set: &'a [InstId],
    inputs: bool,
}

/// Records in `g` the candidates `c` and the nets that the commands `named` name: the nets
/// the candidates drive, with `Cands::inputs` the nets on their input pins, and the nets of
/// the output ports of the top.
fn name_objects(
    g: &mut Guard,
    c: &Cands<'_>,
    job: &craft_kernel::Job,
    named: Vec<sc_timing::cons::named::NamedBy>,
    lines: &mut Lines<'_>,
) -> Result<(), Diagnostic> {
    let (snap, libs, set, inputs) = (c.snap, c.libs, c.set, c.inputs);
    let d = &snap.design;
    // The flat names of the candidates and of the nets they drive.
    let src = sc_timing::source::netlist::NetlistSource::new_with_job(snap, job)?;
    let objects = src.objects();
    let flat = TimingSource::names(&src);
    let mut inst_by_name: BTreeMap<String, InstId> = BTreeMap::new();
    let mut net_by_name: BTreeMap<String, NetId> = BTreeMap::new();
    for &i in set {
        if let Some(p) = d.pins_of(i).first() {
            let full = flat.pin(SrcPin(p.raw()));
            if let Some((inst, _)) = craft_core::hier_name::split_pin(&full) {
                inst_by_name.insert(inst.to_owned(), i);
            }
        }
        if let Some((a, z)) = crate::edit::buffer_nets(d, libs, i) {
            net_by_name.insert(flat.net(z.raw()), z);
            if inputs {
                net_by_name.insert(flat.net(a.raw()), a);
            }
        }
    }
    // The nets of the output ports of the top: a repair that binds a port to another net asks
    // whether a constraint names the net it leaves.
    for p in (0..d.ports.len()).map(craft_core::id::PortId::new) {
        if d.ports.is_alive(p)
            && d.top == Some(*d.ports.module.get(p.raw()))
            && *d.ports.dir.get(p.raw()) == craft_db::PortDir::Output
            && let Some(n) = d.ports.net_of(p)
        {
            net_by_name.insert(flat.net(n.raw()), n);
        }
    }
    for n in named {
        let by = Named {
            command: n.command.to_owned(),
            at: lines.place(n.file, n.at),
        };
        for SrcPin(p) in n.pins {
            let inst = *d.pins.inst.get(p);
            if set.binary_search(&inst).is_ok() {
                g.named_insts.entry(inst).or_insert_with(|| by.clone());
            }
        }
        for c in n.cells {
            if let Some(&i) = inst_by_name.get(&objects.name(ObjRef::Cell(c))) {
                g.named_insts.entry(i).or_insert_with(|| by.clone());
            }
        }
        for net in n.nets {
            for name in objects.all_names(ObjRef::Net(net)) {
                if let Some(&z) = net_by_name.get(&name) {
                    g.named_nets.entry(z).or_insert_with(|| by.clone());
                }
            }
        }
    }
    Ok(())
}
