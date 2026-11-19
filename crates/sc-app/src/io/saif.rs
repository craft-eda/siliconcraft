//! `io.read_saif`: the switching activity of a simulation, read from a SAIF file and matched to
//! the nets of the netlist.
//!
//! The reader is `sc_saif`, the matching and the stored annotation are `sc_power::saif` (the
//! rules and their order are in its module comment). This module is the command: it reads the
//! file, runs the match, reports every class with its count and first names, checks the share,
//! and stores the annotation in the design under the extension `saif`, where `power.report`
//! finds it. It stores nothing when it fails.

use std::sync::Arc;

use sc_api::command::{Command, CommandKind, CommandMeta, Example, Registry as _, Stability};
use sc_api::diag::Diagnostic;
use sc_api::fact::Fact;
use sc_format::IO0002;
use sc_kernel::Ctx;
use sc_power::saif::{Class, Flag, Report};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::builtin::fail;
use crate::registry::Registry;

pub(super) fn add(reg: &mut Registry) {
    reg.add(Box::new(ReadSaifCmd));
}

/// The parameters of `io.read_saif`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ReadSaifParams {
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
    /// tabs: `entry`, the name in the file, the class, the net; and `net`, the name, the class,
    /// and for an annotated net the density, probability, `IG` and `TG`. The file grows with
    /// the file read. Without it nothing is written.
    #[serde(default)]
    pub list_out: Option<String>,
}

/// A class of entries: the count and the first names.
#[derive(Debug, Serialize, JsonSchema)]
pub struct ClassOut {
    /// How many.
    pub count: u64,
    /// The first names, at most five. An entry is its name in the file, and for a matched or
    /// duplicate entry also the net.
    pub first: Vec<String>,
}

fn class_out(r: &Report, c: Class) -> ClassOut {
    let f = r.class(c);
    ClassOut {
        count: f.count,
        first: f.first.clone(),
    }
}

fn flag_out(r: &Report, c: Flag) -> ClassOut {
    let f = r.flag(c);
    ClassOut {
        count: f.count,
        first: f.first.clone(),
    }
}

/// The entries that are matched, by the first rule that found their net.
#[derive(Debug, Serialize, JsonSchema)]
pub struct MatchedOut {
    /// All matched entries that give activity.
    pub total: u64,
    /// The name as the netlist writes it.
    pub name: ClassOut,
    /// The name with the divider of the file replaced.
    pub divider: ClassOut,
    /// The name with its escapes removed.
    pub escape: ClassOut,
    /// `base[index]` as a bit of a bus.
    pub bus_bit: ClassOut,
    /// A `PORT` entry of the scope instance, to the net of the port.
    pub port: ClassOut,
}

/// The entries that are not used, though they reach a net or the net would take them.
#[derive(Debug, Serialize, JsonSchema)]
pub struct UnusableOut {
    /// An earlier entry of the file owns the net.
    pub duplicate: ClassOut,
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
pub struct NetsOut {
    /// The nets of the top module.
    pub total: u64,
    /// The nets with an entry that gives activity.
    pub annotated: u64,
    /// The nets whose entry is not used; they take propagation.
    pub unusable: u64,
    /// The nets with no entry; they take propagation from the annotated nets.
    pub no_entry: ClassOut,
}

/// The output of `io.read_saif`.
#[derive(Debug, Serialize, JsonSchema)]
pub struct SaifRead {
    /// The file.
    pub path: String,
    /// The scope.
    pub scope: String,
    /// The entries of the file, in and out of the scope. Every one is in exactly one of
    /// `matched`, `outside_scope`, `no_net`, `cell_internal` and `unusable`.
    pub entries: u64,
    /// The entries that give activity to a net.
    pub matched: MatchedOut,
    /// The entries not under the scope.
    pub outside_scope: ClassOut,
    /// The entries under the scope that no net of the netlist has the name of.
    pub no_net: ClassOut,
    /// The `PORT` entries of instances below the scope and nets of instances of the netlist.
    pub cell_internal: ClassOut,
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
            escape: class_out(r, Class::Escape),
            bus_bit: class_out(r, Class::BusBit),
            port: class_out(r, Class::Port),
        },
        outside_scope: class_out(r, Class::Outside),
        no_net: class_out(r, Class::NoNet),
        cell_internal: class_out(r, Class::CellInternal),
        unusable: UnusableOut {
            duplicate: class_out(r, Class::Duplicate),
            tc_without_times: class_out(r, Class::TcNoTimes),
            no_tc: class_out(r, Class::NoTc),
            duration_mismatch: class_out(r, Class::Mismatch),
            all_unknown: class_out(r, Class::AllUnknown),
            bad_value: class_out(r, Class::BadValue),
        },
        nets: NetsOut {
            total: r.nets,
            annotated: r.annotated,
            unusable: r.unusable,
            no_entry: ClassOut {
                count: r.no_entry.count,
                first: r.no_entry.first.clone(),
            },
        },
        annotated_net_share: r.net_share(),
        annotated_pin_share: r.pin_share(),
        unknown_time: flag_out(r, Flag::UnknownTime),
        ig_total: r.ig_total,
        tg_total: r.tg_total,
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
    for c in Class::ALL {
        let key = c.name().replace(':', ".");
        m(&format!("saif.{key}"), n(r.class(c).count));
    }
    m("saif.nets.total", n(r.nets));
    m("saif.nets.annotated", n(r.annotated));
    m("saif.nets.unusable", n(r.unusable));
    m("saif.nets.no_entry", n(r.no_entry.count));
    m("saif.annotated_net_share", r.net_share());
    m("saif.annotated_pin_share", r.pin_share());
    m("saif.unknown_time", n(r.flag(Flag::UnknownTime).count));
}

