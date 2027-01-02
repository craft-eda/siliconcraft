//! `power.replay`: the activity of every net from an RTL trace, by zero-delay evaluation of the
//! netlist (`sc_replay`), stored as the activity annotation of the design.
//!
//! The command opens the trace, pairs the ports and flops of the top module with the trace bits
//! under the scope (the register name rule and the packed-array layout), replays the cycles at
//! the rising edges of the clock, reports every class with its count and first names, and stores
//! the toggles and the time at 1 of the simulated nets as the annotation of kind `replay`, where
//! `power.report` finds it. It stores nothing when it fails.

use std::sync::Arc;

use craft_api::command::{Command, CommandKind, CommandMeta, Example, Stability};
use craft_api::diag::Diagnostic;
use craft_api::fact::Fact;
use craft_kernel::Ctx;
use sc_power::annotation::SourceKind;
use sc_replay::{NetClass, Netlist, Params, Replay};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

pub(super) fn add(reg: &mut dyn craft_api::command::Registry<craft_kernel::Ctx>) {
    reg.add(Box::new(ReplayCmd));
}

/// The parameters of `power.replay`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ReplayParams {
    /// The VCD or FST file of an RTL simulation. The format is found from the content.
    pub waveform: String,
    /// The scope in the file whose subtree is the top module of the netlist, with `/` between
    /// the names (`tb/dut`). The ports and registers of the netlist are the signals of that
    /// scope, by name.
    pub scope: String,
    /// The sampling clock: the name of a one-bit signal directly in the scope, which is also the
    /// name of the clock port of the top module. Its rising edges are the cycles.
    pub clock: String,
    /// The first time of an edge to replay, in ticks of the file. Default 0.
    #[serde(default)]
    pub begin: Option<u64>,
    /// The last time of an edge to replay, in ticks of the file. Default the end of the file.
    #[serde(default)]
    pub end: Option<u64>,
    /// The share of the nets of the top module that must be simulated, from 0 to 1. A replay
    /// below it fails and stores nothing. Without it, a share below one half is a warning.
    #[serde(default)]
    pub min_simulated_share: Option<f64>,
    /// The memory the replay may take, in MB (the tables of the nets, the graph, the names of the
    /// trace bits, the values of one block and the budget of the reader of the trace). The budget
    /// of the reader, then the words per net of a block, are lowered to fit; a replay that does
    /// not fit at one word and the smallest budget fails. Default 1024.
    #[serde(default)]
    pub memory_mb: Option<u64>,
    /// Count the cycles each leakage state held and the edges each internal power group applied
    /// to, for the cells whose pins the replay knows (default true). The counts are stored with
    /// the activity and `power.report` takes the leakage and internal power of those parts from
    /// them. They are no nodes of the graph: the counters and the programs of the counted
    /// instances cost memory and time in proportion to the cells (the bound of `memory_mb`
    /// includes them), so `false` gives a replay of the nets alone, which is smaller and faster.
    #[serde(default)]
    pub cell_counts: Option<bool>,
}

/// A class with its count and first names.
#[derive(Debug, Serialize, JsonSchema)]
pub struct CountOut {
    /// How many.
    pub count: u64,
    /// The first names, at most five.
    pub first: Vec<String>,
}

fn count_out(c: &sc_replay::mapping::Class) -> CountOut {
    CountOut {
        count: c.n as u64,
        first: c.first.clone(),
    }
}

/// The window that was replayed.
#[derive(Debug, Serialize, JsonSchema)]
pub struct ReplayWindow {
    /// The cycles replayed (rising edges of the clock in the window).
    pub cycles: u64,
    /// The time of the first edge, in ticks of the file.
    pub first_edge: u64,
    /// The time of the last edge, in ticks of the file.
    pub last_edge: u64,
    /// One tick in femtoseconds.
    pub tick_fs: u64,
    /// The mean time of one cycle in ns, from the first to the last edge.
    pub period_ns: f64,
    /// The cycles times the period, in ns: the duration the densities are over.
    pub duration_ns: f64,
    /// The words per net of a block: a block holds 64 times this many cycles.
    pub words: u64,
}

