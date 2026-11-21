//! The RTL trace of `ibex.minimal` (`bench timing-correlate --design ibex.minimal --rtl-trace`):
//! the RTL of the variant (the files of its `filelist.f`, the RTL that the flow synthesises) runs
//! a small program in Verilator and writes an FST trace, the workload of the replay of a
//! simulation (page `design/power/power-analysis`).
//!
//! - **Testbench.** `bench/reference/ibex-sim/tb.sv` (ours): a clock, a reset, one memory on the
//!   instruction and the data port that grants in the cycle of the request, a program loaded by
//!   `$readmemh` from a plusarg, an end on a store to a fixed address. `--binary --trace-fst
//!   --timing`, all signals traced (Verilator cannot trace only the registers), no struct
//!   splitting, so a register of a packed struct type is one vector like its flops.
//! - **Programs.** `bench/reference/ibex-sim/programs/*.c`, each self-checking (0 is a pass),
//!   built with `riscv32-none-elf-gcc` of the `ref` shell (`-march=rv32imc_zicsr`, `-O2`, no
//!   libraries) with `crt0.S` and `link.ld`; the binary is written as words of hex, one per line.
//! - **Checks.** Every tool must succeed. The translation and the build print no warning and no
//!   error (`UNOPTFLAT` is turned off: the three circular paths that the page names), the run
//!   prints nothing but the `TEST PASSED` line and the lines of Verilator that start with `- `,
//!   ends with exit code 0, and the FST must exist. A failed program fails the step. A data
//!   access of the program outside its memory fails it too (the testbench).
//! - **Mapping.** The trace of each program is read with `sc-wave` and paired with the
//!   flops and ports of the routed reference netlist by the register name rule
//!   (`sc_core::reg_name`) and by the packed-array layout; every class is counted and named in
//!   `<program>/mapping.txt` ([`sc_replay::Mapping`]). The flops come from the compiled library
//!   (`sc_replay::Netlist`), every other sequential cell is a class of its own. The toggles of
//!   the unpaired bits of a register with flops are counted from the release of the reset.
//!
//! Work folder: `out/timing/ibex.minimal/rtl-trace/`. Not part of CI.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use sc_wave::{ActivityOptions, Wave};

use super::power_saif::run_measured_for;

/// The design of the testbench.
const DESIGN: &str = "ibex.minimal";

/// The folder of the testbench and the programs, from the root of the repository.
const SIM: &str = "bench/reference/ibex-sim";

/// The routed reference netlist, from the root of the repository.
const NETLIST: &str = "bench/reference/ibex-routed/netlist.v.zst";

/// The top module of the netlist and the scope of the design in the trace.
pub(super) const TOP: &str = "ibex_minimal_synth";
pub(super) const SCOPE: &str = "ibex_tb/dut";

/// The wall time limit of the build and of one run.
pub(super) const LIMIT: Duration = Duration::from_mins(30);

/// The flags of the Verilator translation, before the files. `-Wno-UNOPTFLAT` leaves out the one
/// warning that the page names (the three circular combinational paths of the RTL); every other
/// warning fails the step.
pub(super) const FLAGS: [&str; 7] = [
    "--binary",
    "--trace-fst",
    "--timing",
    "--timescale",
    "1ns/1ps",
    "-Wno-UNOPTFLAT",
    "--top-module",
];

/// [`FLAGS`] for a build that writes a VCD (`--trace`) instead of an FST. The same testbench and
/// RTL; the VCD is the file that `OpenSTA` reads. That the VCD files hold what the FST files hold
/// is checked, not assumed (`rtl_error::vcd_check`: the replay of the RTL VCD against the replay of
/// the RTL FST net by net, and the exact check of the gate-level VCD against the RTL VCD).
pub(super) fn flags(vcd: bool) -> Vec<&'static str> {
    FLAGS
        .iter()
        .map(|f| {
            if vcd && *f == "--trace-fst" {
                "--trace"
            } else {
                f
            }
        })
        .collect()
}

/// The reset input of the testbench in the trace.
const RESET: &str = "ibex_tb.rst_ni";

/// The jobs of the Verilator build.
pub(super) const JOBS: usize = 8;

