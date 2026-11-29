//! `timing.drc`: the design-rule check of the timer.
//!
//! Transition, capacitance and fanout per pin against the tighter of the SDC and the Liberty
//! limit. The timer is built without the buffered-net model whatever `timing.buffered` says, so
//! every net is checked with its real load and wire.

use sc_api::command::{Command, CommandKind, CommandMeta, Example, Stability};
use sc_api::diag::Diagnostic;
use sc_api::fact::Fact;
use sc_kernel::Ctx;
use sc_timing::cons::DrcClass;
use sc_timing::drc::{DrcNets, DrcRecord};
use sc_timing::{Rf, Timer};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::timer_without_model;
use sc_timing::ctx::KNOBS_NO_MODEL;

pub(super) fn add(reg: &mut dyn sc_api::command::Registry<sc_kernel::Ctx>) {
    reg.add(Box::new(DrcCmd));
}

/// The nets to check.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum NetsParam {
    /// Every net but the nets of the ideal clock network.
    #[default]
    All,
    /// The nets of the clock network only.
    Clock,
}

/// The parameters of `timing.drc`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DrcParams {
    /// The nets to check: `all` (the default) or `clock`.
    #[serde(default)]
    pub nets: NetsParam,
    /// The most violations the list holds per class, the worst ones (the largest value over the
    /// limit; equal ones in net order). Default 100 per class: enough to see what is wrong, and
    /// the size of the output does not grow with the design. The counts per class are those of
    /// all violations; `left_out` of a class says how many the list lacks. 0 lists none.
    #[serde(default = "default_max_violations")]
    pub max_violations: usize,
    /// The name of a scenario (`timing.scenarios`). Without it the first scenario is checked
    /// and, with more than one scenario, a note says so.
    #[serde(default)]
    pub scenario: Option<String>,
}

/// The counts of one class.
#[derive(Debug, Default, Serialize, JsonSchema)]
pub struct ClassCount {
    /// The pins that have a limit and a value.
    pub checked: u64,
    /// The pins above their limit, all of them.
    pub violations: u64,
    /// The violations of the class that `violations` does not list: `violations` less the
    /// number listed (`max_violations`).
    pub left_out: u64,
}

/// One violation.
#[derive(Debug, Serialize, JsonSchema)]
pub struct ViolationOut {
    /// The net.
    pub net: String,
    /// The pin: the driver for `capacitance` and `fanout`, the pin with the slew for
    /// `transition`.
    pub pin: String,
    /// `transition`, `capacitance` or `fanout`.
    pub class: String,
    /// `rise` or `fall` for `transition`, else `null`.
    pub edge: Option<String>,
    /// The value: ps, fF or fanout load.
    pub value: f64,
    /// The limit in the same unit.
    pub limit: f64,
    /// Where the limit comes from: `sdc_pin`, `sdc_clock`, `sdc_design`, `liberty_pin`,
    /// `liberty_default`, `fallback`, or for an input port the output pin of its driving cell,
    /// `driving_cell_pin` or `driving_cell_default`.
    pub source: String,
}

/// The output of `timing.drc`.
#[derive(Debug, Serialize, JsonSchema)]
pub struct DrcOut {
    /// The nets checked, `all` or `clock`.
    pub nets: String,
    /// Transition, in ps.
    pub transition: ClassCount,
    /// Capacitance, in fF.
    pub capacitance: ClassCount,
    /// Fanout load.
    pub fanout: ClassCount,
    /// The driver pins with no fanout limit.
    pub no_fanout_limit: u64,
    /// The nets of ideal networks that were not checked.
    pub ideal_nets: u64,
    /// The constant nets that were not checked.
    pub constant_nets: u64,
    /// The nets of the ideal clock network that were not checked (`nets = all`).
    pub clock_nets: u64,
    /// The pins with a transition limit and no slew from any source, which were not checked.
    pub no_slew: u64,
    /// The pins checked with a slew that a source no launch reaches gives or raises.
    pub untimed_slew: u64,
    /// The sink terminals of checked fanouts that counted 1 for lack of a `fanout_load`.
    pub assumed_fanout_loads: u64,
    /// The worst violations of each class, at most `max_violations` per class: the transition
    /// ones first, then capacitance and fanout; in a class the largest value over the limit
    /// first, equal ones in net order (the driver first, then the sinks).
    pub violations: Vec<ViolationOut>,
}

