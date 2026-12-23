//! Helpers of the run tests: recorded gold ASTs, Word IR texts and a fake certifaiger.
#![allow(
    dead_code,
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "test code"
)]

use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::time::Duration;

use sc_api::live::Live;
use sc_api::live::testing::PhaseLog;
use sc_equiv::budget::Budget;
use sc_equiv::model::seq::ClockSpec;
use sc_equiv::run::FrontendJob;
use sc_equiv::runner::{ProcessResult, Tool, ToolIdentity};
use sc_equiv::testing::{CountingMeter, FakeRunner};
use sc_equiv::verdict::RunStatus;

pub fn ast(name: &str) -> Vec<u8> {
    let p = Path::new(crate::manifest_dir())
        .join("../sc-equiv-rtl/tests/ast")
        .join(format!("{name}.json"));
    std::fs::read(p).unwrap()
}

pub const MUX: &str = "sc.word 1\nmodule \"run_mux\" {\n  %0 = input \"c\" : i1\n  \
    %1 = input \"a\" : i2\n  %2 = input \"b\" : i2\n  %3 = mux %0, %1, %2 : i2\n  \
    output \"y\" %3\n}\n";
pub const MUX_SWAPPED: &str = "sc.word 1\nmodule \"run_mux\" {\n  %0 = input \"c\" : i1\n  \
    %1 = input \"a\" : i2\n  %2 = input \"b\" : i2\n  %3 = mux %0, %2, %1 : i2\n  \
    output \"y\" %3\n}\n";
pub const IFX: &str = "sc.word 1\nmodule \"run_ifx\" {\n  %0 = input \"a\" : i1\n  \
    %1 = input \"b\" : i1\n  output \"y\" %0\n}\n";
pub const VAC: &str = "sc.word 1\nmodule \"run_vac\" {\n  %0 = input \"a\" : i1\n  \
    output \"y\" %0\n}\n";
pub const FF: &str = "sc.word 1\nmodule \"ff_async\" {\n  %0 = input \"clk_i\" : i1\n  \
    %1 = input \"rst_ni\" : i1\n  %2 = input \"en_i\" : i1\n  %3 = input \"d_i\" : i4\n  \
    %4 = not %1 : i1\n  %5 = const 0x5 : i4\n  \
    %6 = reg \"q_o[3:0]\" %0, %3 en %2 rst async %4, %5 : i4\n  output \"q_o\" %6\n}\n";
pub const FF_FLIPPED: &str = "sc.word 1\nmodule \"ff_async\" {\n  %0 = input \"clk_i\" : i1\n  \
    %1 = input \"rst_ni\" : i1\n  %2 = input \"en_i\" : i1\n  %3 = input \"d_i\" : i4\n  \
    %4 = not %1 : i1\n  %5 = const 0x4 : i4\n  \
    %6 = reg \"q_o[3:0]\" %0, %3 en %2 rst async %4, %5 : i4\n  output \"q_o\" %6\n}\n";
pub const UNRESET_READ: &str = "sc.word 1\nmodule \"run_unreset_read\" {\n  \
    %0 = input \"clk_i\" : i1\n  %1 = input \"rst_ni\" : i1\n  %2 = input \"ld_i\" : i1\n  \
    %3 = input \"d_i\" : i4\n  %4 = reg \"q_o[3:0]\" %0, %3 en %2 : i4\n  output \"q_o\" %4\n}\n";
/// `UNRESET_READ` with a register name that pairs with no gold register.
pub const UNRESET_READ_UNPAIRED: &str = "sc.word 1\nmodule \"run_unreset_read\" {\n  \
    %0 = input \"clk_i\" : i1\n  %1 = input \"rst_ni\" : i1\n  %2 = input \"ld_i\" : i1\n  \
    %3 = input \"d_i\" : i4\n  %4 = reg \"other_q[3:0]\" %0, %3 en %2 : i4\n  \
    output \"q_o\" %4\n}\n";
