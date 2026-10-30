//! `cargo xtask bench sec --model-check`: the check of the hand-written clock gate model.
//!
//! Two checks, each with controls that must fail:
//!
//! 1. **Simulation.** The model is compared with the PDK functional model of the same cell
//!    (`bench/reference/models/dlclkp_check_tb.v`, Icarus Verilog) on every sequence of 12
//!    moves of CLK and GATE from each of the four start values, with the latch unknown at the
//!    start. Two mutants of the model (the latch open while CLK is high, the AND removed) must
//!    show mismatches.
//! 2. **Flow.** The model is converted the way the equivalence check converts it (`clk2fflogic`,
//!    which rewrites the latch and AND of a clock gate) and compared by rIC3 with the exact latch
//!    (`clk2fflogic -nopeepopt`), with x-propagation and a gate input that may be x. A mutant
//!    on one side must be found.
//! 3. **x clock.** A design whose gated clock has an x enable in its first cycle
//!    (`bench/reference/models/x_clock_edge.sv`, the RTL and the netlist at once) must be
//!    proved equivalent to itself by the full check. With the edge map of `clk2fflogic` left
//!    out, the check must find a difference, which shows that the map is what removes it.
//! 4. **One clock.** A flop on the rising edge in the RTL and on the falling edge in the netlist
//!    must be refused by the check of the one-clock model (`clockcheck.rs`), never proved;
//!    the same design with the rising edge on both sides is proved.
//! 5. **Reset of several clocks.** A design with two clocks and a synchronous reset in each
//!    domain must be proved (the reset is held until both clocks have ticked); the same design
//!    with no reset in the second domain leaves that output undefined and must be reported as
//!    vacuous.
//! 6. **Undefined outputs.** An output that is x in every state, and one that is x whenever the
//!    reset is inactive, must be reported as vacuous and never proved.
//! 7. **Dropped register.** `read_slang` replaces a register with an asynchronous reset and a
//!    constant false clocked branch by a constant x (`readcheck.rs`). A netlist that resets that
//!    register to another value must be refused, never proved, for a plain register, one bit of a
//!    register and a register in a generate block; a variable that nothing reads and nothing drives must not be refused.
//! 10. **ABC format.** The answer line (`UNSATISFIABLE` / `SATISFIABLE`) and the counterexample
//!     file of `write_cex` (one character per input) of the real `yosys-abc` are read on two
//!     miters of two inputs, one that is satisfiable (`x & !y`: `10`) and one that is not.
//! 8. **Undriven state bit.** A netlist in which one bit of a register has lost its flop, so the
//!    bit is undriven and read, differs from the RTL. It must not be proved: with the state pairs
//!    (the register name is kept on the Q nets) the bit is a free value and the check finds the
//!    difference; without them (the name is anonymous) the model builder refuses the undriven net.
//! 9. **Decomposition.** A design whose register `c` takes `a & (d == 32'hdeadbeef)` is proved
//!    by the register correspondence (`induct.rs`: all three pairs kept, the output proved by
//!    the decomposition, not by the whole-model run). The same netlist with the constant
//!    changed in the D cone of `c`, whose effect reaches the output only from the second step on
//!    and only for one value of a 32 bit input, must not be proved: the pair of `c` is dropped by
//!    the induction step (it holds in the first two steps), the output is not in the proved
//!    set, and the whole-model run reports a difference. Shared wires and decomposition are on.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use anyhow::{Context, Result, bail};

use super::model::fill;
use super::proc::{Exit, run_limited};
use super::verdict::Ric3;
use super::{Config, Job};

const ICG: &str = include_str!("../../../bench/reference/sec-icg.ys");

/// The tools and folders of the check.
pub struct Env {
    pub yosys: PathBuf,
    pub ric3: PathBuf,
    /// Icarus Verilog: `iverilog` and `vvp` are in `bin/`.
    pub iverilog: PathBuf,
    /// The PDK functional models, in the folder layout of the PDK (`cells/dlclkp/`,
    /// `models/udp_dlatch_p/`).
    pub pdk: PathBuf,
    /// `bench/reference/models`.
    pub models: PathBuf,
    /// The Liberty file of the cells of the design of part 3.
    pub liberty: PathBuf,
    /// The folder of this run; emptied first.
    pub work: PathBuf,
    pub timeout: Duration,
}

/// The summary line of the testbench.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Sim {
    pub pairs: u64,
    pub moves: u64,
    pub compared: u64,
    pub unknown: u64,
    pub high: u64,
    pub mismatches: u64,
}

/// Reads the `dlclkp-check key=value ...` line of the testbench.
#[must_use]
pub fn parse_sim(text: &str) -> Option<Sim> {
    let line = text.lines().find(|l| l.starts_with("dlclkp-check "))?;
    let get = |key: &str| -> Option<u64> {
        line.split_whitespace()
            .find_map(|t| t.strip_prefix(key)?.strip_prefix('=')?.parse().ok())
    };
    Some(Sim {
        pairs: get("pairs")?,
        moves: get("moves")?,
        compared: get("compared")?,
        unknown: get("unknown")?,
        high: get("high")?,
        mismatches: get("mismatches")?,
    })
}

