//! `route.antenna_check`: the antenna ratios of the routed nets against the layer rules, by
//! `sc-drc`.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use craft_api::command::{Command, CommandKind, CommandMeta, Example, Stability};
use craft_api::diag::Diagnostic;
use craft_api::fact::Fact;
use craft_format::IO0002;
use craft_kernel::Ctx;
use sc_drc::antenna::{self, Kind, Ratio, Row};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::check::{RequireParam, layer_name};

pub(super) fn add(reg: &mut dyn craft_api::command::Registry<craft_kernel::Ctx>) {
    reg.add(Box::new(AntennaCheckCmd));
}

/// The parameters of `route.antenna_check`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AntennaCheckParams {
    /// Whether violations fail the step (`clean`) or are only reported (`report`). There is no
    /// default.
    pub require: RequireParam,
    /// A file for every violation, one line each: code, kind, net, layer, oxide model, gate, the
    /// ratio and the limit. A viewer server writes no file.
    #[serde(default)]
    pub violations_out: Option<String>,
    /// A file for the ratios of every net, layer, oxide model and gate: partial and cumulative
    /// area and side area ratio with their limits, sorted by net name, layer, model and gate.
    #[serde(default)]
    pub ratios_out: Option<String>,
}

/// The violations of one kind.
#[derive(Debug, Serialize, JsonSchema)]
pub struct KindCount {
    /// The diagnostic code.
    pub code: String,
    /// The kind of violation.
    pub kind: String,
    /// The violations.
    pub count: u64,
    /// The violations per layer, by layer name.
    pub layers: BTreeMap<String, u64>,
}

/// The figures of one layer.
#[derive(Debug, Serialize, JsonSchema)]
pub struct LayerFigure {
    /// The layer name.
    pub layer: String,
    /// The violations on the layer.
    pub violations: u64,
    /// The largest ratio over its limit on the layer (above 1 is a violation); 0 when no
    /// ratio on the layer has a limit.
    pub worst_ratio_over_limit: f64,
}

/// The output of `route.antenna_check`.
#[derive(Debug, Serialize, JsonSchema)]
pub struct AntennaCheckOut {
    /// The nets with regular wiring that were checked.
    pub nets_checked: u64,
    /// Of them, the nets with no gate on any layer.
    pub nets_without_gates: u64,
    /// The violations (one per gate, layer, oxide model and kind).
    pub violations: u64,
    /// The kinds with violations, in code order.
    pub kinds: Vec<KindCount>,
    /// The layers with a ratio or a violation, in library order.
    pub layers: Vec<LayerFigure>,
}

struct AntennaCheckCmd;

/// A name for a row: net, gate.
fn names(d: &craft_db::Design, libs: &craft_db::LibSet, r: &Row) -> (String, String) {
    let net = sc_io::def::write::net_name(d, craft_core::id::NetId::new(r.net))
        .unwrap_or_else(|_| format!("net#{}", r.net));
    (net, antenna::gate_name(d, libs, r.inst, r.pin))
}

fn cut_layer(libs: &craft_db::LibSet, l: u16) -> bool {
    libs.layers()
        .get(usize::from(l))
        .is_some_and(|x| x.kind == craft_db::library::LayerKind::Cut)
}

/// `x` with `-0.0` written as `0`.
fn z(x: f64) -> f64 {
    if x == 0.0 { 0.0 } else { x }
}

/// A ratio and its limit; `-` for a ratio the layer does not have and for no limit (0 in the
/// rules).
fn ratio_text(r: Option<Ratio>) -> String {
    match r {
        None => "-\t-".to_owned(),
        Some(r) if r.limit == 0.0 => format!("{}\t-", z(r.actual)),
        Some(r) => format!("{}\t{}", z(r.actual), z(r.limit)),
    }
}

/// The file of `violations_out`, sorted by net name, layer, model, gate and kind.
fn violations_text(d: &craft_db::Design, libs: &craft_db::LibSet, rows: &[Row]) -> String {
    let mut lines: Vec<(String, u16, u8, String, Kind, String)> = Vec::new();
    for r in rows {
        let (net, gate) = names(d, libs, r);
        for (k, ratio) in antenna::violations_of(r, cut_layer(libs, r.layer)) {
            let line = format!(
                "{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}",
                k.code().as_str(),
                k.name(),
                net,
                layer_name(libs, r.layer),
                r.oxide,
                gate,
                z(ratio.actual),
                z(ratio.limit),
                z(ratio.excess())
            );
            lines.push((net.clone(), r.layer, r.oxide, gate.clone(), k, line));
        }
    }
    craft_kernel::sort_by(&mut lines, |a, b| {
        (&a.0, a.1, a.2, &a.3, a.4).cmp(&(&b.0, b.1, b.2, &b.3, b.4))
    });
    let mut t = String::from("code\tkind\tnet\tlayer\toxide\tgate\tratio\tlimit\tover_limit\n");
    for l in lines {
        t.push_str(&l.5);
        t.push('\n');
    }
    t
}