/// `UNRESET_READ` that stores the complement and reads it back: the outputs agree after a
/// load, and before it only when gold starts at the complement of the paired impl start.
pub const UNRESET_READ_COMPLEMENT: &str = "sc.word 1\nmodule \"run_unreset_read\" {\n  \
    %0 = input \"clk_i\" : i1\n  %1 = input \"rst_ni\" : i1\n  %2 = input \"ld_i\" : i1\n  \
    %3 = input \"d_i\" : i4\n  %4 = not %3 : i4\n  %5 = reg \"q_o[3:0]\" %0, %4 en %2 : i4\n  \
    %6 = not %5 : i4\n  output \"q_o\" %6\n}\n";
/// `UNRESET_READ` that loads the complement of the data: after a load it differs whatever
/// the gold start.
pub const UNRESET_READ_WRONG: &str = "sc.word 1\nmodule \"run_unreset_read\" {\n  \
    %0 = input \"clk_i\" : i1\n  %1 = input \"rst_ni\" : i1\n  %2 = input \"ld_i\" : i1\n  \
    %3 = input \"d_i\" : i4\n  %4 = not %3 : i4\n  %5 = reg \"q_o[3:0]\" %0, %4 en %2 : i4\n  \
    output \"q_o\" %5\n}\n";
/// The impl of `run_two_reads`: `a_o` reads `!r` until a load (out of reset) sets `v`, `b_o`
/// reads `r`.
/// Before a load each output alone matches some gold start of `r`, both together none.
pub const TWO_READS: &str = "sc.word 1\nmodule \"run_two_reads\" {\n  \
    %0 = input \"clk_i\" : i1\n  %1 = input \"rst_ni\" : i1\n  %2 = input \"ld_i\" : i1\n  \
    %3 = input \"d_i\" : i1\n  %4 = not %1 : i1\n  %5 = const 0x0 : i1\n  \
    %6 = const 0x1 : i1\n  %11 = and %2, %1 : i1\n  \
    %7 = reg \"v\" %0, %6 en %11 rst async %4, %5 : i1\n  %8 = reg \"r\" %0, %3 en %11 : i1\n  %9 = not %8 : i1\n  %10 = mux %7, %8, %9 : i1\n  \
    output \"a_o\" %10\n  output \"b_o\" %8\n}\n";
/// The impl of `run_two_state`: the same register with a free start.
pub const TWO_STATE: &str = "sc.word 1\nmodule \"run_two_state\" {\n  \
    %0 = input \"clk_i\" : i1\n  %1 = input \"rst_ni\" : i1\n  %2 = input \"ld_i\" : i1\n  \
    %3 = input \"d_i\" : i4\n  %4 = reg \"q_o[3:0]\" %0, %3 en %2 : i4\n  \
    output \"q_o\" %4\n}\n";
pub const VALID_DATA: &str = "sc.word 1\nmodule \"run_valid_data\" {\n  \
    %0 = input \"clk_i\" : i1\n  %1 = input \"rst_ni\" : i1\n  %2 = input \"ld_i\" : i1\n  \
    %3 = input \"d_i\" : i4\n  %4 = not %1 : i1\n  %5 = const 0x0 : i1\n  \
    %6 = const 0x1 : i1\n  %7 = reg \"valid_q\" %0, %6 en %2 rst async %4, %5 : i1\n  \
    %8 = reg \"data_q[3:0]\" %0, %3 en %2 : i4\n  %9 = const 0x0 : i4\n  \
    %10 = mux %7, %8, %9 : i4\n  output \"q_o\" %10\n}\n";
/// `run_x_load` with 5 stored where gold stores x.
pub const X_LOAD_5: &str = "sc.word 1\nmodule \"run_x_load\" {\n  \
    %0 = input \"clk_i\" : i1\n  %1 = input \"rst_ni\" : i1\n  %2 = input \"ld_i\" : i1\n  \
    %3 = input \"kill_i\" : i1\n  %4 = input \"d_i\" : i4\n  %5 = not %1 : i1\n  \
    %6 = const 0x0 : i4\n  %7 = const 0x5 : i4\n  %8 = mux %3, %7, %4 : i4\n  \
    %9 = or %3, %2 : i1\n  %10 = reg \"q_o[3:0]\" %0, %8 en %9 rst async %5, %6 : i4\n  \
    output \"q_o\" %10\n}\n";