/// The compiler of the programs and its binary utility, from the `ref` shell.
const GCC: &str = "riscv32-none-elf-gcc";
const OBJCOPY: &str = "riscv32-none-elf-objcopy";

/// What one program did.
#[derive(Debug, Clone)]
pub struct Run {
    /// The program.
    pub name: String,
    /// The cycles it ran, from the line of the testbench.
    pub cycles: u64,
    /// The size of the program in words.
    pub words: usize,
    /// The size of the FST in bytes.
    pub bytes: u64,
    /// The wall time of the simulation.
    pub time: Duration,
    /// The memory that Verilator reports for the simulation, in MB (its last report line).
    pub allocated_mb: u64,
    /// The path of the FST.
    pub fst: PathBuf,
}

/// The words of `bin` (little endian, the last one padded with zeros) as lines of 8 hex digits.
#[must_use]
pub fn hex_words(bin: &[u8]) -> String {
    let mut out = String::with_capacity(bin.len() / 4 * 9 + 9);
    for w in bin.chunks(4) {
        let mut b = [0u8; 4];
        b[..w.len()].copy_from_slice(w);
        let _ = writeln!(out, "{:08x}", u32::from_le_bytes(b));
    }
    out
}

/// The programs of the testbench that the replay on our own netlist (`bench corpus pnr
/// --rtl-trace`) reads, in step order.
pub(crate) const PROGRAMS: [&str; 2] = ["loop_mem", "muldiv"];

/// The command that builds the traces.
pub(crate) const BUILD_COMMAND: &str = "bench timing-correlate --design ibex.minimal --rtl-trace";

/// The clock of the design in the trace, the `clock` of `power.replay`.
pub(crate) const REPLAY_CLOCK: &str = super::rtl_exact::CLOCK;

/// The scope of the design in the trace, the `scope` of `power.replay`.
pub(crate) const REPLAY_SCOPE: &str = SCOPE;

/// A built trace of one program: the parameters of its `power.replay`.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct Trace {
    /// The program.
    pub program: String,
    /// The FST of the RTL run.
    pub fst: PathBuf,
    /// The first tick of the window: the release of the reset (`begin` of `power.replay`).
    pub begin: u64,
}

/// The traces of [`PROGRAMS`] below `root`, each with the release of its reset.
///
/// # Errors
/// A missing trace (the message names the command that builds it) or one that has no reset
/// release.
pub(crate) fn traces(root: &Path) -> Result<Vec<Trace>> {
    traces_with(root, |fst| {
        let wave = Wave::open(fst).map_err(|d| anyhow::anyhow!("{}", d.message))?;
        reset_release(&wave)
    })
}

/// [`traces`] with the reader of the release of the reset given.
fn traces_with(root: &Path, begin: impl Fn(&Path) -> Result<u64>) -> Result<Vec<Trace>> {
    let work = root.join("out/timing").join(DESIGN).join("rtl-trace");
    PROGRAMS
        .iter()
        .map(|p| {
            let fst = work.join(p).join("trace.fst");
            if !fst.is_file() {
                bail!(
                    "no RTL trace of `{p}` at {}: run `cargo xtask {BUILD_COMMAND}` first",
                    fst.display()
                );
            }
            let begin = begin(&fst).with_context(|| format!("the trace {}", fst.display()))?;
            Ok(Trace {
                program: (*p).to_owned(),
                fst,
                begin,
            })
        })
        .collect()
}

/// The memory in MB of the line `... allocated N MB` that Verilator prints at the end of a run.
#[must_use]
pub fn allocated_mb(out: &str) -> Option<u64> {
    let rest = out.lines().find_map(|l| l.split_once("allocated "))?.1;
    rest.split_whitespace().next()?.parse().ok()
}

/// The cycles of the pass line of the testbench: `TEST PASSED cycles=N`.
///
/// # Errors
/// The text has no such line.
pub fn passed_cycles(out: &str) -> Result<u64> {
    out.lines()
        .find_map(|l| l.strip_prefix("TEST PASSED cycles="))
        .and_then(|n| n.trim().parse().ok())
        .with_context(|| {
            let tail: Vec<&str> = out.lines().rev().take(5).collect();
            format!(
                "the program did not pass; the last lines:\n{}",
                tail.join("\n")
            )
        })
}