/// The pairing of the flops of the netlist with the registers of the trace.
#[derive(Debug, Serialize, JsonSchema)]
pub struct FlopsOut {
    /// The flops of the netlist.
    pub total: u64,
    /// Flops paired by name with one trace bit.
    pub matched: u64,
    /// Flops of an array register paired by the packed-array layout (`RPL0001`).
    pub packed: CountOut,
    /// Flops that share a register bit with another flop; all of them take its value.
    pub duplicated: CountOut,
    /// Flops whose register name more than one trace bit holds.
    pub ambiguous: CountOut,
    /// Flops whose register is in the trace but this bit is not.
    pub bit_absent: CountOut,
    /// Flops of an array register whose vector does not fit the layout.
    pub array_unfit: CountOut,
    /// Flops whose register is not in the trace.
    pub register_absent: CountOut,
    /// Flops whose name is no register name.
    pub unreadable: CountOut,
    /// The latches, clock gates and clock cells with no next state, by kind.
    pub other_sequential: Vec<KindOut>,
}

/// One kind of other sequential cell.
#[derive(Debug, Serialize, JsonSchema)]
pub struct KindOut {
    /// What the library says the cells are.
    pub kind: String,
    /// The cells.
    pub cells: CountOut,
}

/// The bits of the trace under the scope.
#[derive(Debug, Serialize, JsonSchema)]
pub struct TraceOut {
    /// The bits under the scope.
    pub bits: u64,
    /// The bits paired with a flop.
    pub matched_to_flop: u64,
    /// Bits whose name more than one bit or flop claims.
    pub ambiguous: CountOut,
    /// Unpaired bits of a register with flops, constant in the window.
    pub constant: CountOut,
    /// Unpaired bits of a register with flops that toggle in the window.
    pub toggling: CountOut,
    /// Unpaired bits named `*_q` with no flop of that register.
    pub register_named: CountOut,
    /// Every other unpaired bit.
    pub not_register: CountOut,
    /// Bits whose name does not start with the scope, left out.
    pub unnamed: CountOut,
    /// Bits of the elements of an unpacked array, read as `name[element][bit]`.
    pub unpacked_array: CountOut,
    /// The bits of variables outside the scope.
    pub outside_scope: u64,
    /// The variables under the scope that are no bit vectors, by kind.
    pub not_bits: Vec<KindCount>,
}

/// A kind of variable and its count.
#[derive(Debug, Serialize, JsonSchema)]
pub struct KindCount {
    /// `real`, `string` or `event`.
    pub kind: String,
    /// How many.
    pub count: u64,
}

/// The ports of the top module.
#[derive(Debug, Serialize, JsonSchema)]
pub struct PortsOut {
    /// The port bits.
    pub total: u64,
    /// The port bits with a bit of the same name in the scope.
    pub matched: u64,
    /// The port bits with no bit of that name in the scope.
    pub unmatched: CountOut,
    /// The port bits whose name more than one bit of the scope holds.
    pub ambiguous: CountOut,
}

/// One class of nets.
#[derive(Debug, Serialize, JsonSchema)]
pub struct NetClassOut {
    /// The class: `simulated`, `clock`, `other_clock`, `unmatched_port`, `unmatched_register`,
    /// `other_sequential`, `open_input`, `propagated`, `loop`, `no_function`, `three_state`,
    /// `undriven` or `multi_driver`.
    pub class: String,
    /// What the class means.
    pub about: String,
    /// The nets.
    pub nets: CountOut,
}

