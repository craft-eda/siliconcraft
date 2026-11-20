//! `power.report`: the leakage, internal and switching power of the committed design.
//!
//! The command builds a timer without the buffered-net model (the power of the real nets), runs
//! the activity propagation once and the power analysis once per scenario. It changes nothing.

use std::collections::BTreeMap;

use sc_api::command::{Command, CommandKind, CommandMeta, Example, Registry as _, Stability};
use sc_api::diag::Diagnostic;
use sc_api::fact::Fact;
use sc_api::knob::Knobs;
use sc_core::id::NetId;
use sc_kernel::Ctx;
use sc_power::{ACTIVITY, Activity, ActivitySource, Annotation, Group, InstPower, PowerKnobs};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::registry::Registry;
use crate::timing::timer_without_model;

/// The knob namespaces of `power.report`: the timer without the buffered-net model, and the power knobs.
const KNOBS: &[&str] = &["timing", "wire", "kernel.backend.sta", "power"];

mod replay;
#[cfg(test)]
mod replay_tests;
#[cfg(test)]
mod saif_tests;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod wave_code_tests;
#[cfg(test)]
mod wave_tests;

pub(crate) fn add_all(reg: &mut Registry) {
    reg.add(Box::new(ReportCmd));
    replay::add(reg);
}

/// The activity of one net, given by the user.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct UserActivity {
    /// The name of a net of the top module. A bus bit is `name[bit]`.
    pub net: String,
    /// The transition density in toggles per ns. Not negative.
    pub density: f64,
    /// The probability that the net is 1, from 0 to 1.
    pub prob: f64,
}

/// The uniform activity of `power.report`.
#[derive(Debug, Clone, Copy, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct UniformActivity {
    /// The transition density of every net, in toggles per ns. Not negative.
    pub density: f64,
    /// The probability that a net is 1, from 0 to 1.
    pub prob: f64,
}

/// The parameters of `power.report`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ReportParams {
    /// The name of a scenario (`timing.scenarios`). Without it every scenario is reported.
    #[serde(default)]
    pub scenario: Option<String>,
    /// List the power of every instance of a library cell (default false). The list grows with
    /// the design.
    #[serde(default)]
    pub per_instance: bool,
    /// Activities for nets, which replace the ones the propagation would give. A net may be
    /// given once (twice is `PWR0028`). The nets
    /// downstream take them as input.
    #[serde(default)]
    pub activity: Vec<UserActivity>,
    /// A uniform activity: one density and one probability for every net, with no propagation
    /// through the cells (the counterpart of `set_power_activity -global` of the reference
    /// tool). Nets of the clock network keep the activity of the fastest clock that reaches them; constants and the
    /// nets of `activity` keep their values. Without it the activity is propagated.
    #[serde(default)]
    pub uniform: Option<UniformActivity>,
    /// A file to write the activity of every net of the top module to, one line per net in
    /// design order: the name, the density in toggles per ns, the probability and the source
    /// (`default`, `clock`, `propagated`, `user`, `uniform`, `constant` or `annotated`), separated by tabs. The file grows with the
    /// design. Without it nothing is written.
    #[serde(default)]
    pub nets_out: Option<String>,
}

/// The power of one group or of the total, in nW.
#[derive(Debug, Serialize, JsonSchema)]
#[allow(
    clippy::struct_field_names,
    reason = "the unit is part of the names of the output"
)]
pub struct PowerOut {
    /// The leakage power, in nW.
    pub leakage_nw: f64,
    /// The internal power, in nW.
    pub internal_nw: f64,
    /// The switching power, in nW.
    pub switching_nw: f64,
    /// The sum of the three, in nW.
    pub total_nw: f64,
}

fn power_out(p: &InstPower) -> PowerOut {
    PowerOut {
        leakage_nw: p.leakage_nw + 0.0,
        internal_nw: p.internal_nw + 0.0,
        switching_nw: p.switching_nw + 0.0,
        total_nw: p.total_nw() + 0.0,
    }
}

/// The power of one group.
#[derive(Debug, Serialize, JsonSchema)]
pub struct GroupOut {
    /// `clock network`, `registers`, `combinational`, `macros` or `I/O`.
    pub group: String,
    /// The sum over the instances of the group.
    #[serde(flatten)]
    pub power: PowerOut,
    /// The part of `leakage_nw` that came from the cycles each leakage state held, as a replay
    /// counted them (`power.replay`); the rest took the probabilities of the states.
    pub leakage_counted_nw: f64,
    /// The part of `internal_nw` that came from the edges each group applied to, as a replay
    /// counted them; the rest took the density and probabilities of the pins.
    pub internal_counted_nw: f64,
}