/// The model text with module `name` and one change `(from, to)`; the change must apply.
fn variant(model: &str, name: &str, change: Option<(&str, &str)>) -> Result<String> {
    let mut t = model.replace("sky130_fd_sc_hd__dlclkp_1", name);
    if let Some((from, to)) = change {
        if !t.contains(from) {
            bail!("the model has no `{from}` to change for the control");
        }
        t = t.replacen(from, to, 1);
    }
    Ok(t)
}

/// The mutants of the model: a name and the change.
const MUTANTS: [(&str, &str, &str); 2] = [
    ("the latch open while CLK is high", "if (!CLK)", "if (CLK)"),
    (
        "GCLK without the AND with CLK",
        "assign GCLK = CLK & m0;",
        "assign GCLK = m0;",
    ),
];

fn simulate(env: &Env, tag: &str, model: &str) -> Result<Sim> {
    let dir = env.work.join(format!("sim-{tag}"));
    std::fs::create_dir_all(&dir)?;
    std::fs::write(dir.join("model.v"), model)?;
    let cell = env
        .pdk
        .join("cells/dlclkp/sky130_fd_sc_hd__dlclkp_1.functional.v");
    let bin = |n: &str| env.iverilog.join("bin").join(n);
    let mut cmd = Command::new(bin("iverilog"));
    cmd.current_dir(&dir)
        .args(["-g2012", "-I"])
        .arg(env.pdk.join("cells/dlclkp"))
        .args(["-o", "tb.vvp", "-P", "dlclkp_check_tb.MOVES=12"])
        .arg(env.models.join("dlclkp_check_tb.v"))
        .arg("model.v")
        .arg(&cell);
    let o = run_limited(
        cmd,
        &dir.join("iverilog.out"),
        &dir.join("iverilog.err"),
        env.timeout,
    )?;
    if o.exit != Exit::Done(Some(0)) {
        bail!("iverilog failed: {}{}", o.stdout, o.stderr);
    }
    let mut cmd = Command::new(bin("vvp"));
    cmd.current_dir(&dir).arg("tb.vvp");
    let o = run_limited(cmd, &dir.join("vvp.out"), &dir.join("vvp.err"), env.timeout)?;
    if o.exit != Exit::Done(Some(0)) {
        bail!("vvp ended with {:?}: {}", o.exit, o.stderr);
    }
    parse_sim(&o.stdout)
        .with_context(|| format!("no summary line in the testbench output:\n{}", o.stdout))
}

fn flow(env: &Env, tag: &str, a: &str, b: &str) -> Result<Ric3> {
    let dir = env.work.join(format!("flow-{tag}"));
    std::fs::create_dir_all(&dir)?;
    std::fs::write(dir.join("icg_a.v"), a)?;
    std::fs::write(dir.join("icg_b.v"), b)?;
    let file = |f: &str| dir.join(f).display().to_string();
    let script = fill(
        ICG,
        &[
            ("icg_a", file("icg_a.v")),
            ("icg_b", file("icg_b.v")),
            (
                "edge_map",
                env.models.join("clk2fflogic_edge.v").display().to_string(),
            ),
            (
                "harness",
                env.models.join("dlclkp_flow_check.v").display().to_string(),
            ),
            ("aig", file("flow.aig")),
            ("aim", file("flow.aim")),
            ("ywa", file("flow.ywa")),
        ],
    )?;
    std::fs::write(dir.join("flow.ys"), script)?;
    let mut cmd = Command::new(&env.yosys);
    cmd.current_dir(&dir)
        .args(["-q", "-l", "flow.log", "-s", "flow.ys"]);
    let done = run_limited(
        cmd,
        &dir.join("yosys.out"),
        &dir.join("yosys.err"),
        env.timeout,
    )?;
    if done.exit != Exit::Done(Some(0)) {
        bail!("Yosys failed on the flow check ({}): {}", tag, done.stderr);
    }
    match super::proc::ric3_portfolio(&env.ric3, &dir, &dir.join("flow.aig"), "flow", env.timeout)?
    {
        None => bail!("rIC3 ran out of time on the flow check ({tag})"),
        Some(r) => Ok(r),
    }
}