/// The file of `ratios_out`, sorted by net name, layer, model and gate.
fn ratios_text(d: &craft_db::Design, libs: &craft_db::LibSet, rows: &[Row]) -> String {
    let mut lines: Vec<(String, u16, u8, String, String)> = rows
        .iter()
        .map(|r| {
            let (net, gate) = names(d, libs, r);
            let line = format!(
                "{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}",
                net,
                layer_name(libs, r.layer),
                r.oxide,
                gate,
                z(r.gate_um2),
                z(r.diff_um2),
                ratio_text(Some(r.par)),
                ratio_text(r.psr),
                ratio_text(Some(r.car)),
                ratio_text(r.csr),
            );
            (net, r.layer, r.oxide, gate, line)
        })
        .collect();
    craft_kernel::sort_by(&mut lines, |a, b| {
        (&a.0, a.1, a.2, &a.3).cmp(&(&b.0, b.1, b.2, &b.3))
    });
    let mut t = String::from(
        "net\tlayer\toxide\tgate\tgate_um2\tdiff_um2\tpar\tpar_limit\tpsr\tpsr_limit\tcar\tcar_limit\tcsr\tcsr_limit\n",
    );
    for l in lines {
        t.push_str(&l.4);
        t.push('\n');
    }
    t
}

impl Command<Ctx> for AntennaCheckCmd {
    type Params = AntennaCheckParams;
    type Output = AntennaCheckOut;

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "route.antenna_check",
            "Check the antenna ratios of the routed nets",
            CommandKind::Query,
            Stability::Experimental,
            &[],
            &[],
        )
        .with_outputs(&["violations_out", "ratios_out"])
        .with_phases(&["gather", "check"])
        .with_description(
            "Checks the regular wiring of the design against the antenna rules of the library. For each net, oxide model and layer, bottom up, the partial net is the metal and cuts of the net up to the layer that connect to the gate; its partial area ratio is the area of its metal on the layer (the exact union, with the partial areas of the pins) times the area factor over the gate area of the pins it touches, its side area ratio the perimeter of the union times the layer thickness over the same gate area, and the cumulative ratios add the partial ratios of a gate up the stack (cuts count with `ANTENNACUMROUTINGPLUSCUT`). The limit is the plain ratio of the layer when the partial net has no diffusion area, and the `PWL` diffusion ratio at its diffusion area otherwise. Gates are input pins with a gate area; top-level pins are not gates. Violations are partial area (`DRC0201`), partial side area (`DRC0202`), cumulative area (`DRC0203`), cumulative side area (`DRC0204`), and the cut layer forms of the area ratios (`DRC0205`, `DRC0206`). Special wiring is not checked.\n\n\
            `require` is `clean` or `report`. With `clean`, each kind with violations is one error with its count and the first gates. With `report`, one note `DRC0290` gives the counts and the step succeeds. `violations_out` writes every violation and `ratios_out` the ratios of every gate on every layer. It changes nothing.",
        )
        .with_examples(const { &[Example::script(
            "Check the antenna ratios of a routed DEF",
            r"lib.load -corner tt -sclib out/help/hd.sclib -label load
io.read_placed_def -def bench/reference/routed-def/routed.def -label place
route.antenna_check -require report -label antenna
",
        )]})
        .with_see_also(&["route.check"])
        .with_diagnostics(&[
            "DRC0201", "DRC0202", "DRC0203", "DRC0204", "DRC0205", "DRC0206", "DRC0210",
            "DRC0211", "DRC0212", "DRC0213", "DRC0214", "DRC0215", "DRC0216", "DRC0217", "DRC0290", "DRC0103", "DRC0104", "DRC0105", "IO0002",
            "KRN0002", "KRN0003",
        ])
        .with_facts(&[Fact::Library, Fact::Netlist, Fact::Floorplan], &[], &[])
    }

    #[allow(
        clippy::too_many_lines,
        clippy::many_single_char_names,
        reason = "the check, the files, the counts and the report in order"
    )]
    fn run(&self, ctx: &mut Ctx, p: AntennaCheckParams) -> Result<AntennaCheckOut, Diagnostic> {
        let snap = ctx.db.snapshot();
        let d = &snap.design;
        let Some(libs) = d.libs.as_deref() else {
            return Err(Diagnostic::new(
                sc_drc::codes::NO_LIBRARY,
                "the design has no library set",
            ));
        };
        let job = ctx.env.job.clone();
        let g = {
            let _p = ctx.env.live.phase("gather");
            antenna::gather(d, libs, &job)?
        };
        let keep_all = p.ratios_out.is_some();
        let c = {
            let _p = ctx.env.live.phase("check");
            antenna::check(&g, keep_all, &job)?
        };
        for n in &c.notes {
            ctx.env.emit(n.clone());
        }
        let write = |path: &str, text: String| {
            std::fs::write(path, text)
                .map_err(|e| Diagnostic::new(IO0002, format!("cannot write {path}: {e}")))
        };
        if let Some(path) = &p.violations_out {
            write(path, violations_text(d, libs, &c.rows))?;
        }
        if let Some(path) = &p.ratios_out {
            write(path, ratios_text(d, libs, &c.rows))?;
        }
        let mut kinds = Vec::new();
        for k in Kind::ALL {
            let i = k.index();
            let layers: BTreeMap<String, u64> = c
                .counts
                .iter()
                .enumerate()
                .filter(|(_, n)| n[i] > 0)
                .map(|(l, n)| (layer_name(libs, u16::try_from(l).unwrap_or(u16::MAX)), n[i]))
                .collect();
            let count: u64 = layers.values().sum();
            if count > 0 {
                kinds.push(KindCount {
                    code: k.code().as_str().to_owned(),
                    kind: k.name().to_owned(),
                    count,
                    layers,
                });
            }
        }
        let violations: u64 = kinds.iter().map(|k| k.count).sum();
        let layers: Vec<LayerFigure> = c
            .counts
            .iter()
            .zip(&c.worst)
            .enumerate()
            .filter(|(_, (n, w))| n.iter().sum::<u64>() > 0 || **w > 0.0)
            .map(|(l, (n, w))| LayerFigure {
                layer: layer_name(libs, u16::try_from(l).unwrap_or(u16::MAX)),
                violations: n.iter().sum(),
                worst_ratio_over_limit: *w,
            })
            .collect();
        #[allow(clippy::cast_precision_loss, reason = "counts")]
        {
            ctx.env
                .events
                .metric(None, "route.antenna_check.violations", violations as f64);
            ctx.env
                .events
                .metric(None, "route.antenna_check.nets", c.nets_checked as f64);
        }
        if p.require == RequireParam::Clean {
            // The first gates of each kind, in row order.
            let mut first: BTreeMap<Kind, Vec<String>> = BTreeMap::new();
            for r in &c.rows {
                for (k, ratio) in antenna::violations_of(r, cut_layer(libs, r.layer)) {
                    let f = first.entry(k).or_default();
                    if f.len() < 5 {
                        let (net, gate) = names(d, libs, r);
                        f.push(format!(
                            "net {net} {} oxide{} gate {gate} {:.6} > {:.6}",
                            layer_name(libs, r.layer),
                            r.oxide,
                            ratio.actual,
                            ratio.limit
                        ));
                    }
                }
            }
            for (k, list) in first {
                let count = kinds
                    .iter()
                    .find(|x| x.code == k.code().as_str())
                    .map_or(0, |x| x.count);
                ctx.env.emit(Diagnostic::new(
                    k.code(),
                    format!(
                        "{count} {} violations; first: {}",
                        k.name(),
                        list.join("; ")
                    ),
                ));
            }
        } else if violations > 0 {
            let mut counts = String::new();
            for (i, k) in kinds.iter().enumerate() {
                let _ = write!(
                    counts,
                    "{}{} {}",
                    if i > 0 { ", " } else { "" },
                    k.count,
                    k.kind
                );
            }
            ctx.env.emit(Diagnostic::new(
                sc_drc::codes::ANTENNA_REPORT,
                format!("{violations} antenna violations: {counts}"),
            ));
        }
        Ok(AntennaCheckOut {
            nets_checked: c.nets_checked,
            nets_without_gates: c.nets_without_gates,
            violations,
            kinds,
            layers,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{Ratio, ratio_text};

    #[test]
    fn no_limit_and_no_ratio_are_dashes() {
        let ratio = |actual, limit| Some(Ratio { actual, limit });
        assert_eq!(ratio_text(ratio(1.5, 400.0)), "1.5\t400");
        assert_eq!(ratio_text(ratio(1.5, 0.0)), "1.5\t-");
        assert_eq!(ratio_text(ratio(-0.0, 0.0)), "0\t-");
        assert_eq!(ratio_text(None), "-\t-");
    }
}
