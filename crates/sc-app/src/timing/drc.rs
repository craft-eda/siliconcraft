//! `timing.drc`: the design-rule check of the timer.
//!
//! Transition, capacitance and fanout per pin against the tighter of the SDC and the Liberty
//! limit. The timer is built without the buffered-net model whatever `timing.buffered` says, so
//! every net is checked with its real load and wire.

use sc_api::command::{Command, CommandKind, CommandMeta, Example, Registry as _, Stability};
use sc_api::diag::Diagnostic;
use sc_api::fact::Fact;
use sc_kernel::Ctx;
use sc_timing::cons::DrcClass;
use sc_timing::drc::{DrcNets, DrcRecord};
use sc_timing::{Rf, Timer};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::{KNOBS_NO_MODEL, timer_without_model};
use crate::registry::Registry;

pub(super) fn add(reg: &mut Registry) {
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
}

/// The counts of one class.
#[derive(Debug, Default, Serialize, JsonSchema)]
pub struct ClassCount {
    /// The pins that have a limit and a value.
    pub checked: u64,
    /// The pins above their limit.
    pub violations: u64,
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
    /// The violations, in net order, the driver first, then the sinks.
    pub violations: Vec<ViolationOut>,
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
            "Checks the slew of every pin, the load of every driver and the fanout of every driver against their limits and returns the pins that break one. The limit of a pin is the tighter of the SDC limits that apply to it (`set_max_transition`, `set_max_capacitance`, `set_max_fanout`; a pin or port, a clock with `-clock_path` or `-data_path`, or the design) and the Liberty limit of the pin (`max_transition`, `max_capacitance`, `max_fanout`, else the `default_*` of the library). Each violation names the net, the pin, the class, the edge for a transition, the value, the limit and where the limit comes from.\n\n\
            The transition is the late slew in ps at the driver and at each sink of a net. A slew needs no arrival: the check takes it from every source, also where no launch reaches (an input port without an input delay, through its driving cell or its input transition, and a register or latch behind one; `TIM0719`), and where such a slew meets the slew of the timer the larger one is checked; the timing of the design does not change. A pin with no slew from any source is not checked (`TIM0716`). An input port with `set_driving_cell` is checked against the limits of the output pin of that cell, and the warning names the cell. The capacitance is the load in fF that a driver sees, the larger edge. The fanout is the sum of the `fanout_load` of the sinks. A driver with no fanout limit is not checked for fanout (`TIM0711`). The check ignores `timing.buffered`: every net is checked with its real load. Nets of ideal networks (`set_ideal_network`) are skipped and counted (`TIM0712`), and so are constant nets (`TIM0713`) and, with `nets = all`, the nets of the ideal clock network (`TIM0714`: a clock pin has the slew 0 and the load of an ideal clock net is not checked); `nets = clock` checks those nets and only those, with their real loads.\n\n\
            Violations are in net order. One warning per class names the count and the worst violation (`TIM0708`, `TIM0709`, `TIM0710`). The command builds the timer from the committed design and changes nothing.",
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
            "TIM0708", "TIM0709", "TIM0710", "TIM0711", "TIM0712", "TIM0713", "TIM0714", "TIM0715", "TIM0716", "TIM0719", "TIM0720", "TIM0303", "TIM0405", "TIM0406", "TIM0407", "TIM0409", "TIM0410", "TIM0419", "TIM0404",
        ])
        .with_phases(&["build", "update"])
        .with_facts(&[Fact::Library, Fact::Netlist, Fact::Constraints], &[], &[])
    }

    fn run(&self, ctx: &mut Ctx, p: DrcParams) -> Result<DrcOut, Diagnostic> {
        let mut t = timer_without_model(ctx)?;
        let nets = match p.nets {
            NetsParam::All => DrcNets::All,
            NetsParam::Clock => DrcNets::Clock,
        };
        let rep = t.drc_ready()?.design_rules(nets);
        for d in t.drc_diagnostics(&rep) {
            ctx.env.emit(d);
        }
        let count = |c: DrcClass, i: usize| ClassCount {
            checked: rep.checked[i],
            violations: rep.of(c).count() as u64,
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
            violations: rep.records.iter().map(|r| out_of(&t, r)).collect(),
        })
    }
}