/// The nets of the top module by class.
#[derive(Debug, Serialize, JsonSchema)]
pub struct NetsOut {
    /// The nets of the top module.
    pub total: u64,
    /// Every net is in exactly one class.
    pub classes: Vec<NetClassOut>,
    /// The share of nets that are simulated, from 0 to 1.
    pub simulated_share: f64,
    /// The share of nets of the clock network.
    pub clock_share: f64,
    /// The share of the nets that are neither simulated nor of the clock: they take probabilistic
    /// propagation from the simulated ones (or the clock constraints, for another clock).
    pub other_share: f64,
}

/// The samples at X, Z or with no value.
#[derive(Debug, Serialize, JsonSchema)]
pub struct UnknownOut {
    /// The trace bits with such samples.
    pub bits: u64,
    /// The samples (bit and cycle); each took the value of the cycle before.
    pub samples: u64,
    /// The samples in the first cycle, which has none before and took 0.
    pub first_cycle: u64,
    /// The first bits.
    pub first: Vec<String>,
}

/// One class of parts of cells that are not counted.
#[derive(Debug, Serialize, JsonSchema)]
pub struct PartClassOut {
    /// The class: `state`, `latch`, `pin`, `clock`, `no_clock`, `too_large` or `inout`.
    pub class: String,
    /// What the class means.
    pub about: String,
    /// The parts, and the first instances.
    pub parts: CountOut,
}

/// What the replay counted for the cells: the cycles each leakage state held and the edges each
/// internal power group applied to, which `power.report` takes the leakage and internal power
/// of those parts from.
#[derive(Debug, Serialize, JsonSchema)]
pub struct CountedOut {
    /// The instances with at least one counted part.
    pub instances: u64,
    /// The counted leakage parts (one per cell with conditional leakage groups).
    pub leakage_parts: u64,
    /// The counted internal power parts (one per pin with groups).
    pub pin_parts: u64,
    /// The parts of cells with power data, counted or not.
    pub parts: u64,
    /// The parts that are not counted, by class; each takes the probability model.
    pub not_counted: Vec<PartClassOut>,
    /// All output changes of the counted parts.
    pub output_changes: u64,
    /// The output changes for which more than one pin was decisive in the cycle, so their energy
    /// was shared equally over those pins (`RPL0055`); `output_changes` is the total they are
    /// a part of.
    pub multi_changes: CountOut,
    /// The output changes of sequential cells in a cycle where an asynchronous clear or preset
    /// held (`RPL0059`): they are no clock events and give no internal power.
    pub async_changes: CountOut,
    /// The nets that carry a pulse: the clock port, and what buffers and clock gates carry.
    pub pulse_nets: u64,
    /// The clock gates whose output has a pulse, so that the registers behind them are counted.
    pub pulsed_gates: u64,
    /// The output changes no internal power group applies to (`RPL0056`).
    pub unmatched_changes: CountOut,
}

/// The memory of the replay.
#[derive(Debug, Serialize, JsonSchema)]
pub struct MemoryOut {
    /// The bound on the memory at the words per net used, in bytes.
    pub bound_bytes: u64,
    /// The limit, in bytes.
    pub limit_bytes: u64,
}

/// The output of `power.replay`.
#[derive(Debug, Serialize, JsonSchema)]
pub struct ReplayOut {
    /// The trace.
    pub waveform: String,
    /// The format found from the content: `vcd` or `fst`.
    pub format: String,
    /// The scope.
    pub scope: String,
    /// The clock.
    pub clock: String,
    /// The window and the cycles.
    pub window: ReplayWindow,
    /// The flops.
    pub flops: FlopsOut,
    /// The trace bits.
    pub trace: TraceOut,
    /// The ports.
    pub ports: PortsOut,
    /// The nets.
    pub nets: NetsOut,
    /// The samples at X or Z.
    pub unknown_samples: UnknownOut,
    /// The counts of the cells.
    pub counted: CountedOut,
    /// The memory.
    pub memory: MemoryOut,
}