/// Part 3: the full check of `x_clock_edge.sv` against itself, with the edge map and without it.
fn x_clock(env: &Env) -> Result<Vec<String>> {
    let dir = env.work.join("x-clock");
    std::fs::create_dir_all(&dir)?;
    let demo = env.models.join("x_clock_edge.sv");
    // The same models, with an edge map that maps nothing, for the control.
    let bare = dir.join("models-without-edge-map");
    std::fs::create_dir_all(&bare)?;
    std::fs::copy(
        env.models.join("sky130_fd_sc_hd__dlclkp_1.v"),
        bare.join("sky130_fd_sc_hd__dlclkp_1.v"),
    )?;
    std::fs::write(bare.join("clk2fflogic_edge.v"), "// no map\n")?;
    let job = |name: &str, models: &Path| Job {
        name: name.to_owned(),
        top: "x_clock_edge".to_owned(),
        gold_read: format!("read_verilog -sv {}", demo.display()),
        netlist: demo.clone(),
        liberty: env.liberty.clone(),
        models: models.to_path_buf(),
        resets: vec!["rst_n=0".to_owned()],
        clocks: vec!["clk".to_owned()],
        work: dir.join(name),
        yosys: env.yosys.clone(),
        ric3: env.ric3.clone(),
        config: Config {
            timeout_s: env.timeout.as_secs(),
            per_output_s: env.timeout.as_secs(),
            jobs: 1,
            cone_jobs: 1,
            cone_group: 4,
            cone_s: 60,
            cone_engine: super::ConeEngine::Abc,
        },
        multiclock: true,
        control: false,
        keep_assertions: true,
    };
    let mut failed = Vec::new();
    let with = super::run(&job("with-map", &env.models))?;
    println!(
        "model check, an x clock edge (x_clock_edge.sv against itself): {}",
        with.row.line()
    );
    if !with.row.passes() {
        failed.push(format!(
            "the x clock design is not proved with the edge map: {}",
            with.row.line()
        ));
    }
    let without = super::run(&job("without-map", &bare))?;
    println!("  control, without the edge map: {}", without.row.line());
    if without.row.differs + without.row.differs_unreset == 0 {
        failed.push("the control without the edge map was not seen".to_owned());
    }
    Ok(failed)
}

/// A job for a small design written to `dir`: the RTL is `gold`, the netlist `gate`.
fn demo_job(
    env: &Env,
    dir: &Path,
    name: &str,
    top: &str,
    (gold, gate): (&str, &str),
    clocks: &[&str],
) -> Result<Job> {
    std::fs::create_dir_all(dir)?;
    let (g, n) = (dir.join("gold.sv"), dir.join("gate.sv"));
    std::fs::write(&g, gold)?;
    std::fs::write(&n, gate)?;
    Ok(Job {
        name: name.to_owned(),
        top: top.to_owned(),
        gold_read: format!("read_verilog -sv {}", g.display()),
        netlist: n,
        liberty: env.liberty.clone(),
        models: env.models.clone(),
        resets: vec!["rst_n=0".to_owned()],
        clocks: clocks.iter().map(|c| (*c).to_owned()).collect(),
        work: dir.join("run"),
        yosys: env.yosys.clone(),
        ric3: env.ric3.clone(),
        config: Config {
            timeout_s: env.timeout.as_secs(),
            per_output_s: env.timeout.as_secs(),
            jobs: 1,
            cone_jobs: 1,
            cone_group: 4,
            cone_s: 60,
            cone_engine: super::ConeEngine::Abc,
        },
        multiclock: clocks.len() > 1,
        control: false,
        keep_assertions: true,
    })
}

const EDGE_RTL: &str = "module edge_demo(input clk, input rst_n, input d, output reg q);\n  \
    always @(posedge clk or negedge rst_n) if (!rst_n) q <= 1'b0; else q <= d;\nendmodule\n";

/// Part 4: a falling edge flop in the netlist where the RTL has a rising edge is refused.
fn one_clock(env: &Env) -> Result<Vec<String>> {
    let dir = env.work.join("one-clock");
    let falling = EDGE_RTL.replace("posedge clk", "negedge clk");
    let mut failed = Vec::new();
    let same = demo_job(
        env,
        &dir.join("same"),
        "edge-same",
        "edge_demo",
        (EDGE_RTL, EDGE_RTL),
        &["clk"],
    )?;
    let r = super::run(&same)?;
    println!(
        "model check, one clock, rising edge on both sides: {}",
        r.row.line()
    );
    if !r.row.passes() {
        failed.push(format!(
            "the one clock design is not proved: {}",
            r.row.line()
        ));
    }
    let bad = demo_job(
        env,
        &dir.join("falling"),
        "edge-falling",
        "edge_demo",
        (EDGE_RTL, &falling),
        &["clk"],
    )?;
    let r = super::run(&bad)?;
    println!(
        "  control, falling edge in the netlist: {} ({:?})",
        r.row.line(),
        r.reason
    );
    let refused = r.row.verdict == super::verdict::Verdict::Refused
        && r.reason
            .as_deref()
            .is_some_and(|w| w.contains("rising edge"));
    if r.row.passes() || !refused {
        failed.push(format!(
            "a falling edge flop in the netlist was not refused: {} ({:?})",
            r.row.line(),
            r.reason
        ));
    }
    Ok(failed)
}

const TWO_RTL: &str = "module two_clock(input clk_a, input clk_b, input rst_n, input da, input db, output reg qa, output reg qb);\n  \
    always @(posedge clk_a) if (!rst_n) qa <= 1'b0; else qa <= qa ^ da;\n  \
    always @(posedge clk_b) if (!rst_n) qb <= 1'b0; else qb <= qb ^ db;\nendmodule\n";