/// The indices of the `cap` largest excesses, the largest first, equal ones in index order. The
/// index order of the records is the net order, so the result does not depend on how the check
/// was split over threads. The work is linear in the number of records plus `cap log cap`.
pub(super) fn worst_first(excess: &[f64], cap: usize) -> Vec<usize> {
    let before = |a: &usize, b: &usize| excess[*b].total_cmp(&excess[*a]).then(a.cmp(b));
    let mut ix: Vec<usize> = (0..excess.len()).collect();
    if cap < ix.len() {
        if cap == 0 {
            return Vec::new();
        }
        ix.select_nth_unstable_by(cap - 1, before);
        ix.truncate(cap);
    }
    ix.sort_unstable_by(before);
    ix
}

/// The default of `max_violations`: a list of 100 per class is what a reader scrolls, the counts
/// say the rest, and the output stays the same size on a design of any size.
const DEFAULT_MAX_VIOLATIONS: usize = 100;

fn default_max_violations() -> usize {
    DEFAULT_MAX_VIOLATIONS
}

fn class_name(c: DrcClass) -> &'static str {
    match c {
        DrcClass::Transition => "transition",
        DrcClass::Capacitance => "capacitance",
        DrcClass::Fanout => "fanout",
    }
}

fn out_of(t: &Timer, r: &DrcRecord) -> ViolationOut {
    ViolationOut {
        net: t.net_name(r.net),
        pin: t.name(r.vertex),
        class: class_name(r.class).to_owned(),
        edge: r.edge.map(|e| {
            match e {
                Rf::Rise => "rise",
                Rf::Fall => "fall",
            }
            .to_owned()
        }),
        value: r.value + 0.0,
        limit: r.limit + 0.0,
        source: r.source.name().to_owned(),
    }
}

struct DrcCmd;