struct ReadSaifCmd;

impl Command<Ctx> for ReadSaifCmd {
    type Params = ReadSaifParams;
    type Output = SaifRead;

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "io.read_saif",
            "Read the switching activity of a simulation from a SAIF file",
            CommandKind::Mutation,
            Stability::Experimental,
            &[],
            &["path"],
        )
        .with_description(
            "Reads a backward SAIF file (IEEE Std 1801-2018, Annex I) and matches its entries to the nets of the top module. `power.report` then uses the measured activity of the matched nets and propagates the rest from them.\n\n\
            `scope` is the instance path of the file whose subtree is the top of the netlist. Every entry of the file ends in exactly one class, and every net of the netlist in exactly one class; each is counted and keeps its first names, and none is left out without a count.\n\n\
            Entries under the scope are matched to nets by the first of these rules: `name` (the name as the netlist writes it), `divider` (the file separates instances with another divider), `escape` (the name once its escapes are removed), `bus_bit` (`base[index]` is bit `index` of the bus `base`) and `port` (a `PORT` entry of the scope instance names a port of the top module; its net). The matched entries are `PWR0031`. Entries not under the scope are `PWR0032`, entries with no net `PWR0033`, `PORT` entries of instances below the scope and nets of instances of the netlist (cell internals) `PWR0034`. The first entry of the file for a net owns it and later ones are duplicates (`PWR0036`). An entry is not used with `TC` and no `T0` or `T1` (`PWR0037`), with no `TC` (`PWR0038`), with times that do not add up to the duration (`PWR0039`), with no time at a known value (`PWR0040`) or with a negative or not finite value (`PWR0041`); its net takes propagation. Nets with no entry take propagation from the annotated nets (`PWR0035`).\n\n\
            The density of a net is `TC` over the duration in ns, the probability `T1 / (T0 + T1)`. `TX` and `TZ` time is counted (`PWR0042`) and left out of the probability. `IG` and `TG` are kept per net and as totals (`PWR0043`) and are not added to the density. `TB`, `IK` and the state- and path-dependent toggle attributes are counted and not used (`PWR0044`).\n\n\
            The output gives the counts, the share of the nets and of the instance pins that are annotated, the totals, and the first names of each class; `list_out` writes every entry and net to a file. The counts are metrics `saif.*`. `min_annotated_share` fails the step below that share (`PWR0045`). A file that is not a backward file (`PWR0047`), has no positive duration (`PWR0046`) or has no entry under the scope (`PWR0048`) is an error. A failed read stores nothing; a read replaces the annotation stored before.\n\n\
            The annotation names nets, so a netlist edit leaves it as it is, and `power.report` counts the names that are not nets any more (`PWR0049`).",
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
            "SAF0122", "SAF0123", "PWR0031", "PWR0032", "PWR0033", "PWR0034", "PWR0035",
            "PWR0036", "PWR0037", "PWR0038", "PWR0039", "PWR0040", "PWR0041", "PWR0042",
            "PWR0043", "PWR0044", "PWR0045", "PWR0046", "PWR0047", "PWR0048", "PWR0051",
            "PWR0052", "IO0002",
        ])
        .with_plain_strings(&[
            "path",
            "scope",
            "list_out",
            "matched.name.first[]",
            "matched.divider.first[]",
            "matched.escape.first[]",
            "matched.bus_bit.first[]",
            "matched.port.first[]",
            "outside_scope.first[]",
            "no_net.first[]",
            "cell_internal.first[]",
            "unusable.duplicate.first[]",
            "unusable.tc_without_times.first[]",
            "unusable.no_tc.first[]",
            "unusable.duration_mismatch.first[]",
            "unusable.all_unknown.first[]",
            "unusable.bad_value.first[]",
            "nets.no_entry.first[]",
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
        let m =
            sc_power::saif::annotate(&saif, &p.scope, &p.path, &snap.design, p.list_out.is_some())?;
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
        if let Some(min) = p.min_annotated_share {
            sc_power::saif::check_share(report, min)?;
        }
        let result = out(&p, report);
        let mut t = ctx.db.begin();
        match t.set_extension(Arc::new(m.annotation)) {
            Ok(()) => {
                let _ = t.commit("io.read_saif");
                Ok(result)
            }
            Err(e) => {
                drop(t);
                Err(e.into())
            }
        }
    }
}