fn counted_out(r: &Replay, nl: &Netlist<'_>) -> CountedOut {
    let c = r.counted_report(nl);
    let names = |first: &[u32]| first.iter().map(|&k| nl.inst_name(k as usize)).collect();
    CountedOut {
        instances: c.instances,
        leakage_parts: c.leakage_parts,
        pin_parts: c.pin_parts,
        parts: r.plan.counted.total(),
        not_counted: sc_replay::plan::PartClass::ALL
            .iter()
            .zip(&r.plan.counted.folds)
            .map(|(k, f)| PartClassOut {
                class: k.name().to_owned(),
                about: k.about().to_owned(),
                parts: CountOut {
                    count: f.count,
                    first: f.first.iter().map(|&i| nl.inst_name(i as usize)).collect(),
                },
            })
            .collect(),
        output_changes: c.changes,
        multi_changes: CountOut {
            count: c.multi,
            first: names(&c.multi_first),
        },
        async_changes: CountOut {
            count: c.asynchronous,
            first: names(&c.asynchronous_first),
        },
        pulse_nets: r.plan.pulse_nets,
        pulsed_gates: r.plan.gates,
        unmatched_changes: CountOut {
            count: c.unmatched,
            first: names(&c.unmatched_first),
        },
    }
}

#[allow(
    clippy::cast_precision_loss,
    reason = "counts of nets are far below 2^52"
)]
fn out(p: &ReplayParams, format: &str, r: &Replay, nl: &Netlist<'_>, limit: u64) -> ReplayOut {
    let m = &r.mapping;
    let total = nl.nets.len() as u64;
    let share = |c: NetClass| r.plan.folds[c.index()].count as f64 / total.max(1) as f64;
    let (sim, clock) = (share(NetClass::Simulated), share(NetClass::Clock));
    ReplayOut {
        waveform: p.waveform.clone(),
        format: format.to_owned(),
        scope: p.scope.clone(),
        clock: p.clock.clone(),
        window: ReplayWindow {
            cycles: r.cycles,
            first_edge: r.first_edge,
            last_edge: r.last_edge,
            tick_fs: r.tick_fs,
            period_ns: r.period_ticks * r.tick_fs as f64 / 1e6,
            duration_ns: r.duration_ticks() * r.tick_fs as f64 / 1e6,
            words: r.words as u64,
        },
        flops: FlopsOut {
            total: m.flops as u64,
            matched: m.matched as u64,
            packed: count_out(&m.packed),
            duplicated: count_out(&m.duplicated),
            ambiguous: count_out(&m.ambiguous),
            bit_absent: count_out(&m.bit_absent),
            array_unfit: count_out(&m.array_unfit),
            register_absent: count_out(&m.register_absent),
            unreadable: count_out(&m.unreadable),
            other_sequential: m
                .other_seq
                .iter()
                .map(|(k, c)| KindOut {
                    kind: (*k).to_owned(),
                    cells: count_out(c),
                })
                .collect(),
        },
        trace: TraceOut {
            bits: m.trace_bits as u64,
            matched_to_flop: m.trace_matched as u64,
            ambiguous: count_out(&m.trace_ambiguous),
            constant: count_out(&m.bit_constant),
            toggling: count_out(&m.bit_toggles),
            register_named: count_out(&m.register_named),
            not_register: count_out(&m.not_register),
            unnamed: count_out(&r.trace.unnamed),
            unpacked_array: count_out(&r.trace.unpacked),
            outside_scope: r.trace.outside as u64,
            not_bits: r
                .trace
                .not_bits
                .iter()
                .map(|(k, n)| KindCount {
                    kind: (*k).to_owned(),
                    count: *n as u64,
                })
                .collect(),
        },
        ports: PortsOut {
            total: m.ports as u64,
            matched: m.ports_matched as u64,
            unmatched: count_out(&m.ports_unmatched),
            ambiguous: count_out(&m.ports_ambiguous),
        },
        nets: NetsOut {
            total,
            classes: NetClass::ALL
                .iter()
                .zip(&r.plan.folds)
                .map(|(c, f)| NetClassOut {
                    class: c.name().to_owned(),
                    about: c.about().to_owned(),
                    nets: CountOut {
                        count: f.count,
                        first: f.first.iter().map(|&n| nl.net_name(n as usize)).collect(),
                    },
                })
                .collect(),
            simulated_share: sim,
            clock_share: clock,
            other_share: 1.0 - sim - clock,
        },
        unknown_samples: UnknownOut {
            bits: r.unknown.bits as u64,
            samples: r.unknown.samples,
            first_cycle: r.unknown.first_cycle,
            first: r.unknown.first.clone(),
        },
        counted: counted_out(r, nl),
        memory: MemoryOut {
            bound_bytes: r.bound,
            limit_bytes: limit,
        },
    }
}