/// `run_x_load` with 0 stored where gold stores x.
pub const X_LOAD_0: &str = "sc.word 1\nmodule \"run_x_load\" {\n  \
    %0 = input \"clk_i\" : i1\n  %1 = input \"rst_ni\" : i1\n  %2 = input \"ld_i\" : i1\n  \
    %3 = input \"kill_i\" : i1\n  %4 = input \"d_i\" : i4\n  %5 = not %1 : i1\n  \
    %6 = const 0x0 : i4\n  %8 = mux %3, %6, %4 : i4\n  \
    %9 = or %3, %2 : i1\n  %10 = reg \"q_o[3:0]\" %0, %8 en %9 rst async %5, %6 : i4\n  \
    output \"q_o\" %10\n}\n";
/// The impl of `run_two_reads` with `a_o` reading `!r`: `b_o` is provable, `a_o` differs after
/// a load.
pub const TWO_READS_HALF: &str = "sc.word 1\nmodule \"run_two_reads\" {\n  \
    %0 = input \"clk_i\" : i1\n  %1 = input \"rst_ni\" : i1\n  %2 = input \"ld_i\" : i1\n  \
    %3 = input \"d_i\" : i1\n  %4 = and %2, %1 : i1\n  %5 = reg \"r\" %0, %3 en %4 : i1\n  \
    %6 = not %5 : i1\n  output \"a_o\" %6\n  output \"b_o\" %5\n}\n";
pub const EMPTY: &str = "sc.word 1\nmodule \"read_empty\" {\n}\n";

pub fn job(dir: &Path, gold: &str, text: &str) -> FrontendJob {
    let word = dir.join("impl.wir");
    std::fs::write(&word, text).unwrap();
    FrontendJob {
        ast_json: ast(gold),
        bundle_hash: "bundle-hash".to_owned(),
        word_text: word,
        top: gold.to_owned(),
        clock: ClockSpec::None,
        resets: vec![],
        reset_steps: 1,
        liberty: vec![],
        run_dir: dir.to_owned(),
        budget: Budget {
            time: Duration::from_secs(120),
            induct_work: u64::MAX,
            bmc_work: u64::MAX,
            memory_bytes: 1 << 30,
            conflicts: None,
            jobs: NonZeroUsize::new(1).unwrap(),
        },
        sim_rounds: 4,
        bmc_depth: 4,
        x_rate_limit: (1, 2),
        seed: 7,
        unroll_cap: sc_equiv::rtl::map::MapOptions::default().unroll_cap,
        sim_scope: sc_equiv::search::signature::SimScope::Latches,
        engine: sc_equiv::run::Engine::Induct,
        checker: sc_equiv::run::Checker::Certifaiger,
        gold_mul: sc_equiv::model::blast::mul::MulArch::default(),
        constants: vec![],
        ignored_outputs: vec![],
        sweep_log: None,
    }
}

pub fn certifaiger_result(name: &str) -> ProcessResult {
    let dir = Path::new(crate::manifest_dir()).join("../sc-equiv-cert/tests/fixtures");
    let read = |ext: &str| std::fs::read(dir.join(format!("{name}.{ext}"))).unwrap();
    ProcessResult {
        exit: Some(
            String::from_utf8(read("exit"))
                .unwrap()
                .trim()
                .parse()
                .unwrap(),
        ),
        stdout: read("stdout"),
        stderr: read("stderr"),
        truncated: false,
        wall: Duration::ZERO,
        peak_rss_bytes: None,
        stopped: None,
    }
}

/// A runner whose certifaiger answers with the recorded output `name`.
pub fn runner(dir: &Path, name: &str) -> FakeRunner {
    runner_with(dir, certifaiger_result(name))
}