/// The power of one instance.
#[derive(Debug, Serialize, JsonSchema)]
pub struct InstOut {
    /// The name of the instance.
    pub instance: String,
    /// The power of the instance.
    #[serde(flatten)]
    pub power: PowerOut,
}

/// The share of nets by the source of their activity, from 0 to 1.
#[derive(Debug, Serialize, JsonSchema)]
pub struct SharesOut {
    /// Nets that took the default input activity.
    pub default: f64,
    /// Nets of clocks.
    pub clock: f64,
    /// Nets whose activity is propagated from the cells.
    pub propagated: f64,
    /// Nets whose activity the user gave.
    pub user: f64,
    /// Nets that took the one value of `uniform`.
    pub uniform: f64,
    /// Nets that are constants (tie cells, case analysis, logic of them).
    pub constant: f64,
    /// Nets whose activity a SAIF file or a waveform gave (`io.read_saif`, `io.read_waveform`).
    pub annotated: f64,
    /// Nets whose activity the replay of an RTL trace computed (`power.replay`).
    pub simulated: f64,
}

/// The activity annotation `power.report` used.
#[derive(Debug, Serialize, JsonSchema)]
pub struct AnnotationUsed {
    /// The kind of source: `saif` or `waveform`.
    pub kind: String,
    /// The file the activity was read from.
    pub file: String,
    /// The scope of the file that is the top of the netlist.
    pub scope: String,
    /// The nets that took their activity from the file.
    pub nets: u64,
    /// The names of the annotation that are not nets of the design any more.
    pub stale: u64,
    /// True when the netlist is not the one the read matched the file against (`PWR0061`,
    /// `PWR0095`).
    pub netlist_changed: bool,
    /// The annotated nets whose activity `activity` replaced.
    pub overridden: u64,
    /// The instances whose leakage states or internal power groups took their counts from the
    /// replay (`PWR0107`); 0 for a SAIF file or a waveform.
    pub counted_instances: u64,
}

/// The power of one scenario.
#[derive(Debug, Serialize, JsonSchema)]
pub struct ScenarioOut {
    /// The name of the scenario.
    pub scenario: String,
    /// The five groups, in report order.
    pub groups: Vec<GroupOut>,
    /// The sum of the groups.
    pub total: PowerOut,
    /// The instances of library cells, in instance order. Empty unless `per_instance`.
    pub instances: Vec<InstOut>,
}

/// The output of `power.report`.
#[derive(Debug, Serialize, JsonSchema)]
pub struct ReportOut {
    /// The share of nets by the source of their activity. It does not depend on the scenario.
    pub activity_share: SharesOut,
    /// The activity annotation used, when `io.read_saif` or `io.read_waveform` stored one.
    pub annotation: Option<AnnotationUsed>,
    /// One entry per scenario reported, in scenario order.
    pub scenarios: Vec<ScenarioOut>,
}

use sc_power::annotation::{DesignNets, net_name};

/// Writes the activity of every net of the top module to `path`.
///
/// # Errors
/// `APP1440` when the file cannot be written.
fn write_nets(
    snap: &sc_db::Snapshot,
    act: &sc_power::Activities,
    path: &str,
) -> Result<(), Diagnostic> {
    use std::fmt::Write as _;
    let d = &snap.design;
    // One line per net, formatted in parallel (the work is the size of the output) and joined
    // in design order.
    let lines: Vec<String> = sc_kernel::map_range(d.nets.len() as usize, |k| {
        let i = u32::try_from(k).unwrap_or(u32::MAX);
        let (Some(name), Some(a)) = (net_name(d, i), act.get(NetId::new(i))) else {
            return String::new();
        };
        let source = match a.source {
            ActivitySource::Default => "default",
            ActivitySource::Clock => "clock",
            ActivitySource::Propagated => "propagated",
            ActivitySource::User => "user",
            ActivitySource::Uniform => "uniform",
            ActivitySource::Constant => "constant",
            ActivitySource::Annotated => "annotated",
            ActivitySource::Simulated => "simulated",
        };
        let mut line = String::new();
        let _ = writeln!(line, "{name}\t{}\t{}\t{source}", a.density, a.prob);
        line
    });
    let mut text = String::with_capacity(lines.iter().map(String::len).sum());
    for l in &lines {
        text.push_str(l);
    }
    std::fs::write(path, text).map_err(|e| {
        Diagnostic::new(
            crate::codes::POWER_NETS_OUT,
            format!("cannot write {path}: {e}"),
        )
    })
}