impl Command<Ctx> for DrcCmd {
    type Params = DrcParams;
    type Output = DrcOut;

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "timing.drc",
            "Check max transition, max capacitance and max fanout",
            CommandKind::Query,
            Stability::Experimental,
            KNOBS_NO_MODEL,
            &[],
        )
        .with_description(
            "Checks the slew of every pin, the load of every driver and the fanout of every driver against their limits and returns the pins that break one. The limit of a pin is the tighter of the SDC limits that apply to it (`set_max_transition`, `set_max_capacitance`, `set_max_fanout`; a pin or port, a clock with `-clock_path` or `-data_path`, or the design) and the Liberty limit of the pin (`max_transition`, `max_capacitance`, `max_fanout`, else the `default_*` of the library). Each violation names the net, the pin, the class, the edge for a transition, the value, the limit and where the limit comes from. The list holds the worst `max_violations` violations of each class (default 100), by value over the limit, equal ones in net order; the counts of a class are those of all its violations and `left_out` says how many the list lacks.\n\n\
            The transition is the late slew in ps at the driver and at each sink of a net. A slew needs no arrival: the check takes it from every source, also where no launch reaches (an input port without an input delay, through its driving cell or its input transition, and a register or latch behind one; `TIM0719`), and where such a slew meets the slew of the timer the larger one is checked; the timing of the design does not change. A pin with no slew from any source is not checked (`TIM0716`). An input port with `set_driving_cell` is checked against the limits of the output pin of that cell, and the warning names the cell. The capacitance is the load in fF that a driver sees, the larger edge. The fanout is the sum of the `fanout_load` of the sinks. A driver with no fanout limit is not checked for fanout (`TIM0711`). The check ignores `timing.buffered`: every net is checked with its real load. Nets of ideal networks (`set_ideal_network`) are skipped and counted (`TIM0712`), and so are constant nets (`TIM0713`) and, with `nets = all`, the nets of the ideal clock network (`TIM0714`: a clock pin has the slew 0 and the load of an ideal clock net is not checked); `nets = clock` checks those nets and only those, with their real loads.\n\n\
            The list is worst first within a class, the transition ones, then capacitance and fanout. One warning per class names the count and the worst violation (`TIM0708`, `TIM0709`, `TIM0710`). The check is that of one scenario (`timing.scenarios`): the one `scenario` names (an unknown name is `APP1425`), or without it the first one, which a note names when the design has more than one (`APP1426`). The command builds the timer from the committed design and changes nothing.",
        )
        .with_examples(const { &[
            Example::flow(
                "Check the design rules of a netlist",
                r#"[knobs.diag.policy]
TIM0303 = "allow"
TIM0304 = "allow"
TIM0711 = "allow"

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
path = "drc"
command = "timing.drc"
params = {}
"#,
            ),
        ]})
        .with_see_also(&["timing.report", "timing.slack"])
        .with_diagnostics(&[
            "TIM0708", "TIM0709", "TIM0710", "TIM0711", "TIM0712", "TIM0713", "TIM0714", "TIM0715", "TIM0716", "TIM0719", "TIM0720", "TIM0303", "TIM0405", "TIM0406", "TIM0407", "TIM0409", "TIM0410", "TIM0419", "TIM0404", "APP1425", "APP1426",
        ])
        .with_plain_strings(&["scenario"])
        .with_phases(&["build", "update"])
        .with_facts(&[Fact::Library, Fact::Netlist, Fact::Constraints], &[], &[])
    }

    fn run(&self, ctx: &mut Ctx, p: DrcParams) -> Result<DrcOut, Diagnostic> {
        let mut t = timer_without_model(ctx)?;
        let nets = match p.nets {
            NetsParam::All => DrcNets::All,
            NetsParam::Clock => DrcNets::Clock,
        };
        let sc = if p.scenario.is_some() {
            super::scenario_of(&t, p.scenario.as_deref())?
        } else {
            sc_timing::ctx::note_first_scenario(ctx, "timing.drc");
            sc_timing::Scenario(0)
        };
        let rep = t.drc_ready(sc)?.ready().design_rules(nets);
        for d in t.drc_diagnostics(&rep) {
            ctx.env.emit(d);
        }
        // The worst of each class, by index in the net order of `rep.records`.
        let mut listed: Vec<&DrcRecord> = Vec::new();
        let mut left_out = [0_u64; 3];
        for (i, c) in [
            DrcClass::Transition,
            DrcClass::Capacitance,
            DrcClass::Fanout,
        ]
        .into_iter()
        .enumerate()
        {
            let of_class: Vec<&DrcRecord> = rep.of(c).collect();
            let excess: Vec<f64> = of_class.iter().map(|r| r.excess()).collect();
            let worst = worst_first(&excess, p.max_violations);
            left_out[i] = (of_class.len() - worst.len()) as u64;
            listed.extend(worst.into_iter().map(|j| of_class[j]));
        }
        let count = |c: DrcClass, i: usize| ClassCount {
            checked: rep.checked[i],
            violations: rep.of(c).count() as u64,
            left_out: left_out[i],
        };
        Ok(DrcOut {
            nets: match p.nets {
                NetsParam::All => "all",
                NetsParam::Clock => "clock",
            }
            .to_owned(),
            transition: count(DrcClass::Transition, 0),
            capacitance: count(DrcClass::Capacitance, 1),
            fanout: count(DrcClass::Fanout, 2),
            no_fanout_limit: rep.no_fanout_limit,
            ideal_nets: rep.ideal_nets,
            constant_nets: rep.constant_nets,
            clock_nets: rep.clock_nets,
            no_slew: rep.no_slew,
            untimed_slew: rep.untimed_slew,
            assumed_fanout_loads: rep.assumed_fanout_loads,
            violations: listed.into_iter().map(|r| out_of(&t, r)).collect(),
        })
    }
}