/// Part 5: the synchronous reset of two clock domains.
fn two_clocks(env: &Env) -> Result<Vec<String>> {
    let dir = env.work.join("two-clocks");
    let mut failed = Vec::new();
    let clocks = ["clk_a", "clk_b"];
    let job = demo_job(
        env,
        &dir.join("reset"),
        "two-reset",
        "two_clock",
        (TWO_RTL, TWO_RTL),
        &clocks,
    )?;
    let r = super::run(&job)?;
    println!(
        "model check, two clocks with a synchronous reset in each: {}",
        r.row.line()
    );
    if !r.row.passes() {
        failed.push(format!(
            "the two clock design is not proved: {}",
            r.row.line()
        ));
    }
    let none = TWO_RTL.replace(
        "if (!rst_n) qb <= 1'b0; else qb <= qb ^ db;",
        "qb <= qb ^ db;",
    );
    let job = demo_job(
        env,
        &dir.join("no-reset"),
        "two-noreset",
        "two_clock",
        (&none, &none),
        &clocks,
    )?;
    let r = super::run(&job)?;
    println!("  control, no reset in the second domain: {}", r.row.line());
    if r.row.passes() || r.row.vacuous != 1 {
        failed.push(format!(
            "an output that no reset reaches was not reported as vacuous: {}",
            r.row.line()
        ));
    }
    Ok(failed)
}

/// Part 6: outputs that the RTL leaves undefined are vacuous, never proved.
fn undefined_outputs(env: &Env) -> Result<Vec<String>> {
    let dir = env.work.join("undefined");
    let mut failed = Vec::new();
    // `p` is x in every state; `o` is x whenever the reset is inactive and defined while it is
    // active, because `x_reg` is never written; `q` is a defined output.
    let rtl = "module undef(input clk, input rst_n, input d, output p, output o, output reg q);\n  \
        reg x_reg;\n  always @(posedge clk) x_reg <= x_reg;\n  assign p = 1'bx;\n  \
        assign o = rst_n ? x_reg : 1'b0;\n  \
        always @(posedge clk) if (!rst_n) q <= 1'b0; else q <= d;\nendmodule\n";
    let job = demo_job(env, &dir, "undef", "undef", (rtl, rtl), &["clk"])?;
    let r = super::run(&job)?;
    println!(
        "model check, outputs the RTL leaves undefined: {}",
        r.row.line()
    );
    let mut vacuous: Vec<&str> = r
        .failing
        .iter()
        .filter(|(_, o)| *o == super::verdict::Outcome::Vacuous)
        .map(|(b, _)| b.port.as_str())
        .collect();
    vacuous.sort_unstable();
    if r.row.passes() || r.row.proved != 1 || vacuous != ["o", "p"] {
        failed.push(format!(
            "outputs that are x were not reported as vacuous: {} ({vacuous:?})",
            r.row.line()
        ));
    }
    failed.extend(merged_assertions(env, &dir)?);
    Ok(failed)
}

/// The RTL of part 7. `{cond}` is the enable of the clocked branch of `r`.
const DROPPED_RTL: &str = "module fp(input logic clk, input logic rst_n, input logic sel, input logic [3:0] i0, output logic [3:0] o0);\n  \
    logic [3:0] r;\n  logic [3:0] unused;\n  \
    always_ff @(posedge clk or negedge rst_n) begin\n    if (!rst_n) r <= 4'd5;\n    else begin if ({cond}) r <= i0; end\n  end\n  \
    assign o0 = sel ? r : i0;\nendmodule\n";