/// The lines of the translation and the build that are a warning or an error: the diagnostics of
/// Verilator (they start with `%`) and the ones of the C++ compiler.
#[must_use]
pub fn build_problems(text: &str) -> Vec<&str> {
    text.lines()
        .filter(|l| l.starts_with('%') || l.contains("warning:") || l.contains("error:"))
        .collect()
}

/// The lines of the output of a run that a clean run does not print: it prints the pass line and
/// the report lines of Verilator (they start with `- `), nothing else.
#[must_use]
pub fn run_problems(text: &str) -> Vec<&str> {
    text.lines()
        .filter(|l| {
            !l.trim().is_empty() && !l.starts_with("- ") && !l.starts_with("TEST PASSED cycles=")
        })
        .collect()
}

/// The first line that `tool arg` prints.
fn first_line_of(tool: &Path, arg: &str) -> Result<String> {
    let out = Command::new(tool)
        .arg(arg)
        .output()
        .with_context(|| format!("cannot run {} {arg}", tool.display()))?;
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .next()
        .map(str::to_owned)
        .with_context(|| format!("{} {arg} printed nothing", tool.display()))
}

fn tool(name: &str, var: &str) -> Result<PathBuf> {
    let dir = std::env::var_os(var)
        .map(PathBuf::from)
        .with_context(|| format!("{var} is not set (run inside `nix develop .#ref`)"))?;
    let p = dir.join("bin").join(name);
    if !p.exists() {
        bail!("{} does not exist", p.display());
    }
    Ok(p)
}

/// Runs the programs of `ibex.minimal` in the RTL simulation and maps the trace to the routed
/// netlist.
///
/// # Errors
/// A tool that fails, a program that does not pass, a missing file.
#[allow(clippy::cast_precision_loss, reason = "a size in MB for a report")]
pub fn run(t: &super::Tools, names: &[String]) -> Result<()> {
    let root = t.root.as_path();
    if names != [DESIGN.to_owned()] {
        bail!("--rtl-trace has a testbench for `{DESIGN}` only: use --design {DESIGN}");
    }
    let verilator = tool("verilator", "SC_VERILATOR")?;
    let work = root.join("out/timing").join(DESIGN).join("rtl-trace");
    std::fs::create_dir_all(&work)?;
    // A clean build every time: the time of the build is a figure of the report.
    let obj = work.join("obj");
    if obj.exists() {
        std::fs::remove_dir_all(&obj)?;
    }
    let sim = root.join(SIM);

    // The RTL of the variant, as the flow reads it.
    let pkg = crate::pulp::package()?;
    let dir = pkg.join("ibex/variants/minimal");
    let list = crate::pulp::filelist::parse(
        &std::fs::read_to_string(dir.join("filelist.f"))
            .with_context(|| format!("cannot read {}/filelist.f", dir.display()))?,
        &dir,
    )?;

    let versions = format!(
        "{}\n{}\n",
        first_line_of(&verilator, "--version")?,
        first_line_of(Path::new(GCC), "--version")?
    );
    let (build_time, peak_build) = translate_and_build(&work, &verilator, &list, &sim, false)?;
    println!(
        "verilator build: {:.0} s, peak {} MB",
        build_time.as_secs_f64(),
        peak_build / 1024
    );

    let mut programs: Vec<PathBuf> = std::fs::read_dir(sim.join("programs"))
        .with_context(|| format!("cannot read {}/programs", sim.display()))?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|e| e == "c"))
        .collect();
    programs.sort();
    if programs.is_empty() {
        bail!("{}/programs has no program", sim.display());
    }
    let mut runs = Vec::new();
    for p in &programs {
        runs.push(run_program(&work, &sim, p)?);
    }
    let mut summary = versions;
    for r in &runs {
        let _ = writeln!(
            summary,
            "{}: {} words, {} cycles, FST {:.1} MB, {:.1} s, {} MB allocated",
            r.name,
            r.words,
            r.cycles,
            r.bytes as f64 / 1e6,
            r.time.as_secs_f64(),
            r.allocated_mb
        );
    }
    print!("{summary}");
    std::fs::write(work.join("summary.txt"), &summary)?;

    let design = load_design(root, &work)?;
    for r in &runs {
        let report = map_report(&design, &r.fst)?;
        println!("mapping of the trace of {}:\n{report}", r.name);
        std::fs::write(work.join(&r.name).join("mapping.txt"), &report)?;
    }
    // The exact check: the routed netlist with our cell models under the same programs.
    let netlist_text = std::fs::read(work.join("netlist.v"))?;
    let gate = super::rtl_exact::build_gate(
        &work,
        &verilator,
        &list,
        &sim,
        &design,
        &netlist_text,
        false,
    )?;
    for r in &runs {
        let dir = work.join(&r.name);
        let fst = super::rtl_exact::run_traced(&gate, &dir, &r.name, "trace_gate.fst", r.cycles)?;
        let report = super::rtl_exact::exact_check(&design, &r.fst, &fst)?;
        println!("exact check of {}:\n{report}", r.name);
        std::fs::write(dir.join("exact.txt"), &report)?;
    }
    let programs = vcd_programs(
        &work,
        &verilator,
        &list,
        &sim,
        &design,
        &netlist_text,
        &runs,
    )?;
    super::rtl_error::run(t, &work, &design, &programs)
}