/// The counts as metrics: `replay.cycles`, `replay.nets.<class>` and the shares.
#[allow(clippy::cast_precision_loss, reason = "counts are far below 2^52")]
fn metrics(ctx: &mut Ctx, r: &Replay, o: &ReplayOut) {
    let mut m = |name: &str, v: f64| ctx.env.events.metric(None, name, v);
    m("replay.cycles", r.cycles as f64);
    m("replay.words", r.words as f64);
    m("replay.flops.total", o.flops.total as f64);
    m("replay.flops.matched", o.flops.matched as f64);
    m("replay.flops.packed", o.flops.packed.count as f64);
    m("replay.ports.matched", o.ports.matched as f64);
    for c in &o.nets.classes {
        m(&format!("replay.nets.{}", c.class), c.nets.count as f64);
    }
    m("replay.simulated_share", o.nets.simulated_share);
    m("replay.clock_share", o.nets.clock_share);
    m("replay.other_share", o.nets.other_share);
    m("replay.memory_bound_bytes", o.memory.bound_bytes as f64);
    m("replay.unknown_samples", o.unknown_samples.samples as f64);
    m("replay.counted.instances", o.counted.instances as f64);
    m("replay.counted.parts", o.counted.parts as f64);
    m(
        "replay.counted.leakage_parts",
        o.counted.leakage_parts as f64,
    );
    m("replay.counted.pin_parts", o.counted.pin_parts as f64);
    m(
        "replay.counted.output_changes",
        o.counted.output_changes as f64,
    );
    m(
        "replay.counted.multi_changes",
        o.counted.multi_changes.count as f64,
    );
    m(
        "replay.counted.async_changes",
        o.counted.async_changes.count as f64,
    );
    m("replay.pulse_nets", o.counted.pulse_nets as f64);
    m("replay.pulsed_gates", o.counted.pulsed_gates as f64);
    m(
        "replay.counted.unmatched_changes",
        o.counted.unmatched_changes.count as f64,
    );
}

struct ReplayCmd;

impl Command<Ctx> for ReplayCmd {
    type Params = ReplayParams;
    type Output = ReplayOut;