/// Part 7: the register that `read_slang` drops is refused, a variable nobody reads is not.
#[allow(clippy::too_many_lines, reason = "one case after the other")]
fn dropped_register(env: &Env) -> Result<Vec<String>> {
    let dir = env.work.join("dropped");
    let mut failed = Vec::new();
    let slang = |job: &mut Job| {
        job.gold_read = format!(
            "read_slang {} --top fp",
            job.work
                .parent()
                .unwrap_or(&job.work)
                .join("gold.sv")
                .display()
        );
    };
    // The netlist resets the register to 9 where the RTL resets it to 5, and loads it.
    let gate_bad = "module fp(input clk, input rst_n, input sel, input [3:0] i0, output [3:0] o0);\n  \
        reg [3:0] r;\n  always @(posedge clk or negedge rst_n) if (!rst_n) r <= 4'd9; else r <= i0;\n  \
        assign o0 = sel ? r : i0;\nendmodule\n";
    let dropped = DROPPED_RTL.replace("{cond}", "(!4'd6)");
    let mut bad = demo_job(
        env,
        &dir.join("dropped"),
        "dropped",
        "fp",
        (&dropped, gate_bad),
        &["clk"],
    )?;
    slang(&mut bad);
    let r = super::run(&bad)?;
    println!(
        "model check, register dropped by the reader, netlist with another reset value: {} ({:?})",
        r.row.line(),
        r.reason
    );
    let refused = r.row.verdict == super::verdict::Verdict::Refused
        && r.reason
            .as_deref()
            .is_some_and(|w| w.contains(super::readcheck::MARK));
    if r.row.passes() || !refused {
        failed.push(format!(
            "a register dropped by the reader was not refused: {} ({:?})",
            r.row.line(),
            r.reason
        ));
    }
    // The same register in a generate block (`g[0].r`) is dropped the same way.
    let gen_rtl = "module gp(input logic clk, input logic rst_n, input logic sel, input logic [3:0] i0, output logic [3:0] o0);\n  \
        for (genvar k = 0; k < 2; k++) begin : g\n    logic [3:0] r;\n    \
        always_ff @(posedge clk or negedge rst_n) begin\n      if (!rst_n) r <= 4'd5;\n      else begin if ((!4'd6)) r <= i0; end\n    end\n  end\n  \
        assign o0 = sel ? g[0].r : g[1].r;\nendmodule\n";
    let gen_gate = "module gp(input clk, input rst_n, input sel, input [3:0] i0, output [3:0] o0);\n  \
        reg [3:0] ra, rb;\n  always @(posedge clk or negedge rst_n) if (!rst_n) begin ra <= 4'd9; rb <= 4'd9; end else begin ra <= i0; rb <= i0; end\n  \
        assign o0 = sel ? ra : rb;\nendmodule\n";
    let mut g = demo_job(
        env,
        &dir.join("generate"),
        "generate",
        "gp",
        (gen_rtl, gen_gate),
        &["clk"],
    )?;
    g.gold_read = format!(
        "read_slang {} --top gp",
        g.work.parent().unwrap_or(&g.work).join("gold.sv").display()
    );
    let r = super::run(&g)?;
    println!(
        "  control, the register of a generate block dropped by the reader: {} ({:?})",
        r.row.line(),
        r.reason
    );
    if r.row.passes()
        || !r
            .reason
            .as_deref()
            .is_some_and(|w| w.contains(super::readcheck::MARK))
    {
        failed.push(format!(
            "a register of a generate block dropped by the reader was not refused: {} ({:?})",
            r.row.line(),
            r.reason
        ));
    }
    // One bit of a register written in its own branch (`r[3]`) is dropped the same way.
    let bit_rtl = "module bp(input logic clk, input logic rst_n, input logic sel, input logic [3:0] i0, output logic [3:0] o0);\n  \
        logic [3:0] r;\n  always_ff @(posedge clk or negedge rst_n) begin\n    if (!rst_n) r <= 4'd5;\n    else begin if ((!4'd6)) r[3] <= i0[0]; r[2:0] <= i0[2:0]; end\n  end\n  \
        assign o0 = sel ? r : i0;\nendmodule\n";
    let bit_gate = "module bp(input clk, input rst_n, input sel, input [3:0] i0, output [3:0] o0);\n  \
        reg [3:0] r;\n  always @(posedge clk or negedge rst_n) if (!rst_n) r <= 4'd13; else r <= i0;\n  \
        assign o0 = sel ? r : i0;\nendmodule\n";
    let mut b = demo_job(
        env,
        &dir.join("bit"),
        "bit",
        "bp",
        (bit_rtl, bit_gate),
        &["clk"],
    )?;
    b.gold_read = format!(
        "read_slang {} --top bp",
        b.work.parent().unwrap_or(&b.work).join("gold.sv").display()
    );
    let r = super::run(&b)?;
    println!(
        "  control, one bit of a register dropped by the reader: {} ({:?})",
        r.row.line(),
        r.reason
    );
    if r.row.passes()
        || !r
            .reason
            .as_deref()
            .is_some_and(|w| w.contains(super::readcheck::MARK))
    {
        failed.push(format!(
            "a register bit dropped by the reader was not refused: {} ({:?})",
            r.row.line(),
            r.reason
        ));
    }
    // A live enable: the register is kept, the same netlist differs, and the unread, undriven
    // variable `unused` is not a reason to refuse.
    let live = DROPPED_RTL.replace("{cond}", "sel");
    let gate_live = gate_bad
        .replace("4'd9", "4'd5")
        .replace("r <= i0;\n", "if (sel) r <= i0;\n");
    let mut ok = demo_job(
        env,
        &dir.join("live"),
        "live",
        "fp",
        (&live, &gate_live),
        &["clk"],
    )?;
    slang(&mut ok);
    let r = super::run(&ok)?;
    println!(
        "  control, the register with a live enable and an unread variable: {}",
        r.row.line()
    );
    if !r.row.passes() {
        failed.push(format!(
            "the design with a live enable is not proved: {} ({:?})",
            r.row.line(),
            r.reason
        ));
    }
    Ok(failed)
}

/// The RTL of part 8: `foo[3]` holds 0 after the reset, `o` reads it.
const UNDRIVEN_RTL: &str = "module pr(input clk, input rst_n, input d, output o);\n  reg [3:0] foo;\n  \
    always @(posedge clk) if (!rst_n) foo <= 4'd0; else foo <= {foo[3], foo[1:0], d};\n  \
    assign o = foo[3];\nendmodule\n";

/// The netlist of part 8: three flops for `foo[2:0]`, none for `foo[3]`, which `o` reads.
fn undriven_netlist(name: &str) -> String {
    let flop = |i: usize, d: &str| {
        format!(
            "  sky130_fd_sc_hd__dfxtp_1 f{i} (\n    .CLK(clk),\n    .D({d}),\n    .Q({name}[{i}])\n  );\n"
        )
    };
    format!(
        "module pr(clk, rst_n, d, o);\n  input clk;\n  input rst_n;\n  input d;\n  output o;\n  wire [3:0] {name};\n{}{}{}  assign o = {name}[3];\nendmodule\n",
        flop(0, "d"),
        flop(1, &format!("{name}[0]")),
        flop(2, &format!("{name}[1]")),
    )
}