/// A runner whose certifaiger answers with `result`.
pub fn runner_with(dir: &Path, result: ProcessResult) -> FakeRunner {
    let eq = dir.join("equiv/cert");
    let abs = |p: PathBuf| std::path::absolute(p).unwrap();
    FakeRunner::new()
        .with_identity(
            Tool::Certifaiger,
            ToolIdentity {
                path: PathBuf::from("/nix/store/x/bin/check"),
                version: "10.4.0".to_owned(),
                blake3: "00".repeat(32),
            },
        )
        .with_run(
            Tool::Certifaiger,
            [abs(eq.join("model.aig")), abs(eq.join("witness.aig"))],
            result,
        )
}

/// A runner whose certifaiger answers the partial check (`model-partial.aig` with
/// `witness-partial.aig`) with the recorded output `name`.
pub fn partial_runner(dir: &Path, name: &str) -> FakeRunner {
    let eq = dir.join("equiv/cert");
    let abs = |p: PathBuf| std::path::absolute(p).unwrap();
    FakeRunner::new()
        .with_identity(
            Tool::Certifaiger,
            ToolIdentity {
                path: PathBuf::from("/nix/store/x/bin/check"),
                version: "10.4.0".to_owned(),
                blake3: "00".repeat(32),
            },
        )
        .with_run(
            Tool::Certifaiger,
            [
                abs(eq.join("model-partial.aig")),
                abs(eq.join("witness-partial.aig")),
            ],
            certifaiger_result(name),
        )
}

/// A runner that must not be called.
pub fn no_runner() -> FakeRunner {
    FakeRunner::new()
}

/// A runner without a tool that can be started. The checker of the engine `cones` has its solver in
/// this process.
pub fn checker() -> FakeRunner {
    FakeRunner::new().checking()
}

/// The Sky130 Liberty file (needs `SC_SKY130_HD`, which `nix develop` sets).
pub fn sky130_lib() -> PathBuf {
    let dir = std::env::var("SC_SKY130_HD").expect("SC_SKY130_HD (run inside nix develop)");
    PathBuf::from(dir).join("sky130_fd_sc_hd__tt_025C_1v80.lib")
}

/// A netlist job for the recorded gold `gold` (its name is the top) and the netlist `text`.
pub fn netlist_job(dir: &Path, gold: &str, text: &str) -> sc_equiv::run::NetlistJob {
    let file = dir.join("impl.v");
    std::fs::write(&file, text).unwrap();
    let f = job(dir, gold, "");
    sc_equiv::run::NetlistJob {
        ast_json: f.ast_json,
        bundle_hash: f.bundle_hash,
        netlist: file,
        top: f.top,
        clock: f.clock,
        resets: f.resets,
        reset_steps: f.reset_steps,
        liberty: vec![sky130_lib()],
        black_boxes: Vec::new(),
        run_dir: f.run_dir,
        budget: f.budget,
        sim_rounds: f.sim_rounds,
        bmc_depth: f.bmc_depth,
        x_rate_limit: f.x_rate_limit,
        seed: f.seed,
        unroll_cap: f.unroll_cap,
        sim_scope: f.sim_scope,
        engine: f.engine,
        checker: f.checker,
        gold_mul: f.gold_mul,
        record: None,
        constants: f.constants.clone(),
        ignored_outputs: f.ignored_outputs.clone(),
        sweep_log: None,
    }
}

/// The netlist of `net_facts`: the next state as the gold case computes it, the output from
/// the high state bit (equal to `s_q == S2` only on the values of the enum type).
pub const NET_FACTS: &str = "module net_facts (clk_i, rst_ni, y_o);
  input clk_i, rst_ni;
  output y_o;
  wire n0, n1;
  wire [1:0] s_q;
  sky130_fd_sc_hd__nor2_1 g0 (.A(s_q[0]), .B(s_q[1]), .Y(n0));
  sky130_fd_sc_hd__and2b_1 g1 (.A_N(s_q[1]), .B(s_q[0]), .X(n1));
  sky130_fd_sc_hd__dfrtp_1 \\s_q_reg[0]  (.CLK(clk_i), .D(n0), .RESET_B(rst_ni), .Q(s_q[0]));
  sky130_fd_sc_hd__dfrtp_1 \\s_q_reg[1]  (.CLK(clk_i), .D(n1), .RESET_B(rst_ni), .Q(s_q[1]));
  sky130_fd_sc_hd__dfrtp_1 y_q_reg (.CLK(clk_i), .D(s_q[1]), .RESET_B(rst_ni), .Q(y_o));