    /// Keeps the power intent: it stores an activity annotation; no cell or net changes.
    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "power.replay",
            "Replay an RTL trace on the netlist for the activity of every net",
            CommandKind::Mutation,
            Stability::Experimental,
            &[],
            &["waveform"],
        )
        .with_keeps_power_intent()
        .with_description(
            "Reads a VCD or FST file of an RTL simulation, pairs the ports and flops of the top module with the bits of the trace under `scope`, and evaluates the combinational logic of the netlist for every cycle with zero delay. The result is, for every net whose value the trace determines, the exact number of toggles and the exact time at 1; `power.report` then reports switching power from the toggles, and takes the nets the replay cannot determine (the clock network, the outputs of flops the trace has no register for, and what they reach) through the probabilistic propagation from the simulated nets.\n\n\
            `clock` is a one-bit signal directly in `scope` and the name of the clock port of the top module. A cycle is a rising edge of the clock in the window `[begin, end]` (ticks of the file); the value of a port or register in a cycle is the value it had just before the edge. A net toggles when its value in a cycle differs from the value in the cycle before; the first cycle is no toggle, a hazard inside a cycle is none (zero delay). The duration is the cycles times the mean period of the clock.\n\n\
            Ports are paired by name and bit with the signals of the scope. Flops are paired by the register name rule (`<register>_reg[bit]` of the netlist against the RTL register `register[bit]`) and, for an array register that the trace holds as one packed vector, by the layout of a packed array (element `e`, bit `b` of elements of `W` bits is bit `e * W + b`; the outer range is assumed to descend, `RPL0001`). Every flop, other sequential cell, trace bit, port bit and net ends in exactly one class with a count and its first names. A net is simulated when its value is known in every cycle: a port or a matched flop of the trace, a combinational cell whose inputs are all simulated, a constant. Other nets are classes: `clock` (the nets the clock port reaches through combinational cells and clock gates), `other_clock` (nets that reach a clock pin and are not driven from the sampling clock), `unmatched_port`, `unmatched_register`, `other_sequential`, `open_input`, `propagated` (reads a net that is not simulated), `loop`, `no_function`, `three_state`, `undriven` and `multi_driver`. The shares of simulated, clock and other nets are in the output.\n\n\
            The result is stored as the activity annotation of the design with the kind `replay`; a design holds one annotation, so a later `io.read_saif`, `io.read_waveform` or `power.replay` replaces it and says so (`PWR0098`). A failed run stores nothing. The netlist must be flat (`RPL0004`). X, Z and unknown samples take the value of the cycle before (`RPL0010`). `clock` must be an input port of the top module (`RPL0014`). Every non-empty class has its own code with the count and the first names. `min_simulated_share` fails a replay that simulates a smaller share of the nets (`RPL0019`); `memory_mb` bounds the memory and lowers the budget of the reader of the trace, then the words per net of a block (`RPL0009` when one word and the smallest budget do not fit).\n\n\
            With `cell_counts` (default true) the replay also counts, for each instance of a cell with power data, the cycles each leakage state held and the edges each internal power group applied to: an output change is shared equally over the pins that decided it, each taking its share of its groups (`RPL0055` reports the changes with more than one decisive pin and their share of all output changes, `RPL0056` the changes no group applies to, `RPL0059` the changes of a flop with an asynchronous clear or preset holding). The registers, clock gates and buffers behind the clock port are counted from the pulses the replay finds on the clock network (the clock port, buffers, and clock gates by their enable pins). The counts are stored with the annotation, and `power.report` takes the leakage and internal power of the counted parts from them. A part that reads a pin or state the replay does not know is in a class (`RPL0050` to `RPL0054`, `RPL0057`, `RPL0058`) and takes the probability model. The clock port net is stored with the period of the trace (`PWR0103` compares it with the constraints in `power.report`). `cell_counts = false` gives a replay of the nets alone.",
        )
        .with_examples(const { &[
            Example::script(
                "Replay an RTL trace",
                r"lib.load -corner tt -sclib out/help/hd.sclib -label load
io.read_verilog -files crates/sc-io/testdata/verilog/sky130_flat.v -label netlist
power.replay -waveform crates/sc-app/help/data/rtl.vcd -scope top -clock clk -label replay
",
            ).with_set(&["run.threads=1"]),
        ]})
        .with_see_also(&["power.report", "io.read_waveform", "io.write_cell_models"])
        .with_diagnostics(&[
            "RPL0001", "RPL0002", "RPL0003", "RPL0004", "RPL0005", "RPL0006", "RPL0007", "RPL0008", "RPL0009", "RPL0010", "RPL0011", "RPL0012", "RPL0013", "RPL0014", "RPL0015", "RPL0016", "RPL0017", "RPL0018", "RPL0019", "RPL0020", "RPL0021", "RPL0022", "RPL0023", "RPL0024", "RPL0025", "RPL0026", "RPL0027", "RPL0028", "RPL0029", "RPL0030", "RPL0031", "RPL0032", "RPL0033", "RPL0034", "RPL0035", "RPL0036", "RPL0037", "RPL0038", "RPL0039", "RPL0040", "RPL0041", "RPL0042", "RPL0043", "RPL0044", "RPL0045", "RPL0046", "RPL0047", "RPL0048", "RPL0049", "RPL0050", "RPL0051", "RPL0052", "RPL0053", "RPL0054", "RPL0055", "RPL0056", "RPL0057", "RPL0058", "RPL0059", "RPL0060",
            "WAV0117", "WAV0120", "WAV0122", "WAV0150", "WAV0152", "PWR0098", "PWR0103", "DB0225",
        ])
        .with_plain_strings(&[
            "waveform",
            "format",
            "scope",
            "clock",
            "flops.packed.first[]",
            "flops.duplicated.first[]",
            "flops.ambiguous.first[]",
            "flops.bit_absent.first[]",
            "flops.array_unfit.first[]",
            "flops.register_absent.first[]",
            "flops.unreadable.first[]",
            "flops.other_sequential[].kind",
            "flops.other_sequential[].cells.first[]",
            "trace.ambiguous.first[]",
            "trace.constant.first[]",
            "trace.toggling.first[]",
            "trace.register_named.first[]",
            "trace.not_register.first[]",
            "trace.not_bits[].kind",
            "trace.unnamed.first[]",
            "trace.unpacked_array.first[]",
            "unknown_samples.first[]",
            "ports.unmatched.first[]",
            "ports.ambiguous.first[]",
            "nets.classes[].class",
            "nets.classes[].about",
            "nets.classes[].nets.first[]",
            "counted.not_counted[].class",
            "counted.not_counted[].about",
            "counted.not_counted[].parts.first[]",
            "counted.multi_changes.first[]",
            "counted.async_changes.first[]",
            "counted.unmatched_changes.first[]",
        ])
        .with_undoable(true)
        .with_facts(&[Fact::Netlist], &[], &[])
    }

    fn run(&self, ctx: &mut Ctx, p: ReplayParams) -> Result<ReplayOut, Diagnostic> {
        let wave = craft_wave::Wave::open(&p.waveform)?;
        let format = match wave.format() {
            craft_wave::Format::Vcd => "vcd",
            craft_wave::Format::Fst => "fst",
        };
        sc_replay::check_min_share(p.min_simulated_share)?;
        let snap = ctx.db.snapshot();
        let nl = Netlist::new(&snap.design)?;
        let mut params = Params::new(&p.scope, &p.clock);
        params.begin = p.begin;
        params.end = p.end;
        let limit = p
            .memory_mb
            .map_or(sc_replay::run::DEFAULT_MEMORY as u64, |mb| {
                mb.saturating_mul(1 << 20)
            });
        params.memory = usize::try_from(limit).unwrap_or(usize::MAX);
        params.counts = p.cell_counts.unwrap_or(true);
        let r = sc_replay::replay(&nl, &wave, &params)?;
        for n in wave.diagnostics() {
            ctx.env.emit(n.clone());
        }
        for n in r.diagnostics(&nl) {
            ctx.env.emit(n);
        }
        if let Some(n) = r.check_share(p.min_simulated_share)? {
            ctx.env.emit(n);
        }
        let annotation = r.annotation(&nl, &p.waveform, &p.scope)?;
        let result = out(&p, format, &r, &nl, limit);
        metrics(ctx, &r, &result);
        let replaced =
            sc_power::annotation::replaced_note(&snap.design, SourceKind::Replay, &p.waveform);
        let mut t = ctx.db.begin();
        match t.set_extension(Arc::new(annotation)) {
            Ok(()) => {
                let _ = t.commit("power.replay");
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