/// Part 8: a bit of a register that has no driver in the netlist is a free value, not 0.
fn undriven_state_bit(env: &Env) -> Result<Vec<String>> {
    let dir = env.work.join("undriven");
    let mut failed = Vec::new();
    for (tag, name) in [
        ("with state pairs", "foo"),
        ("without state pairs", "_foo_"),
    ] {
        let job = demo_job(
            env,
            &dir.join(name),
            "undriven",
            "pr",
            (UNDRIVEN_RTL, &undriven_netlist(name)),
            &["clk"],
        )?;
        let r = super::run(&job)?;
        println!(
            "model check, register bit without a flop in the netlist, {tag}: {} ({:?})",
            r.row.line(),
            r.reason
        );
        // With the pairs the bit is a free value and the check finds the difference. Without
        // them the model builder stops at the undriven net, which is a refusal, never a proof.
        let seen = r.row.differs + r.row.differs_unreset > 0
            || (name != "foo"
                && r.row.verdict == super::verdict::Verdict::Refused
                && r.reason
                    .as_deref()
                    .is_some_and(|w| w.contains("is used but has no driver")));
        if r.row.passes() || !seen {
            failed.push(format!(
                "a register bit without a flop in the netlist was not found, {tag}: {}",
                r.row.line()
            ));
        }
    }
    Ok(failed)
}

const DC_RTL: &str = "module dc(input clk, input rst_n, input [31:0] d, output q_o);\n  \
    reg a, c, b;\n  always @(posedge clk or negedge rst_n)\n    \
    if (!rst_n) begin a <= 1'b0; c <= 1'b0; b <= 1'b0; end\n    \
    else begin a <= d[0]; c <= a & (d == 32'hdeadbeef); b <= c; end\n  \
    assign q_o = b;\nendmodule\n";

/// The netlist of `DC_RTL` with sky130 flops named after the registers, and the compare constant
/// `k`.
fn dc_netlist(k: &str) -> String {
    let flop = |name: &str, d: &str, q: &str| {
        format!(
            "  sky130_fd_sc_hd__dfrtp_1 {name}_reg (\n    .CLK(clk),\n    .D({d}),\n    .RESET_B(rst_n),\n    .Q({q})\n  );\n"
        )
    };
    format!(
        "module dc(clk, rst_n, d, q_o);\n  input clk;\n  input rst_n;\n  input [31:0] d;\n  output q_o;\n  \
         wire a_q, c_q, b_q, a_d, c_d;\n  assign a_d = d[0];\n  assign c_d = a_q & (d == 32'h{k});\n{}{}{}  \
         assign q_o = b_q;\nendmodule\n",
        flop("a", "a_d", "a_q"),
        flop("c", "c_d", "c_q"),
        flop("b", "c_q", "b_q"),
    )
}

/// Part 10: the real ABC prints what `proc::parse_abc` and `abc_sat` read.
fn abc_format(env: &Env) -> Result<Vec<String>> {
    let dir = env.work.join("abc-format");
    std::fs::create_dir_all(&dir)?;
    let abc = env.yosys.with_file_name("yosys-abc");
    let mut failed = Vec::new();
    // `aig 3 2 0 1 1`: inputs x, y, one output, the gate 6 = a & b.
    for (name, bytes, want) in [
        (
            "sat",
            b"aig 3 2 0 1 1\n6\n\x01\x03".as_slice(),
            super::proc::Abc::Sat(Some("10".to_owned())),
        ),
        (
            "unsat",
            b"aig 3 2 0 1 1\n6\n\x03\x01".as_slice(),
            super::proc::Abc::Unsat,
        ),
    ] {
        let file = dir.join(format!("{name}.aig"));
        std::fs::write(&file, bytes)?;
        let got = super::proc::abc_sat(&abc, &dir, &file, name, env.timeout)?;
        println!("model check, ABC `sat` on a {name} miter: {got:?}");
        if got.as_ref() != Some(&want) {
            failed.push(format!(
                "ABC answered {got:?} for the {name} miter, not {want:?}"
            ));
        }
    }
    Ok(failed)
}