/// The same two simulators built to write a VCD, the file `OpenSTA` reads, and the VCD runs of
/// every program. The runs must pass with the cycles of the FST runs.
fn vcd_programs(
    work: &Path,
    verilator: &Path,
    list: &crate::pulp::filelist::FileList,
    sim: &Path,
    design: &sc_db::Snapshot,
    netlist_text: &[u8],
    runs: &[Run],
) -> Result<Vec<super::rtl_error::Program>> {
    let (vcd_time, _) = translate_and_build(work, verilator, list, sim, true)?;
    let gate_vcd =
        super::rtl_exact::build_gate(work, verilator, list, sim, design, netlist_text, true)?;
    println!(
        "verilator build for the VCD: {:.0} s",
        vcd_time.as_secs_f64()
    );
    let mut programs = Vec::new();
    for r in runs {
        let dir = work.join(&r.name);
        programs.push(super::rtl_error::Program {
            name: r.name.clone(),
            rtl_fst: r.fst.clone(),
            rtl_vcd: super::rtl_exact::run_traced(
                &work.join("obj_vcd/sim"),
                &dir,
                &r.name,
                "trace.vcd",
                r.cycles,
            )?,
            gate_vcd: super::rtl_exact::run_traced(
                &gate_vcd,
                &dir,
                &r.name,
                "trace_gate.vcd",
                r.cycles,
            )?,
        });
    }
    Ok(programs)
}

/// The Verilator translation and the C++ build of the testbench and the RTL of the variant, in
/// `work/obj`. Returns the wall time of both and the peak resident set in kB.
fn translate_and_build(
    work: &Path,
    verilator: &Path,
    list: &crate::pulp::filelist::FileList,
    sim: &Path,
    vcd: bool,
) -> Result<(Duration, u64)> {
    let headers = link_headers(work, list)?;
    let obj = if vcd { "obj_vcd" } else { "obj" };
    if vcd && work.join(obj).exists() {
        std::fs::remove_dir_all(work.join(obj))?;
    }
    let mut cmd = Command::new(verilator);
    cmd.current_dir(work)
        .args(flags(vcd))
        .args(["ibex_tb", "--Mdir", obj, "-o", "sim"])
        .args(["-j", &JOBS.to_string()])
        .args(list.defines.iter().map(|d| format!("+define+{d}")))
        .arg(format!("+incdir+{}", headers.display()))
        .args(&list.sources)
        .arg(sim.join("tb.sv"));
    let log = work.join(if vcd {
        "verilator-vcd.log"
    } else {
        "verilator.log"
    });
    let (ok, text, wall, rss) = run_measured_for(cmd, &log, "verilator", LIMIT)?;
    let bad = build_problems(&text);
    if !ok || !bad.is_empty() {
        bail!(
            "verilator {} (see {}):\n{}",
            if ok { "printed warnings" } else { "failed" },
            log.display(),
            bad.iter().take(10).copied().collect::<Vec<_>>().join("\n")
        );
    }
    Ok((wall, rss))
}