/// The activity of the nets from the annotation of the design (SAIF or waveform), with the values of `user`
/// replacing it, and the counts of the cells of a replay. The notes name the file and what did
/// not fit.
#[allow(
    clippy::type_complexity,
    reason = "the three things the annotation gives"
)]
fn annotated_nets(
    ctx: &mut Ctx,
    user: BTreeMap<NetId, Activity>,
) -> Result<
    (
        BTreeMap<NetId, Activity>,
        Option<AnnotationUsed>,
        sc_power::counted::CellCounts,
    ),
    Diagnostic,
> {
    let snap = ctx.db.snapshot();
    let Some(ann) = snap.design.ext::<Annotation>(&ACTIVITY) else {
        return Ok((user, None, sc_power::counted::CellCounts::default()));
    };
    let nets_of_design = DesignNets::of_source(&snap.design, ann.kind())?;
    let applied = ann.apply(&snap.design, &nets_of_design);
    if let Some(n) = sc_power::annotation::changed_note(&applied, ann) {
        ctx.env.emit(n);
    }
    if let Some(n) = sc_power::annotation::stale_note(&applied, ann.kind()) {
        ctx.env.emit(n);
    }
    if let Some(n) = sc_power::annotation::cells_stale_note(&applied) {
        ctx.env.emit(n);
    }
    if let Some(n) = sc_power::annotation::cells_dropped_note(&applied) {
        ctx.env.emit(n);
    }
    let cells = applied.cells;
    let mut all = applied.nets;
    let overridden = user.keys().filter(|k| all.contains_key(k)).count() as u64;
    let nets = all.len() as u64 - overridden;
    all.extend(user);
    let saif_used = AnnotationUsed {
        kind: ann.kind().name().to_owned(),
        file: ann.file().to_owned(),
        scope: ann.scope().to_owned(),
        nets,
        stale: applied.stale.count,
        netlist_changed: applied.changed.is_some(),
        overridden,
        counted_instances: cells.len() as u64,
    };
    let (from, how) = match ann.kind() {
        sc_power::annotation::SourceKind::Replay => ("replayed from the trace", "simulated"),
        _ => ("read from the", "annotated"),
    };
    let kind = if ann.kind() == sc_power::annotation::SourceKind::Replay {
        String::new()
    } else {
        format!(" {} file", ann.kind().label())
    };
    ctx.env.emit(Diagnostic::new(
        sc_power::annotation::codes(ann.kind()).in_use.clone(),
        format!(
            "the activity of {} nets is {from}{kind} {} at the scope `{}` ({how}); {} of them are replaced by `activity`; the other nets take propagation from them",
            saif_used.nets, saif_used.file, saif_used.scope, saif_used.overridden
        ),
    ));

    Ok((all, Some(saif_used), cells))
}

/// The nets of the top module by the names in `user`, as the propagation takes them.
///
/// # Errors
/// `PWR0010` for a name that is no net of the top module.
fn user_nets(ctx: &Ctx, user: &[UserActivity]) -> Result<BTreeMap<NetId, Activity>, Diagnostic> {
    let snap = ctx.db.snapshot();
    let d = &snap.design;
    let mut by_name: BTreeMap<String, NetId> = BTreeMap::new();
    if !user.is_empty() {
        for i in 0..d.nets.len() {
            if let Some(name) = net_name(d, i) {
                by_name.entry(name).or_insert_with(|| NetId::new(i));
            }
        }
    }
    let mut out = BTreeMap::new();
    for u in user {
        let Some(&net) = by_name.get(&u.net) else {
            return Err(Diagnostic::new(
                sc_power::codes::UNKNOWN_NET,
                format!("the net `{}` is not a net of the top module", u.net),
            ));
        };
        let given = Activity {
            density: u.density,
            prob: u.prob,
            source: ActivitySource::User,
        };
        if out.insert(net, given).is_some() {
            return Err(Diagnostic::new(
                sc_power::codes::DUPLICATE_NET,
                format!("the net `{}` is given twice in `activity`", u.net),
            ));
        }
    }
    Ok(out)
}

struct ReportCmd;