/// Part 9: the decomposition proves the equivalent netlist and does not prove the perturbed one.
fn decomposition_control(env: &Env) -> Result<Vec<String>> {
    let dir = env.work.join("decomposition");
    let mut failed = Vec::new();
    for (tag, k, equal) in [
        ("equal", "deadbeef", true),
        ("perturbed", "deadbeee", false),
    ] {
        let job = demo_job(
            env,
            &dir.join(tag),
            "dc",
            "dc",
            (DC_RTL, &dc_netlist(k)),
            &["clk"],
        )?;
        let r = super::run(&job)?;
        let stats = r.decomposition.clone();
        println!(
            "model check, decomposition, {tag} netlist: {} (decomposition: {stats:?}, proved by it: {})",
            r.row.line(),
            r.decomposed.len()
        );
        let Some(st) = stats else {
            failed.push(format!("the decomposition did not run, {tag}"));
            continue;
        };
        if equal {
            if !r.row.passes() || r.decomposed.len() != 1 || st.pairs_kept < 3 {
                failed.push(format!(
                    "the equal netlist is not proved by the decomposition: {}",
                    r.row.line()
                ));
            }
        } else if r.row.passes()
            || !r.decomposed.is_empty()
            || st.pairs_step_dropped == 0
            || st.pairs_base_dropped != 0
            || r.row.differs + r.row.differs_unreset == 0
        {
            failed.push(format!(
                "the perturbed netlist was proved, or its pair was not dropped by the step, or no difference was found: {}",
                r.row.line()
            ));
        }
    }
    Ok(failed)
}

/// Part 6, continued: assertions with the same inputs must not hide each other. Every
/// `opt_merge` after `setattr -unset keep` (the one in `opt -fast` too) merges identical
/// assertions unless they are kept (`sec-top.ys`), and a merged assertion has no result of its
/// own.
#[allow(clippy::too_many_lines, reason = "one case after the other")]
fn merged_assertions(env: &Env, dir: &Path) -> Result<Vec<String>> {
    use super::verdict::Outcome;
    let mut failed = Vec::new();
    // Constant outputs: defined, and equal on both sides. Both must be proved.
    let consts = "module consts(input clk, input rst_n, input d, output z0, output z1, output reg q);\n  \
        assign z0 = 1'b0;\n  assign z1 = 1'b1;\n  \
        always @(posedge clk) if (!rst_n) q <= 1'b0; else q <= d;\nendmodule\n";
    let job = demo_job(
        env,
        &dir.join("consts"),
        "consts",
        "consts",
        (consts, consts),
        &["clk"],
    )?;
    let r = super::run(&job)?;
    println!("  constant outputs: {}", r.row.line());
    if !r.row.passes() {
        failed.push(format!(
            "constant outputs were not proved: {}",
            r.row.line()
        ));
    }
    // Two outputs with the same x mask: one is changed in the netlist and must differ, the
    // other must be proved.
    let shared = "module shared(input clk, input rst_n, input d, output a, output b);\n  \
        reg r;\n  always @(posedge clk) if (!rst_n) r <= 1'b0; else r <= d;\n  \
        assign a = r;\n  assign b = ~r;\nendmodule\n";
    let changed = shared.replace("assign b = ~r;", "assign b = r;");
    let job = demo_job(
        env,
        &dir.join("shared"),
        "shared",
        "shared",
        (shared, &changed),
        &["clk"],
    )?;
    let r = super::run(&job)?;
    println!(
        "  two outputs with one x mask, one changed: {}",
        r.row.line()
    );
    // Control: the same miter without the line that keeps the assertions is refused.
    let mut loose = demo_job(
        env,
        &dir.join("shared-loose"),
        "shared-loose",
        "shared",
        (shared, &changed),
        &["clk"],
    )?;
    loose.keep_assertions = false;
    let l = super::run(&loose)?;
    println!(
        "  control, without keeping the assertions: {} ({:?})",
        l.row.line(),
        l.reason
    );
    if l.row.verdict != super::verdict::Verdict::Refused
        || !l
            .reason
            .as_deref()
            .is_some_and(|w| w.contains("witness map"))
    {
        failed.push(format!(
            "a miter with merged assertions was not refused: {}",
            l.row.line()
        ));
    }
    let only_b =
        r.failing.len() == 1 && r.failing[0].0.port == "b" && r.failing[0].1 == Outcome::Differs;
    if r.row.proved != 1 || r.row.differs != 1 || !only_b {
        failed.push(format!(
            "the changed output with a shared x mask was not the only difference: {}",
            r.row.line()
        ));
    }
    // An output that is a register of the netlist that a state pair also names: the netlist
    // inverts the data. The pair and the output have the same inputs.
    let rtl = "module aliased(input clk_i, input rst_ni, input din, output q);\n  reg q_r;\n  \
        always @(posedge clk_i or negedge rst_ni) if (!rst_ni) q_r <= 1'b0; else q_r <= din;\n  \
        assign q = q_r;\nendmodule\n";
    let net = "module aliased(input clk_i, input rst_ni, input din, output q);\n  wire q_r;\n  wire nd;\n  \
        sky130_fd_sc_hd__inv_1 u0 (.A(din), .Y(nd));\n  \
        sky130_fd_sc_hd__dfrtp_1 u1 (\n    .CLK(clk_i),\n    .D(nd),\n    .Q(q_r),\n    .RESET_B(rst_ni)\n  );\n  \
        assign q = q_r;\nendmodule\n";
    let mut job = demo_job(
        env,
        &dir.join("aliased"),
        "aliased",
        "aliased",
        (rtl, net),
        &["clk_i"],
    )?;
    job.resets = vec!["rst_ni=0".to_owned()];
    let r = super::run(&job)?;
    println!(
        "  output aliased to a probed register, changed netlist: {}",
        r.row.line()
    );
    // The wrapper must hold the state pair of the register next to the output.
    let wrapper = std::fs::read_to_string(dir.join("aliased/run/free/sec_top.v"))?;
    if !wrapper.contains("q_r_d") || r.row.passes() || r.row.differs + r.row.differs_unreset != 1 {
        failed.push(format!(
            "the changed aliased output (with its state pair) was not found: {}",
            r.row.line()
        ));
    }
    Ok(failed)
}