/// A folder `work/include` with a link to each header that the sources reach by `` `include ``.
/// Verilator searches every include directory for modules too, so the directories of the file
/// list (the whole library of primitives) would pull in files the flow never reads; the headers
/// alone cannot.
fn link_headers(work: &Path, list: &crate::pulp::filelist::FileList) -> Result<PathBuf> {
    let dir = work.join("include");
    if dir.exists() {
        std::fs::remove_dir_all(&dir)?;
    }
    std::fs::create_dir_all(&dir)?;
    for h in crate::pulp::filelist::headers(list)? {
        let name = h.file_name().context("a header with no name")?;
        let link = dir.join(name);
        if link.exists() {
            bail!("two headers are called {}", name.to_string_lossy());
        }
        std::os::unix::fs::symlink(&h, &link)?;
    }
    Ok(dir)
}

/// Builds `program` and runs it; the run must pass.
fn run_program(work: &Path, sim: &Path, program: &Path) -> Result<Run> {
    let name = program
        .file_stem()
        .and_then(|s| s.to_str())
        .context("a program with no name")?
        .to_owned();
    let dir = work.join(&name);
    std::fs::create_dir_all(&dir)?;
    let elf = dir.join(format!("{name}.elf"));
    let mut gcc = Command::new(GCC);
    gcc.args([
        "-march=rv32imc_zicsr",
        "-mabi=ilp32",
        "-O2",
        "-Wall",
        "-Werror",
        "-ffreestanding",
        "-nostdlib",
        "-nostartfiles",
        "-static",
        "-Wl,--no-warn-rwx-segments",
        "-T",
    ])
    .arg(sim.join("link.ld"))
    .arg(sim.join("crt0.S"))
    .arg(program)
    .arg("-o")
    .arg(&elf);
    let (ok, text, _, _) = run_measured_for(gcc, &dir.join("gcc.log"), GCC, LIMIT)?;
    if !ok {
        bail!("{GCC} failed on {}:\n{text}", program.display());
    }
    let bin = dir.join(format!("{name}.bin"));
    let mut objcopy = Command::new(OBJCOPY);
    objcopy.args(["-O", "binary"]).arg(&elf).arg(&bin);
    let (ok, text, _, _) = run_measured_for(objcopy, &dir.join("objcopy.log"), OBJCOPY, LIMIT)?;
    if !ok {
        bail!("{OBJCOPY} failed on {}:\n{text}", elf.display());
    }
    let bytes = std::fs::read(&bin)?;
    let hex = dir.join(format!("{name}.hex"));
    std::fs::write(&hex, hex_words(&bytes))?;

    let fst = dir.join("trace.fst");
    let _ = std::fs::remove_file(&fst);
    let mut run = Command::new(work.join("obj/sim"));
    run.current_dir(&dir)
        .arg(format!("+program={}", hex.display()))
        .arg(format!("+trace={}", fst.display()));
    let (ok, text, wall, _) = run_measured_for(run, &dir.join("sim.log"), "the simulation", LIMIT)?;
    let bad = run_problems(&text);
    if !ok || !bad.is_empty() {
        bail!(
            "the simulation of {name} {} (see {}):\n{}",
            if ok {
                "printed more than a clean run does"
            } else {
                "failed"
            },
            dir.join("sim.log").display(),
            if bad.is_empty() {
                text.lines().rev().take(5).collect::<Vec<_>>().join("\n")
            } else {
                bad.iter().take(10).copied().collect::<Vec<_>>().join("\n")
            }
        );
    }
    let cycles = passed_cycles(&text).with_context(|| format!("program {name}"))?;
    let size = std::fs::metadata(&fst)
        .with_context(|| format!("the simulation of {name} wrote no {}", fst.display()))?
        .len();
    let allocated_mb = allocated_mb(&text)
        .with_context(|| format!("the run of {name} did not report its memory"))?;
    Ok(Run {
        name,
        cycles,
        words: bytes.len().div_ceil(4),
        bytes: size,
        time: wall,
        allocated_mb,
        fst,
    })
}