endmodule
";

/// The netlist of `net_facts_cast`: the state loaded from `d_i`, the output the parity of it.
pub const NET_FACTS_CAST: &str = "module net_facts_cast (clk_i, rst_ni, d_i, y_o);
  input clk_i, rst_ni;
  input [1:0] d_i;
  output y_o;
  wire p;
  wire [1:0] s_q;
  sky130_fd_sc_hd__xor2_1 g0 (.A(s_q[0]), .B(s_q[1]), .X(p));
  sky130_fd_sc_hd__dfrtp_1 \\s_q_reg[0]  (.CLK(clk_i), .D(d_i[0]), .RESET_B(rst_ni), .Q(s_q[0]));
  sky130_fd_sc_hd__dfrtp_1 \\s_q_reg[1]  (.CLK(clk_i), .D(d_i[1]), .RESET_B(rst_ni), .Q(s_q[1]));
  sky130_fd_sc_hd__dfrtp_1 y_q_reg (.CLK(clk_i), .D(p), .RESET_B(rst_ni), .Q(y_o));
endmodule
";

/// The netlist of `net_facts_arr`: the first element counts 0 to 4, the second follows it, the
/// output register reads the table `5'b10110` of the second element as `c | (a ^ b)`.
pub const NET_FACTS_ARR: &str = "module net_facts_arr (clk_i, rst_ni, y_o);
  input clk_i, rst_ni;
  output y_o;
  wire n0, n1, n2, x1, yd;
  wire [5:0] p_q;
  sky130_fd_sc_hd__nor2_1 g0 (.A(p_q[0]), .B(p_q[2]), .Y(n0));
  sky130_fd_sc_hd__xor2_1 g1 (.A(p_q[0]), .B(p_q[1]), .X(x1));
  sky130_fd_sc_hd__and2b_1 g2 (.A_N(p_q[2]), .B(x1), .X(n1));
  sky130_fd_sc_hd__and2_1 g3 (.A(p_q[0]), .B(p_q[1]), .X(n2));
  sky130_fd_sc_hd__xor2_1 g4 (.A(p_q[3]), .B(p_q[4]), .X(yd));
  wire ye;
  sky130_fd_sc_hd__or2_1 g5 (.A(yd), .B(p_q[5]), .X(ye));
  sky130_fd_sc_hd__dfrtp_1 \\p_q_reg[0]  (.CLK(clk_i), .D(n0), .RESET_B(rst_ni), .Q(p_q[0]));
  sky130_fd_sc_hd__dfrtp_1 \\p_q_reg[1]  (.CLK(clk_i), .D(n1), .RESET_B(rst_ni), .Q(p_q[1]));
  sky130_fd_sc_hd__dfrtp_1 \\p_q_reg[2]  (.CLK(clk_i), .D(n2), .RESET_B(rst_ni), .Q(p_q[2]));
  sky130_fd_sc_hd__dfrtp_1 \\p_q_reg[3]  (.CLK(clk_i), .D(p_q[0]), .RESET_B(rst_ni), .Q(p_q[3]));
  sky130_fd_sc_hd__dfrtp_1 \\p_q_reg[4]  (.CLK(clk_i), .D(p_q[1]), .RESET_B(rst_ni), .Q(p_q[4]));
  sky130_fd_sc_hd__dfrtp_1 \\p_q_reg[5]  (.CLK(clk_i), .D(p_q[2]), .RESET_B(rst_ni), .Q(p_q[5]));
  sky130_fd_sc_hd__dfrtp_1 y_q_reg (.CLK(clk_i), .D(ye), .RESET_B(rst_ni), .Q(y_o));
endmodule
";

