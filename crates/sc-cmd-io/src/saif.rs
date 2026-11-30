//! `io.read_saif`: the switching activity of a simulation, read from a SAIF file and matched to
//! the nets of the netlist.
//!
//! The reader is `sc_saif`, the matching and the stored annotation are `sc_power::annotation` (the
//! rules and their order are in its module comment). This module is the command: it reads the
//! file, runs the match, reports every class with its count and first names, checks the share,
//! and stores the annotation in the design under the extension `activity`, where `power.report`
//! finds it. It stores nothing when it fails.

use std::sync::Arc;

use sc_api::command::{Command, CommandKind, CommandMeta, Example, Stability};
use sc_api::diag::Diagnostic;
use sc_api::fact::Fact;
use sc_format::IO0002;
use sc_kernel::Ctx;
use sc_power::annotation::{Class, Flag, Report, SourceKind};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use sc_kernel::fail;

pub(super) fn add(reg: &mut dyn sc_api::command::Registry<sc_kernel::Ctx>) {
    reg.add(Box::new(ReadSaifCmd));
}

/// The parameters of `io.read_saif`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ReadSaifParams {
    /// The backward SAIF file of a simulation.
    pub path: String,
    /// The instance path in the file whose subtree is the top of the netlist, written with the
    /// divider of the file (`tb/dut` for a file with `/`). The names of the entries below it are
    /// the names of the nets of the netlist.
    pub scope: String,
    /// The least share of the nets of the netlist that the file must annotate, from 0 to 1.
    /// A lower share fails the step (`PWR0045`) and stores nothing. Without it any share is
    /// accepted and the report says which.
    #[serde(default)]
    pub min_annotated_share: Option<f64>,
    /// A file to write the class of every entry and every net to, one line each, separated by
    /// tabs: `entry`, the name in the file, the class, the net; and `net`, the hierarchical
    /// name, the class, and for an annotated net the density, probability, `IG`, `TG`, the
    /// time at X or Z in ns (a waveform list adds the excursions). The file grows with the file read. Without it nothing is written.
    #[serde(default)]
    pub list_out: Option<String>,
}

/// A class of entries: the count and the first names.
#[derive(Debug, Serialize, JsonSchema)]
pub(crate) struct ClassOut {
    /// How many.
    pub count: u64,
    /// The first names, at most five. An entry is its name in the file, and for a matched or
    /// duplicate entry also the net.
    pub first: Vec<String>,
}

pub(super) fn class_out(r: &Report, c: Class) -> ClassOut {
    let f = r.class(c);
    ClassOut {
        count: f.count,
        first: f.first.clone(),
    }
}

pub(super) fn fold_out(f: &sc_power::annotation::Fold) -> ClassOut {
    ClassOut {
        count: f.count,
        first: f.first.clone(),
    }
}

pub(super) fn flag_out(r: &Report, c: Flag) -> ClassOut {
    let f = r.flag(c);
    ClassOut {
        count: f.count,
        first: f.first.clone(),
    }
}

/// The entries that are matched, by the first rule that found their net.
#[derive(Debug, Serialize, JsonSchema)]
pub(crate) struct MatchedOut {
    /// All matched entries that give activity.
    pub total: u64,
    /// The name as the netlist writes it.
    pub name: ClassOut,
    /// The name with the divider of the file replaced.
    pub divider: ClassOut,
    /// An entry in an instance, to a net whose name the netlist keeps flat (`a/b`).
    pub flat: ClassOut,
    /// The name with its escapes removed.
    pub escape: ClassOut,
    /// `base[index]` as a bit of a bus.
    pub bus_bit: ClassOut,
    /// A `PORT` entry of the scope instance or of a module instance, to the net of the port.
    pub port: ClassOut,
    /// An entry that names an output pin of a cell of the netlist, to the net the pin drives.
    pub driver_pin: ClassOut,
}