/// The tick at which [`RESET`] rises after its fall, from the activity of the trace: the first
/// tick from which a window to the end holds no tick at 0.
///
/// # Errors
/// The trace has no such variable, or it does not fall once and rise once.
pub fn reset_release(wave: &Wave) -> Result<u64> {
    let v = (0..wave.vars().len())
        .find(|&v| wave.full_file_name(v) == RESET)
        .with_context(|| format!("the trace has no `{RESET}`"))?;
    let from = |begin: u64| -> Result<sc_wave::BitActivity> {
        let a = wave
            .activity(
                &[v],
                &ActivityOptions {
                    begin: Some(begin),
                    ..ActivityOptions::default()
                },
            )
            .map_err(|d| anyhow::anyhow!("{}", d.message))?;
        a.vars
            .first()
            .and_then(|s| a.of(s).first().copied())
            .with_context(|| format!("no activity for `{RESET}`"))
    };
    let (start, end) = (wave.start_time(), wave.end_time().unwrap_or(0));
    let all = from(start)?;
    if all.transitions != 2 || all.zero == 0 || all.x != 0 || all.z != 0 {
        bail!(
            "`{RESET}` changes {} times with {} ticks at 0 and {} at x or z: expected one fall and one rise",
            all.transitions,
            all.zero,
            all.x + all.z
        );
    }
    // Two changes with a tick at 0 and a first value of 1 (the tick before the fall is at 1,
    // see the testbench) end high; a trace that starts low and ends low has the same counts.
    if end == 0 || from(end - 1)?.one == 0 {
        bail!("`{RESET}` is not high at the end of the trace");
    }
    // The least `b` whose window `[b, end]` has no tick at 0 is the tick of the rise.
    let (mut lo, mut hi) = (start, end);
    while lo + 1 < hi {
        let mid = lo + (hi - lo) / 2;
        if from(mid)?.zero > 0 {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    Ok(hi)
}

/// Reads the routed reference netlist with the compiled library, as a design.
fn load_design(root: &Path, work: &Path) -> Result<sc_db::Snapshot> {
    let netlist = root.join(NETLIST);
    let packed =
        std::fs::read(&netlist).with_context(|| format!("cannot read {}", netlist.display()))?;
    let plain = zstd::stream::decode_all(&packed[..])
        .with_context(|| format!("cannot decompress {}", netlist.display()))?;
    let plain_path = work.join("netlist.v");
    std::fs::write(&plain_path, &plain)?;
    let libs = super::design::sky130()?;
    let (parsed, _) =
        sc_verilog::read(&plain, "netlist.v").map_err(|d| anyhow::anyhow!("netlist.v: {d:?}"))?;
    let mut db = sc_db::Db::new();
    let mut t = db.begin();
    t.set_libs(libs).map_err(|e| anyhow::anyhow!("{e:?}"))?;
    let _ = t.commit("libs");
    let mut t = db.begin();
    sc_io::verilog::load(&[parsed], Some(TOP), &mut t)
        .map_err(|d| anyhow::anyhow!("load: {d:?}"))?;
    let _ = t.commit("netlist");
    // The constraints of the flow: the power of the counts needs the slews and the loads.
    let sdc = std::fs::read_to_string(root.join("bench/reference/ibex-routed/flow.sdc"))?;
    let mut t = db.begin();
    t.add_constraints(
        "flow.sdc",
        "default",
        super::design::read_sdc(&sdc, "flow.sdc")?,
    )
    .map_err(|e| anyhow::anyhow!("{e:?}"))?;
    let _ = t.commit("constraints");
    Ok(db.snapshot())
}

/// Reads a trace and renders its mapping to the netlist (the library code that `power.replay`
/// calls).
fn map_report(snap: &sc_db::Snapshot, fst: &Path) -> Result<String> {
    let nl = sc_replay::Netlist::new(&snap.design).map_err(|d| anyhow::anyhow!("{}", d.message))?;
    let wave = Wave::open(fst).map_err(|d| anyhow::anyhow!("{}", d.message))?;
    let begin = reset_release(&wave)?;
    let t = sc_replay::read_trace(&wave, SCOPE).map_err(|d| anyhow::anyhow!("{}", d.message))?;
    let mut m = sc_replay::map_names(&nl.flop_names(), &nl.other_seq(), &nl.port_names(), &t.bits);
    let toggles = sc_replay::bit_toggles(&wave, &t.bits, &m.pending, Some(begin), None)
        .map_err(|d| anyhow::anyhow!("{}", d.message))?;
    m.split_unpaired(&t.bits, &toggles);
    let mut out = m.render();
    for n in m.diagnostics() {
        let _ = writeln!(out, "note {}: {}", n.code().as_str(), n.message);
    }
    let _ = writeln!(
        out,
        "toggles are counted from the release of the reset, tick {begin}"
    );
    let _ = writeln!(
        out,
        "trace bits outside the design scope `{SCOPE}`: {}",
        t.outside
    );
    let _ = writeln!(out, "trace variables that are no bit vectors (not read):");
    for (k, n) in &t.not_bits {
        let _ = writeln!(out, "  {k}: {n}");
    }
    if t.not_bits.is_empty() {
        let _ = writeln!(out, "  none");
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn words_are_little_endian_hex_lines_and_the_last_is_padded() {
        assert_eq!(
            hex_words(&[0x13, 0x00, 0x00, 0x00, 0xef, 0xbe]),
            "00000013\n0000beef\n"
        );
        assert_eq!(hex_words(&[]), "");
    }

    #[test]
    fn the_memory_is_read_from_the_report_line_of_verilator() {
        let out = "- Verilator: cpu 0.102 s on 1 threads; allocated 41 MB\n";
        assert_eq!(allocated_mb(out), Some(41));
        assert_eq!(allocated_mb("nothing"), None);
        assert_eq!(allocated_mb("allocated many MB"), None);
    }

    #[test]
    fn the_pass_line_gives_the_cycles_and_anything_else_is_a_failure() {
        assert_eq!(passed_cycles("x\nTEST PASSED cycles=1234\n").unwrap(), 1234);
        for bad in ["", "TEST FAILED code=0x1 cycles=5", "TEST PASSED cycles=x"] {
            assert!(passed_cycles(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn the_translation_allows_no_warning_but_the_one_named() {
        assert!(FLAGS.contains(&"-Wno-UNOPTFLAT"));
        assert!(!FLAGS.iter().any(|f| f.contains("fatal")), "{FLAGS:?}");
        // No other warning is switched off.
        assert_eq!(FLAGS.iter().filter(|f| f.starts_with("-Wno")).count(), 1);
    }

    #[test]
    fn a_warning_or_an_error_of_the_build_is_a_problem_and_the_reports_are_not() {
        let clean = "- V e r i l a t i o n   R e p o r t: Verilator 5.052\n\
                     make: Entering directory 'obj'\n\
                     g++ -Os -I. -c -o verilated.o verilated.cpp\n\
                     - Verilator: Walltime 4.7 s\n";
        assert_eq!(build_problems(clean), Vec::<&str>::new());
        for bad in [
            "%Warning-PINMISSING: a.sv:3:4: Cell has missing pin: 'x_i'",
            "%Warning-WIDTH: a.sv:3:4: Operator ASSIGN expects 4 bits",
            "%Error: a.sv:1:1: syntax error",
            "a.cpp:3:4: warning: unused variable",
            "a.cpp:3:4: error: expected ;",
        ] {
            assert_eq!(build_problems(&format!("{clean}{bad}\n")), vec![bad]);
        }
    }

    #[test]
    fn a_run_prints_the_pass_line_and_the_reports_and_nothing_else() {
        let clean = "TEST PASSED cycles=17724\n\
                     - tb.sv:137: Verilog $finish\n\
                     - S i m u l a t i o n   R e p o r t: Verilator 5.052\n\
                     \n\
                     - Verilator: $finish at 177us\n";
        assert_eq!(run_problems(clean), Vec::<&str>::new());
        for bad in [
            "%Warning: tb.sv:130: $readmemh file does not exist",
            "ERROR: something",
            "TEST PASSED",
        ] {
            assert_eq!(run_problems(&format!("{clean}{bad}\n")), vec![bad]);
        }
    }

    #[test]
    fn a_missing_trace_names_the_command_that_builds_it() {
        let root = std::env::temp_dir().join(format!("sc-rtl-trace-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let e = traces(&root).unwrap_err().to_string();
        assert!(e.contains("no RTL trace of `loop_mem`"), "{e}");
        assert!(
            e.contains("bench timing-correlate --design ibex.minimal --rtl-trace"),
            "{e}"
        );
    }

    #[test]
    fn the_traces_are_the_fst_and_the_begin_of_each_program_in_order() {
        let root = std::env::temp_dir().join(format!("sc-rtl-trace-ok-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let work = root.join("out/timing/ibex.minimal/rtl-trace");
        for p in PROGRAMS {
            std::fs::create_dir_all(work.join(p)).unwrap();
            std::fs::write(work.join(p).join("trace.fst"), b"x").unwrap();
        }
        let got = traces_with(&root, |f| {
            Ok(if f.to_string_lossy().contains("muldiv") {
                7
            } else {
                3
            })
        })
        .unwrap();
        assert_eq!(got.len(), 2);
        assert_eq!((got[0].program.as_str(), got[0].begin), ("loop_mem", 3));
        assert_eq!((got[1].program.as_str(), got[1].begin), ("muldiv", 7));
        assert_eq!(got[1].fst, work.join("muldiv/trace.fst"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn the_trace_run_takes_no_other_mode_knob_or_corner() {
        let root = Path::new("/nonexistent");
        let run = |set: &[&str], corners: &[&str], other: bool| {
            super::super::run_rtl_trace(root, &[], &names(set), &names(corners), other)
                .unwrap_err()
                .to_string()
        };
        assert!(run(&["a=1"], &[], false).contains("drop --set"));
        assert!(run(&[], &["ss"], false).contains("drop --corner"));
        assert!(run(&[], &[], true).contains("drop --power"));
    }

    /// A trace of the reset and one register: `q[1]` rises at 5 ns, before the release of the
    /// reset (95 ns), `q[0]` after it, and `r` rises once before it and never after.
    const VCD: &str = "$timescale 1ps $end\n\
$scope module ibex_tb $end\n$var wire 1 ! rst_ni $end\n$scope module dut $end\n\
$var wire 2 \" q [1:0] $end\n$var wire 1 # r $end\n$var wire 1 $ s $end\n\
$upscope $end\n$upscope $end\n$enddefinitions $end\n\
#0\n$dumpvars\n1!\nb00 \"\n0#\n0$\n$end\n\
#1000\n0!\n#5000\n1#\nb10 \"\n#95000\n1!\n#100000\nb11 \"\n#200000\nb10 \"\n#300000\n";

    fn wave(vcd: &str) -> Wave {
        Wave::from_vcd_bytes(vcd.as_bytes())
            .map_err(|d| d.message)
            .unwrap()
    }

    #[test]
    fn the_reset_is_released_at_the_tick_of_its_rise() {
        assert_eq!(reset_release(&wave(VCD)).unwrap(), 95_000);
    }

    #[test]
    fn a_reset_that_does_not_fall_and_rise_once_is_an_error() {
        for (vcd, what) in [
            (VCD.replace("#95000\n1!\n", ""), "changes 1 times"),
            (VCD.replace("#1000\n0!\n", ""), "changes 0 times"),
            (
                VCD.replace("#1000\n0!", "#1000\n1!")
                    .replace("\n1!\nb00", "\n0!\nb00")
                    .replace("#95000\n1!", "#95000\n0!"),
                "not high",
            ),
            (
                VCD.replace("$var wire 1 ! rst_ni", "$var wire 1 ! other"),
                "no `ibex_tb.rst_ni`",
            ),
        ] {
            let e = reset_release(&wave(&vcd)).unwrap_err().to_string();
            assert!(e.contains(what), "{what}: {e}");
        }
    }
}