/// Runs the checks and their controls.
///
/// # Errors
/// A tool that cannot run, the model differing from the PDK model or from its flow form, or a
/// control that is not seen.
pub fn model_check(env: &Env) -> Result<()> {
    if env.work.exists() {
        std::fs::remove_dir_all(&env.work)?;
    }
    std::fs::create_dir_all(&env.work)?;
    let model = std::fs::read_to_string(env.models.join("sky130_fd_sc_hd__dlclkp_1.v"))
        .context("cannot read the clock gate model")?;
    let mut failed = Vec::new();

    let renamed = variant(&model, "sc_model_dlclkp_1", None)?;
    let s = simulate(env, "model", &renamed)?;
    println!(
        "model check, simulation against the PDK functional model of sky130_fd_sc_hd__dlclkp_1:\n  \
         {} pairs of start value and move sequence, {} comparisons ({} with an unknown output, {} with GCLK high), {} mismatches",
        s.pairs, s.compared, s.unknown, s.high, s.mismatches
    );
    if s.mismatches != 0 {
        failed.push(format!(
            "the model differs from the PDK model in {} comparisons",
            s.mismatches
        ));
    }
    if s.compared != s.pairs * (s.moves + 1) || s.unknown == 0 || s.high == 0 {
        failed.push(
            "the stimulus does not cover the cell (unknown or high outputs missing)".to_owned(),
        );
    }
    for (i, (what, from, to)) in MUTANTS.into_iter().enumerate() {
        let m = simulate(
            env,
            &format!("mutant{i}"),
            &variant(&model, "sc_model_dlclkp_1", Some((from, to)))?,
        )?;
        println!("  control, {what}: {} mismatches", m.mismatches);
        if m.mismatches == 0 {
            failed.push(format!(
                "the control `{what}` was not seen by the simulation"
            ));
        }
    }

    let a = variant(&model, "icg_a", None)?;
    let b = variant(&model, "icg_b", None)?;
    let r = flow(env, "model", &a, &b)?;
    println!(
        "model check, flow form (clk2fflogic with the clock gate rewrite) against the exact latch, 3-valued gate input: {r:?}"
    );
    if r != Ric3::Unsat {
        failed.push(format!(
            "the flow form of the model differs from the exact latch: {r:?}"
        ));
    }
    for (i, (what, from, to)) in MUTANTS.into_iter().enumerate() {
        let bad = variant(&model, "icg_b", Some((from, to)))?;
        let r = flow(env, &format!("mutant{i}"), &a, &bad)?;
        println!("  control, {what}: {r:?}");
        if !matches!(r, Ric3::Sat(_)) {
            failed.push(format!(
                "the control `{what}` was not seen by the flow check: {r:?}"
            ));
        }
    }
    failed.extend(x_clock(env)?);
    failed.extend(one_clock(env)?);
    failed.extend(two_clocks(env)?);
    failed.extend(undefined_outputs(env)?);
    failed.extend(dropped_register(env)?);
    failed.extend(undriven_state_bit(env)?);
    failed.extend(decomposition_control(env)?);
    failed.extend(abc_format(env)?);
    if failed.is_empty() {
        println!("model check: passed");
        Ok(())
    } else {
        bail!("model check failed:\n  {}", failed.join("\n  "))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn the_testbench_summary_is_read() {
        let t = "noise\ndlclkp-check pairs=16384 moves=12 compared=212992 unknown=16382 high=45057 mismatches=3\n";
        assert_eq!(
            parse_sim(t),
            Some(Sim {
                pairs: 16384,
                moves: 12,
                compared: 212_992,
                unknown: 16382,
                high: 45057,
                mismatches: 3
            })
        );
        assert_eq!(parse_sim("dlclkp-check pairs=1 moves=12"), None);
        assert_eq!(parse_sim("nothing"), None);
    }

    #[test]
    fn variants_rename_and_change_the_model_once() {
        let m = std::fs::read_to_string(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../bench/reference/models/sky130_fd_sc_hd__dlclkp_1.v"),
        )
        .unwrap();
        let base = variant(&m, "icg_a", None).unwrap();
        assert!(base.contains("module icg_a ("));
        assert!(!base.contains("module sky130_fd_sc_hd__dlclkp_1"));
        for (what, from, to) in MUTANTS {
            let v = variant(&m, "icg_a", Some((from, to))).unwrap();
            assert_ne!(v, base, "{what}");
        }
        assert!(variant("module x; endmodule", "y", Some(("if (!CLK)", "if (CLK)"))).is_err());
        // Each change hits the code once, not a comment.
        for (what, from, _) in MUTANTS {
            assert_eq!(m.matches(from).count(), 1, "{what}");
        }
    }
}