/// The entries that are not used, though they reach a net or the net would take them.
#[derive(Debug, Serialize, JsonSchema)]
pub(crate) struct UnusableOut {
    /// An earlier usable entry owns the net and the values differ.
    pub duplicate: ClassOut,
    /// An earlier usable entry owns the net and the values are the same.
    pub duplicate_same: ClassOut,
    /// `TC` without `T0` or `T1`.
    pub tc_without_times: ClassOut,
    /// No `TC`.
    pub no_tc: ClassOut,
    /// `T0 + T1 + TX + TZ` is not the duration.
    pub duration_mismatch: ClassOut,
    /// No time at a known value.
    pub all_unknown: ClassOut,
    /// A negative or not finite value.
    pub bad_value: ClassOut,
}

/// The nets of the netlist by what the file says about them.
#[derive(Debug, Serialize, JsonSchema)]
pub(crate) struct NetsOut {
    /// The nets of the design: every net of every module below the top.
    pub total: u64,
    /// The nets with a usable entry.
    pub annotated: u64,
    /// The nets with no usable entry that a module boundary joins to an annotated net; they
    /// take its activity.
    pub joined: ClassOut,
    /// The nets whose entries are not used; they take propagation.
    pub unusable: ClassOut,
    /// The nets with no entry; they take propagation from the annotated nets.
    pub no_entry: ClassOut,
    /// The nets that have the name of an earlier net, so no entry can be given to them.
    pub shared_name: ClassOut,
    /// The supply nets (a supply pin of a cell on them, no signal pin): they need no entry,
    /// they carry no activity and they are not in `annotated_net_share`.
    pub supply: ClassOut,
}

/// The output of `io.read_saif`.
#[derive(Debug, Serialize, JsonSchema)]
pub(crate) struct SaifRead {
    /// The file.
    pub path: String,
    /// The scope.
    pub scope: String,
    /// The entries of the file, in and out of the scope. Every one is in exactly one of
    /// `matched`, `outside_scope`, `no_net`, `cell_internal`, `input_pin`, `pin_no_net` and
    /// `unusable`.
    pub entries: u64,
    /// The entries that give activity to a net.
    pub matched: MatchedOut,
    /// The entries not under the scope.
    pub outside_scope: ClassOut,
    /// The entries under the scope that no net of the netlist has the name of. A name that the
    /// netlist reader dropped when an `assign` joined two nets is one of them.
    pub no_net: ClassOut,
    /// The entries inside a cell of the netlist, at any depth, that give no net: a name that is
    /// no pin of the cell, an internal pin, or an entry in an instance of the simulation model
    /// of the cell (`u1/base/Y`).
    pub cell_internal: ClassOut,
    /// The entries that name an input pin of a cell of the netlist.
    pub input_pin: ClassOut,
    /// The entries that name an output pin of a cell of the netlist that drives no net.
    pub pin_no_net: ClassOut,
    /// The entries that are not used.
    pub unusable: UnusableOut,
    /// The nets of the netlist.
    pub nets: NetsOut,
    /// The share of the nets that are annotated, from 0 to 1.
    pub annotated_net_share: f64,
    /// The share of the instance pins that sit on annotated nets, from 0 to 1: the share of the
    /// load the annotation covers, counted in pins.
    pub annotated_pin_share: f64,
    /// The used entries with time at X or Z. The probability leaves this time out.
    pub unknown_time: ClassOut,
    /// The sum of `IG` over the annotated nets.
    pub ig_total: f64,
    /// The sum of `TG` over the annotated nets.
    pub tg_total: f64,
    /// The time at X or Z over the annotated nets, in ns.
    pub txz_total_ns: f64,
    /// The duration of the file in ns.
    pub duration_ns: f64,
}