impl Command<Ctx> for ReportCmd {
    type Params = ReportParams;
    type Output = ReportOut;

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "power.report",
            "Report the leakage, internal and switching power of the design",
            CommandKind::Query,
            Stability::Experimental,
            KNOBS,
            &[],
        )
        .with_description(
            "Computes the power of the committed design for each scenario (`timing.scenarios`) or for the one `scenario` names (an unknown name is `APP1441`). The result is the leakage, internal and switching power in nW of five groups (`clock network`, `registers`, `combinational`, `macros`, `I/O`) and their sum, and with `per_instance` the same for every instance of a library cell.\n\n\
            The activity of every net comes from the input defaults (`power.input_activity`, `power.input_duty`), the clocks of the constraints, the propagation through the cell functions under independent inputs, and the values in `activity`, which replace what the propagation gives (a net the design does not have is `PWR0010`, a net given twice `PWR0028`, a value out of range `PWR0009`). `uniform` gives every net the same density and probability and propagates nothing (`PWR0029`; a bad value is `PWR0030`). `nets_out` writes the activity of every net to a file. `activity_share` gives the share of nets of each source: default, clock, propagated, user, uniform, constant and annotated. The notes of the activity and of the power name what was assumed, with counts (`PWR0001` to `PWR0029`). The metrics `power.<group>.<part>_nw` and `power.total.<part>_nw` (`clock_network`, `registers`, `combinational`, `macros`, `io`; `leakage`, `internal`, `switching`, `total`) are those of the first scenario reported.\n\n\
            When `io.read_saif` or `io.read_waveform` stored an annotation, the nets it matched take their measured activity (source `annotated`; the output `annotation` names the kind, the file and the scope, `PWR0050` for a SAIF file and `PWR0096` for a waveform) and the other nets take propagation from them. An annotated net keeps its measured values also when it is a net of a clock: the annotation is a measurement and takes the place of the rule of the clock; a clock source whose measured density differs from `2 / period` of its clock by more than 10 percent is `PWR0062` (`PWR0097` for a waveform). Two annotated nets that are one flat net and have different values are `PWR0063`. Values in `activity` replace annotated ones. Names of the annotation that are not nets of the design any more are `PWR0049` (`PWR0094`), and a netlist that is not the one of the read (a name, a connection or the master of an instance changed) is `PWR0061` (`PWR0095`).\n\n\
            A supply net (a supply pin of a library cell on it and no signal pin, such as the `VDD` and `VSS` that a flow adds) is a constant with density 0 and no switching power, source `constant` (`PWR0065`); a value of `activity` or of an annotation on it wins.\n\n\
            The supply voltage is `nom_voltage` of the library; a library without it is `PWR0017`. The command builds the timer from the committed design, ignores `timing.buffered`, and changes nothing.",
        )
        .with_examples(const { &[
            Example::flow(
                "Report the power of a netlist",
                r#"[knobs.diag.policy]
TIM0303 = "allow"
TIM0304 = "allow"

[[step]]
path = "load"
command = "lib.load"
params = { corner = "tt", sclib = ["out/help/hd.sclib"] }

[[step]]
path = "netlist"
command = "io.read_verilog"
params = { files = ["crates/sc-io/testdata/verilog/sky130_flat.v"] }

[[step]]
path = "constraints"
command = "io.read_sdc"
params = { files = ["crates/sc-app/help/data/flat.sdc"] }

[[step]]
path = "power"
command = "power.report"
params = { per_instance = false }
"#,
            ),
        ]})
        .with_see_also(&["timing.report", "timing.scenarios"])
        .with_diagnostics(&[
            "PWR0001", "PWR0009", "PWR0010", "PWR0017", "PWR0018", "PWR0025", "PWR0028", "PWR0029", "PWR0049", "PWR0050", "PWR0058", "PWR0061", "PWR0062", "PWR0063", "PWR0065", "PWR0091", "PWR0094", "PWR0095", "PWR0096", "PWR0097", "PWR0105", "PWR0106", "PWR0107", "APP1441", "APP1440",
        ])
        .with_plain_strings(&["scenario", "nets_out", "activity[].net", "scenarios[].groups[].group", "scenarios[].scenario", "scenarios[].instances[].instance", "annotation.kind", "annotation.file", "annotation.scope"])
        .with_phases(&["build", "update", "power"])
        .with_facts(&[Fact::Library, Fact::Netlist, Fact::Constraints], &[], &[])
    }

    #[allow(
        clippy::too_many_lines,
        reason = "the steps of one command in the order they happen"
    )]
    fn run(&self, ctx: &mut Ctx, p: ReportParams) -> Result<ReportOut, Diagnostic> {
        let knobs = PowerKnobs::from_values(&ctx.env.knobs)?;
        let user = user_nets(ctx, &p.activity)?;
        let (user, saif, cells) = annotated_nets(ctx, user)?;
        let mut t = timer_without_model(ctx)?;
        let list: Vec<(u16, String)> = {
            let all: Vec<&str> = t.scenarios().iter().map(|s| s.name.as_str()).collect();
            match &p.scenario {
                Some(n) => match all.iter().position(|s| s == n) {
                    Some(i) => vec![(u16::try_from(i).unwrap_or(u16::MAX), n.clone())],
                    None => {
                        return Err(Diagnostic::new(
                            crate::codes::UNKNOWN_POWER_SCENARIO,
                            format!(
                                "the scenario `{n}` does not exist; the design has: {}",
                                all.join(", ")
                            ),
                        ));
                    }
                },
                None => all
                    .iter()
                    .enumerate()
                    .map(|(i, n)| (u16::try_from(i).unwrap_or(u16::MAX), (*n).to_owned()))
                    .collect(),
            }
        };
        let snap = ctx.db.snapshot();
        let phase = ctx.env.live.phase("power");
        let (act, notes) = sc_power::propagate_uniform(
            &t,
            &snap,
            &knobs,
            &user,
            p.uniform.map(|u| (u.density, u.prob)),
            &ctx.env.job,
        )?;
        for n in notes {
            ctx.env.emit(n);
        }
        let act = act.with_cell_counts(cells);
        let share = act.share();
        if let Some(path) = &p.nets_out {
            write_nets(&snap, &act, path)?;
        }
        let mut scenarios = Vec::with_capacity(list.len());
        for (i, name) in list {
            let (rep, notes) =
                sc_power::analyse(&mut t, sc_timing::Scenario(i), &snap, &act, &ctx.env.job)?;
            for n in notes {
                ctx.env.emit(n);
            }
            if !act.cell_counts().is_empty() && scenarios.is_empty() {
                let (l, i) = Group::ALL.iter().fold((0.0, 0.0), |(l, i), g| {
                    let c = rep.counted.get(g).copied().unwrap_or_default();
                    (l + c.leakage_nw, i + c.internal_nw)
                });
                ctx.env.emit(Diagnostic::new(
                    sc_power::codes::COUNTS_IN_USE,
                    format!(
                        "the leakage states and the internal power groups of {} instances took \
                         their counts from the replay: {l:.3} nW of leakage and {i:.3} nW of \
                         internal power in the first scenario; the other parts take the \
                         probability model",
                        act.cell_counts().len()
                    ),
                ));
            }
            let d = &snap.design;
            let instances = if p.per_instance {
                rep.per_inst
                    .iter()
                    .map(|(inst, pw)| InstOut {
                        instance: d.names.get(d.insts.name.get(inst.raw()).raw()).to_string(),
                        power: power_out(pw),
                    })
                    .collect()
            } else {
                Vec::new()
            };
            scenarios.push(ScenarioOut {
                scenario: name,
                groups: Group::ALL
                    .iter()
                    .map(|g| {
                        let c = rep.counted.get(g).copied().unwrap_or_default();
                        GroupOut {
                            group: g.name().to_owned(),
                            power: power_out(&rep.groups.get(g).copied().unwrap_or_default()),
                            leakage_counted_nw: c.leakage_nw + 0.0,
                            internal_counted_nw: c.internal_nw + 0.0,
                        }
                    })
                    .collect(),
                total: power_out(&rep.total()),
                instances,
            });
        }
        drop(phase);
        // The metrics of the first scenario reported: `power.<group>.<part>_nw` for the five
        // groups and `power.total.<part>_nw`.
        if let Some(first) = scenarios.first() {
            let mut metric = |key: &str, p: &PowerOut| {
                for (part, v) in [
                    ("leakage", p.leakage_nw),
                    ("internal", p.internal_nw),
                    ("switching", p.switching_nw),
                    ("total", p.total_nw),
                ] {
                    ctx.env
                        .events
                        .metric(None, &format!("power.{key}.{part}_nw"), v);
                }
            };
            for (g, out) in Group::ALL.iter().zip(&first.groups) {
                metric(g.key(), &out.power);
            }
            metric("total", &first.total);
        }
        Ok(ReportOut {
            activity_share: SharesOut {
                default: share[0],
                clock: share[1],
                propagated: share[2],
                user: share[3],
                uniform: share[4],
                constant: share[5],
                annotated: share[6],
                simulated: share[7],
            },
            annotation: saif,
            scenarios,
        })
    }
}