/// The netlist of `net_facts_port`: the format register loaded from `f_d`, the hold selection,
/// the table of the leaf as `c | (a ^ b)`.
pub const NET_FACTS_PORT: &str = "module net_facts_port (clk_i, rst_ni, hold_i, ld_i, sel_i, y_o);
  input clk_i, rst_ni, hold_i, ld_i, sel_i;
  output y_o;
  wire nsel, d0, d1, d2, g0, g1, g2, xr, yd;
  wire [2:0] f_q;
  sky130_fd_sc_hd__inv_1 g_nsel (.A(sel_i), .Y(nsel));
  sky130_fd_sc_hd__mux2_1 g_d0 (.A0(f_q[0]), .A1(nsel), .S(ld_i), .X(d0));
  sky130_fd_sc_hd__and2b_1 g_d1 (.A_N(ld_i), .B(f_q[1]), .X(d1));
  sky130_fd_sc_hd__mux2_1 g_d2 (.A0(f_q[2]), .A1(sel_i), .S(ld_i), .X(d2));
  sky130_fd_sc_hd__mux2_1 g_f0 (.A0(nsel), .A1(f_q[0]), .S(hold_i), .X(g0));
  sky130_fd_sc_hd__and2_1 g_f1 (.A(hold_i), .B(f_q[1]), .X(g1));
  sky130_fd_sc_hd__mux2_1 g_f2 (.A0(sel_i), .A1(f_q[2]), .S(hold_i), .X(g2));
  sky130_fd_sc_hd__xor2_1 g_x (.A(g0), .B(g1), .X(xr));
  sky130_fd_sc_hd__or2_1 g_y (.A(xr), .B(g2), .X(yd));
  sky130_fd_sc_hd__dfrtp_1 \\f_q_reg[0]  (.CLK(clk_i), .D(d0), .RESET_B(rst_ni), .Q(f_q[0]));
  sky130_fd_sc_hd__dfrtp_1 \\f_q_reg[1]  (.CLK(clk_i), .D(d1), .RESET_B(rst_ni), .Q(f_q[1]));
  sky130_fd_sc_hd__dfrtp_1 \\f_q_reg[2]  (.CLK(clk_i), .D(d2), .RESET_B(rst_ni), .Q(f_q[2]));
  sky130_fd_sc_hd__dfrtp_1 y_q_reg (.CLK(clk_i), .D(yd), .RESET_B(rst_ni), .Q(y_o));
endmodule
";

/// Every phase of a run and its steps: a handle built on this list stops a debug build at a
/// phase the run opens and the list leaves out.
const ALL_PHASES: &[&str] = &[
    "read",
    "miter",
    "induct",
    "cert",
    "ric3",
    "bmc",
    "cover",
    "gold",
    "impl",
    "write",
    "x-rate",
    "sim-model",
    "prune",
    "candidates",
    "bmc-search",
    "bmc-claims",
    "cover-bmc-search",
    "cover-induct",
];

/// Runs `f` with a handle for the step `check` under a phase log, and returns its result and
/// the phase paths (`induct/prune`) in the order they begin. The handle is made inside the
/// recording subscriber, so its spans belong to it.
pub fn with_phase_log<T>(f: impl FnOnce(&Live) -> T) -> (T, Vec<String>) {
    let log = PhaseLog::default();
    let r = log.record(|| {
        let live = Live::for_step(0, "check".to_owned(), "equiv.check", ALL_PHASES, &[], &[]);
        f(&live)
    });
    (r, log.paths())
}

/// The run of `job` with the engine `cones`, in a folder of its own.
pub fn cones_run(job: &sc_equiv::run::NetlistJob) -> sc_equiv::run::Report {
    let d = tempfile::tempdir().unwrap();
    let mut j = job.clone();
    d.path().clone_into(&mut j.run_dir);
    j.engine = sc_equiv::run::Engine::Cones;
    let r = sc_equiv::run::run_netlist(&j, &checker(), &CountingMeter::new(u64::MAX));
    let c = r.verdict.counts();
    assert_eq!(c.internal_errors, 0, "{:?}", r.diagnostics);
    r
}

/// The engine `cones` gives the verdict `want` of the present engine on `job`.
pub fn cones_agree(job: &sc_equiv::run::NetlistJob, want: RunStatus) {
    let r = cones_run(job);
    assert_eq!(r.verdict.status(), want, "cones: {:?}", r.diagnostics);
}