fn out(p: &ReadSaifParams, r: &Report) -> SaifRead {
    SaifRead {
        path: p.path.clone(),
        scope: p.scope.clone(),
        entries: r.entries,
        matched: MatchedOut {
            total: r.annotated,
            name: class_out(r, Class::Name),
            divider: class_out(r, Class::Divider),
            flat: class_out(r, Class::Flat),
            escape: class_out(r, Class::Escape),
            bus_bit: class_out(r, Class::BusBit),
            port: class_out(r, Class::Port),
            driver_pin: class_out(r, Class::DriverPin),
        },
        outside_scope: class_out(r, Class::Outside),
        no_net: class_out(r, Class::NoNet),
        cell_internal: class_out(r, Class::CellInternal),
        input_pin: class_out(r, Class::InputPin),
        pin_no_net: class_out(r, Class::PinNoNet),
        unusable: UnusableOut {
            duplicate: class_out(r, Class::DuplicateDiff),
            duplicate_same: class_out(r, Class::DuplicateSame),
            tc_without_times: class_out(r, Class::TcNoTimes),
            no_tc: class_out(r, Class::NoTc),
            duration_mismatch: class_out(r, Class::Mismatch),
            all_unknown: class_out(r, Class::AllUnknown),
            bad_value: class_out(r, Class::BadValue),
        },
        nets: NetsOut {
            total: r.nets,
            annotated: r.annotated,
            joined: fold_out(&r.joined),
            unusable: fold_out(&r.unusable),
            no_entry: fold_out(&r.no_entry),
            shared_name: fold_out(&r.shared_name),
            supply: fold_out(&r.supply),
        },
        annotated_net_share: r.net_share(),
        annotated_pin_share: r.pin_share(),
        unknown_time: flag_out(r, Flag::UnknownTime),
        ig_total: r.ig_total,
        tg_total: r.tg_total,
        txz_total_ns: r.txz_total_ns,
        duration_ns: r.duration_ns,
    }
}

/// The counts as metrics: `saif.entries`, `saif.matched.<rule>`, `saif.<class>`,
/// `saif.nets.<class>` and the shares.
fn metrics(ctx: &mut Ctx, r: &Report) {
    let mut m = |name: &str, v: f64| ctx.env.events.metric(None, name, v);
    #[allow(
        clippy::cast_precision_loss,
        reason = "counts of entries are far below 2^52"
    )]
    let n = |v: u64| v as f64;
    m("saif.entries", n(r.entries));
    for c in Class::ALL
        .into_iter()
        .filter(|c| c.reachable(SourceKind::Saif))
    {
        let key = c.name().replace(':', ".");
        m(&format!("saif.{key}"), n(r.class(c).count));
    }
    m("saif.nets.total", n(r.nets));
    m("saif.nets.annotated", n(r.annotated));
    m("saif.nets.joined", n(r.joined.count));
    m("saif.nets.unusable", n(r.unusable.count));
    m("saif.nets.no_entry", n(r.no_entry.count));
    m("saif.nets.shared_name", n(r.shared_name.count));
    m("saif.nets.supply", n(r.supply.count));
    m("saif.annotated_net_share", r.net_share());
    m("saif.annotated_pin_share", r.pin_share());
    m("saif.unknown_time", n(r.flag(Flag::UnknownTime).count));
    m("saif.unknown_time_ns", r.txz_total_ns);
    m("saif.ig_total", r.ig_total);
    m("saif.tg_total", r.tg_total);
    for (f, key) in [
        (Flag::Tb, "tb"),
        (Flag::Ik, "ik"),
        (Flag::StateToggles, "state_toggles"),
        (Flag::PathToggles, "path_toggles"),
    ] {
        m(&format!("saif.unused.{key}"), n(r.flag(f).count));
    }
}

struct ReadSaifCmd;

impl Command<Ctx> for ReadSaifCmd {
    type Params = ReadSaifParams;
    type Output = SaifRead;

