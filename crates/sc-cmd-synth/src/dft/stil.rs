//! `io.write_stil`: the test protocol of the scan chains as STIL.
//!
//! The command is a query: it reads the scan record and the netlist and writes the file. It does
//! not read the file back; the tests of `sc-dft` and `sc-stil` cover the writer with a parser and
//! a shift simulation.

use sc_api::command::{Command, CommandKind, CommandMeta, Example, Stability};
use sc_api::diag::Diagnostic;
use sc_api::fact::Fact;
use sc_api::knob::Knobs;
use sc_dft::ScanRecord;
use sc_dft::codes::{DEFAULT_TEST_PERIOD, NO_RECORD};
use sc_dft::stil::{StilOpts, protocol};
use sc_format::IO0002;
use sc_kernel::Ctx;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::DftKnobs;

pub(super) fn add(reg: &mut dyn sc_api::command::Registry<sc_kernel::Ctx>) {
    reg.add(Box::new(WriteStilCmd));
}

/// The parameters of `io.write_stil`. The knob `dft.test_period_ns` steers it.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct WriteStilParams {
    /// The STIL file to write.
    pub out: String,
}

/// The output of `io.write_stil`.
#[derive(Debug, Serialize, JsonSchema)]
pub(crate) struct StilWritten {
    /// The file written.
    pub out: String,
    /// The scan chains in the protocol.
    pub chains: u64,
    /// The scan cells of all chains.
    pub cells: u64,
    /// The signals, one for each port bit of the top module.
    pub signals: u64,
    /// The scan clocks.
    pub clocks: u64,
    /// The period of a test vector, in picoseconds.
    pub period_ps: u64,
    /// The size of the file, in bytes.
    pub bytes: u64,
}

struct WriteStilCmd;

/// The period in picoseconds of the knob value in nanoseconds, rounded to the nearest.
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "the knob range keeps the value between 0.004 and 1e6 nanoseconds"
)]
fn period_ps(ns: f64) -> u64 {
    (ns * 1000.0).round() as u64
}

impl Command<Ctx> for WriteStilCmd {
    type Params = WriteStilParams;
    type Output = StilWritten;

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "io.write_stil",
            "Write the test protocol of the scan chains as STIL",
            CommandKind::Query,
            Stability::Experimental,
            &["dft"],
            &[],
        )
        .with_description(
            "Writes the test protocol of the scan chains of the scan record as STIL (IEEE 1450), for a tool that makes test patterns. The file holds a signal for each port bit of the top module, the scan structures (for each chain its length, scan in, scan out, scan enable, clock and cells in order, a cell whose scan out shows the complement of its scan in marked with `!`), one waveform table, the macro `test_setup` and the procedures `load_unload` and `capture_<clock>`. It has no patterns.\n\n\
            The period of a test vector is `dft.test_period_ns`. A vector applies the inputs at time 0, compares the outputs at a quarter of the period and pulses a clock from a half to three quarters of the period. When the knob is not given, the period is 100 ns and the command says so (`DFT0049`).\n\n\
            `test_setup` holds every scan clock at 0, the scan enable at 0, and the test mode and every port the record holds (an asynchronous reset at its inactive level) at its value in shift. `load_unload` sets the scan enable to 1 and has one `Shift` vector in which every scan in and scan out takes the scan data and every scan clock of the record pulses. There is one `capture_<clock>` procedure for each scan clock (scan enable 0, one pulse of that clock, held ports at their capture value where it differs), and `capture` as well when there is one clock. The text is the same at any thread count.\n\n\
            It changes no design state. The file is not read back by the command. A design without a scan record is `DFT0050`.",
        )
        .with_examples(const { &[
            Example::flow(
                "Stitch one chain and write its protocol",
                r#"[[step]]
path = "load"
command = "lib.load"
params = { corner = "tt", sclib = ["out/help/hd.sclib"] }

[[step]]
path = "rtl"
command = "read"
params = { sources = ["crates/sc-app/help/data/sel_reg.sv"], compilation_unit = "single" }

[[step]]
path = "elaborate"
command = "elaborate"
params = { top = ["sel_reg"] }

[[step]]
path = "lower"
command = "synthesize"
params = { from = "lower", to = "lower" }

[[step]]
path = "opt"
command = "synthesize"
params = { from = "logic_opt", to = "logic_opt" }

[[step]]
path = "constraints"
command = "io.read_sdc"
params = { files = ["crates/sc-app/help/data/sel_reg.sdc"] }

[[step]]
path = "map"
command = "synthesize"
params = { from = "map", to = "map", scan = true }

[[step]]
path = "insert"
command = "synthesize"
params = { from = "scan", to = "scan", scan = true }

[[step]]
path = "stil"
command = "io.write_stil"
knobs = { "dft.test_period_ns" = 50.0 }
params = { out = "out/help/sel_reg.stil" }
"#,
            ).with_worker(),
        ]})
        .with_see_also(&["synthesize", "dft.check", "io.write_def"])
        .with_diagnostics(&["DFT0001", "DFT0003", "DFT0017", "DFT0018", "DFT0049", "DFT0050", "IO0002"])
        .with_outputs(&["out"])
        .with_facts(&[Fact::Netlist], &[], &[])
    }

    fn run(&self, ctx: &mut Ctx, p: WriteStilParams) -> Result<StilWritten, Diagnostic> {
        let k = DftKnobs::from_values(&ctx.env.knobs)?;
        let ps = period_ps(k.test_period_ns);
        if !ctx.env.knobs.is_given("dft.test_period_ns") {
            ctx.env.emit(Diagnostic::new(
                DEFAULT_TEST_PERIOD,
                format!(
                    "`dft.test_period_ns` is not given: the test period is the default, {} ns",
                    k.test_period_ns
                ),
            ));
        }
        let snap = ctx.db.snapshot();
        let Some(rec) = ScanRecord::of(&snap.design) else {
            return Err(Diagnostic::new(
                NO_RECORD,
                "the design has no scan record: run `synthesize` with `scan` first",
            ));
        };
        let proto = protocol(&snap.design, rec, &StilOpts { period_ps: ps })?;
        let text = sc_stil::write(&proto);
        std::fs::write(&p.out, &text)
            .map_err(|e| Diagnostic::new(IO0002, format!("cannot write {}: {e}", p.out)))?;
        Ok(StilWritten {
            out: p.out,
            chains: proto.chains.len() as u64,
            cells: proto.chains.iter().map(|c| c.cells.len() as u64).sum(),
            signals: proto.signals.len() as u64,
            clocks: proto.timing.clocks.len() as u64,
            period_ps: ps,
            bytes: text.len() as u64,
        })
    }
}