    /// Keeps the power intent: it stores an activity annotation; no cell or net changes.
    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "io.read_saif",
            "Read the switching activity of a simulation from a SAIF file",
            CommandKind::Mutation,
            Stability::Experimental,
            &[],
            &["path"],
        )
        .with_keeps_power_intent()
        .with_description(
            "Reads a backward SAIF file (IEEE Std 1801-2018, Annex I) and matches its entries to the nets of the design. `power.report` then uses the measured activity of the matched nets and propagates the rest from them.\n\n\
            `scope` is the instance path of the file whose subtree is the top of the netlist. The nets are every net of every module below the top, with the hierarchical name (the instances, then the net). Every entry of the file ends in exactly one class, and every net of the design in exactly one class; each is counted and keeps its first names, and none is left out without a count.\n\n\
            Entries under the scope are matched to nets by the first of these rules. A `NET` entry is matched by its name once the escapes are removed, so `a\\/b` is the net `a/b`; its label is `escape` when the file wrote a backslash, else `divider` (the file separates instances with another divider), else `flat` (an entry in an instance, to a net whose name the netlist keeps flat), else `name`. The other rules are `bus_bit` (`base[index]` is bit `index` of the bus `base`), `port` (a `PORT` entry of the scope instance or of a module instance names a port of that module; its net) and `driver_pin` (an entry that names an output pin of a cell of the netlist; the net the pin drives). The matched entries are `PWR0031`. Entries not under the scope are `PWR0032`, entries with no net `PWR0033` (a name that the netlist reader dropped when an `assign` joined two nets is one), entries inside a cell at any depth that give no net `PWR0034`, input pins of cells `PWR0054`, output pins that drive no net `PWR0055`. The first usable entry of the walk (the nets of an instance, then its ports, then the instances below it) owns a net; later usable entries are duplicates, with other values `PWR0036` and with the same values `PWR0053`. An entry is not used with `TC` and no `T0` or `T1` (`PWR0037`), with no `TC` (`PWR0038`), with times that do not add up to the duration (`PWR0039`), with no time at a known value (`PWR0040`) or with a negative or not finite value (`PWR0041`); an unusable entry never owns a net, and its net takes propagation. Nets with no entry take propagation from the annotated nets (`PWR0035`), nets with no entry that a module boundary joins to an annotated net take its activity (`PWR0060`), and nets that share a name with an earlier net cannot take an entry (`PWR0059`). Supply nets (a supply pin of a cell on them and no signal pin, the `VDD` and `VSS` a flow adds) need no entry, carry no activity and are left out of the share (`PWR0064`).\n\n\
            The density of a net is `TC` over the duration in ns, the probability `T1 / (T0 + T1)`. `TX` and `TZ` time is counted per net and in total (`PWR0042`) and left out of the probability. `IG` and `TG` are kept per net and as totals (`PWR0043`) and are not added to the density. `TB`, `IK` and the state- and path-dependent toggle attributes are counted and not used (`PWR0044`).\n\n\
            The output gives the counts, the share of the nets and of the instance pins that are annotated, the totals, and the first names of each class; `list_out` writes every entry and net to a file. The counts are metrics `saif.*`. A file that gives activity to no net is an error (`PWR0056`). `min_annotated_share` fails the step below that share (`PWR0045`); without it a share below one half is a warning (`PWR0057`). A file that is not a backward file (`PWR0047`), has a duration of 0 (`PWR0046`) or has no entry under the scope (`PWR0048`), and a design with a module of two instances (`PWR0058`), are errors. A failed read stores nothing; a read replaces the annotation stored before, of either source, and says so (`PWR0098`). Entries in a class the source cannot reach are a fault of the program and fail the step (`PWR0099`).\n\n\
            The annotation names nets and keeps a fingerprint of the netlist, so a netlist edit leaves it as it is, and `power.report` says that the netlist changed (`PWR0061`) and counts the names that are not nets any more (`PWR0049`).",
        )
        .with_examples(const { &[
            Example::flow(
                "Read the activity of a simulation",
                r#"[[step]]
path = "load"
command = "lib.load"
params = { corner = "tt", sclib = ["out/help/hd.sclib"] }

[[step]]
path = "netlist"
command = "io.read_verilog"
params = { files = ["crates/sc-io/testdata/verilog/sky130_flat.v"] }

[[step]]
path = "activity"
command = "io.read_saif"
params = { path = "crates/sc-app/help/data/flat.saif", scope = "top", min_annotated_share = 0.4 }
"#,
            ),
        ]})
        .with_see_also(&["power.report", "io.read_spef"])
        .with_diagnostics(&[
            "SAF0101", "SAF0102", "SAF0103", "SAF0104", "SAF0105", "SAF0106", "SAF0107",
            "SAF0108", "SAF0109", "SAF0110", "SAF0111", "SAF0112", "SAF0113", "SAF0114",
            "SAF0115", "SAF0116", "SAF0117", "SAF0118", "SAF0119", "SAF0120", "SAF0121",
            "SAF0122", "SAF0123", "SAF0124", "SAF0125", "SAF0126", "SAF0127", "SAF0128",
            "SAF0129", "SAF0130", "SAF0131", "SAF0132", "PWR0031", "PWR0032", "PWR0033",
            "PWR0034", "PWR0035", "PWR0036", "PWR0037", "PWR0038", "PWR0039", "PWR0040",
            "PWR0041", "PWR0042", "PWR0043", "PWR0044", "PWR0045", "PWR0046", "PWR0047",
            "PWR0048", "PWR0051", "PWR0052", "PWR0053", "PWR0054", "PWR0055", "PWR0056",
            "PWR0057", "PWR0058", "PWR0059", "PWR0060", "PWR0064", "PWR0098", "PWR0099", "IO0002",
        ])
        .with_plain_strings(&[
            "path",
            "scope",
            "list_out",
            "matched.name.first[]",
            "matched.divider.first[]",
            "matched.flat.first[]",
            "matched.escape.first[]",
            "matched.bus_bit.first[]",
            "matched.port.first[]",
            "matched.driver_pin.first[]",
            "outside_scope.first[]",
            "no_net.first[]",
            "cell_internal.first[]",
            "input_pin.first[]",
            "pin_no_net.first[]",
            "unusable.duplicate.first[]",
            "unusable.duplicate_same.first[]",
            "unusable.tc_without_times.first[]",
            "unusable.no_tc.first[]",
            "unusable.duration_mismatch.first[]",
            "unusable.all_unknown.first[]",
            "unusable.bad_value.first[]",
            "nets.joined.first[]",
            "nets.unusable.first[]",
            "nets.no_entry.first[]",
            "nets.shared_name.first[]",
            "nets.supply.first[]",
            "unknown_time.first[]",
        ])
        .with_undoable(true)
        .with_facts(&[Fact::Netlist], &[], &[])
    }

    fn run(&self, ctx: &mut Ctx, p: ReadSaifParams) -> Result<SaifRead, Diagnostic> {
        if let Some(m) = p.min_annotated_share
            && !(0.0..=1.0).contains(&m)
        {
            return Err(Diagnostic::new(
                sc_power::codes::SAIF_BAD_SHARE,
                format!("min_annotated_share {m} is not a number from 0 to 1"),
            ));
        }
        let bytes = std::fs::read(&p.path)
            .map_err(|e| Diagnostic::new(IO0002, format!("cannot read {}: {e}", p.path)))?;
        let (saif, notes) = match sc_saif::read(&bytes, &p.path) {
            Ok(r) => r,
            Err(d) => return Err(fail(ctx, d, "reading SAIF")),
        };
        drop(bytes);
        for n in notes {
            ctx.env.emit(n);
        }
        let snap = ctx.db.snapshot();
        let m = sc_power::annotation::annotate_saif(
            &saif,
            &p.scope,
            &p.path,
            &snap.design,
            p.list_out.is_some(),
        )?;
        let report = &m.report;
        for n in report.notes() {
            ctx.env.emit(n);
        }
        metrics(ctx, report);
        if let Some(path) = &p.list_out {
            let mut text = String::with_capacity(m.list.iter().map(|l| l.len() + 1).sum());
            for l in &m.list {
                text.push_str(l);
                text.push('\n');
            }
            std::fs::write(path, text).map_err(|e| {
                Diagnostic::new(
                    sc_power::codes::SAIF_LIST_OUT,
                    format!("cannot write {path}: {e}"),
                )
            })?;
        }
        if let Some(w) =
            sc_power::annotation::check_share(report, &p.path, &p.scope, p.min_annotated_share)?
        {
            ctx.env.emit(w);
        }
        let result = out(&p, report);
        let replaced = sc_power::annotation::replaced_note(&snap.design, report.kind, &p.path);
        let mut t = ctx.db.begin();
        match t.set_extension(Arc::new(m.annotation)) {
            Ok(()) => {
                let _ = t.commit("io.read_saif");
                // The note comes after the commit: a read that did not replace says nothing.
                if let Some(n) = replaced {
                    ctx.env.emit(n);
                }
                Ok(result)
            }
            Err(e) => {
                drop(t);
                Err(e.into())
            }
        }
    }
}
