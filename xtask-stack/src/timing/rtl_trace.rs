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
//!   `<program>/mapping.txt` ([`Mapping`]). The flops come from the compiled library (`power_regs`), every
//!   other sequential cell is a class of its own. Toggles are counted from the release of the
//!   reset.
//!
//! Work folder: `out/timing/ibex.minimal/rtl-trace/`. Not part of CI.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use sc_core::reg_name::{self, Key};
use sc_wave::{ActivityOptions, VarKind, Wave};

use super::power_regs::{OtherSeq, PortInfo, Registers};
use super::power_saif::run_measured_for;

/// The design of the testbench.
const DESIGN: &str = "ibex.minimal";

/// The folder of the testbench and the programs, from the root of the repository.
const SIM: &str = "bench/reference/ibex-sim";

/// The routed reference netlist, from the root of the repository.
const NETLIST: &str = "bench/reference/ibex-routed/netlist.v.zst";

/// The top module of the netlist and the scope of the design in the trace.
const TOP: &str = "ibex_minimal_synth";
const SCOPE: &str = "ibex_tb.dut.";

/// The wall time limit of the build and of one run.
const LIMIT: Duration = Duration::from_mins(30);

/// How many names a class keeps.
const FIRST: usize = 5;

/// The flags of the Verilator translation, before the files. `-Wno-UNOPTFLAT` leaves out the one
/// warning that the page names (the three circular combinational paths of the RTL); every other
/// warning fails the step.
const FLAGS: [&str; 7] = [
    "--binary",
    "--trace-fst",
    "--timing",
    "--timescale",
    "1ns/1ps",
    "-Wno-UNOPTFLAT",
    "--top-module",
];

/// The reset input of the testbench in the trace.
const RESET: &str = "ibex_tb.rst_ni";

/// The jobs of the Verilator build.
const JOBS: usize = 8;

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
pub fn run(root: &Path, names: &[String]) -> Result<()> {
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
    let (build_time, peak_build) = translate_and_build(&work, &verilator, &list, &sim)?;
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

    let netlist = load_netlist(root, &work)?;
    for r in &runs {
        let report = map_report(&netlist, &r.fst)?;
        println!("mapping of the trace of {}:\n{report}", r.name);
        std::fs::write(work.join(&r.name).join("mapping.txt"), &report)?;
    }
    Ok(())
}

/// The Verilator translation and the C++ build of the testbench and the RTL of the variant, in
/// `work/obj`. Returns the wall time of both and the peak resident set in kB.
fn translate_and_build(
    work: &Path,
    verilator: &Path,
    list: &crate::pulp::filelist::FileList,
    sim: &Path,
) -> Result<(Duration, u64)> {
    let headers = link_headers(work, list)?;
    let mut cmd = Command::new(verilator);
    cmd.current_dir(work)
        .args(FLAGS)
        .args(["ibex_tb", "--Mdir", "obj", "-o", "sim"])
        .args(["-j", &JOBS.to_string()])
        .args(list.defines.iter().map(|d| format!("+define+{d}")))
        .arg(format!("+incdir+{}", headers.display()))
        .args(&list.sources)
        .arg(sim.join("tb.sv"));
    let (ok, text, wall, rss) =
        run_measured_for(cmd, &work.join("verilator.log"), "verilator", LIMIT)?;
    let bad = build_problems(&text);
    if !ok || !bad.is_empty() {
        bail!(
            "verilator {} (see {}):\n{}",
            if ok { "printed warnings" } else { "failed" },
            work.join("verilator.log").display(),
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

// ---- the mapping --------------------------------------------------------------------------

/// A bit of the trace below the design scope: its name without the scope, with the bit index
/// appended, its toggles after the reset and the variable it is a bit of.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TraceBit {
    /// `i_ibex.i_ibex_top.u_ibex_core.id_stage_i.id_fsm_q[1]`.
    pub name: String,
    /// The changes between 0 and 1 from the release of the reset to the end of the trace.
    pub toggles: u64,
    /// The width of the variable.
    pub width: u32,
    /// Whether the range of the variable is `[width-1:0]`, so a bit index is its position.
    pub zero_based: bool,
}

/// The classes of the pairing of the flops and ports of a netlist with the bits of a trace.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Mapping {
    /// The flops of the netlist.
    pub flops: usize,
    /// Flops paired by name with one trace bit.
    pub matched: usize,
    /// Flops of an array register (two indices) paired with a bit of the vector that the trace
    /// holds for it, by the packed-array layout of IEEE 1800: element `e`, bit `b` of elements of
    /// `W` bits is bit `e * W + b` (`rdata_q_reg[1][5]` is `rdata_q[37]` for `W` = 32).
    pub packed: Class,
    /// Every pair: the index of the flop and the index of the trace bit, flops in input order.
    pub pairs: Vec<(usize, usize)>,
    /// Flops whose register name is claimed by more than one flop or one trace bit: no pair.
    pub ambiguous: Class,
    /// Flops whose register is in the trace (another bit of the same stem is) but this bit is not.
    pub bit_absent: Class,
    /// Flops of an array register whose stem is in the trace as one vector, but the vector does
    /// not fit the layout: `E * W` differs from its width (an element or a bit of the register
    /// has no flop in any element), or its range is not `[width-1:0]`.
    pub array_unfit: Class,
    /// Flops whose register stem is not in the trace at all.
    pub register_absent: Class,
    /// Flops whose name is no register name (`<element>_reg` with integer indices).
    pub unreadable: Class,
    /// The sequential cells that are no flop of the library, by what the library says they are.
    pub other_seq: BTreeMap<&'static str, Class>,
    /// Bits of the trace below the design scope.
    pub trace_bits: usize,
    /// Trace bits paired with a flop (by name or by the layout).
    pub trace_matched: usize,
    /// Unpaired bits that more than one trace bit or more than one flop claims by name.
    pub trace_ambiguous: Class,
    /// Unpaired bits of a register that has other bits with a flop, constant from the release
    /// of the reset to the end of the trace.
    pub bit_constant: Class,
    /// The same, with a toggle after the release of the reset.
    pub bit_toggles: Class,
    /// Unpaired bits of a name ending in `_q` whose stem has no flop at all.
    pub register_named: Class,
    /// Every other unpaired trace bit: a wire, a port, a signal of a generate scope.
    pub not_register: Class,
    /// The ports of the top module of the netlist, as bits.
    pub ports: usize,
    /// Port bits with a bit of the same name in the scope of the design.
    pub ports_matched: usize,
    /// The first port bits that are not.
    pub ports_unmatched: Vec<String>,
}

/// A count and its first names.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Class {
    /// The members.
    pub n: usize,
    /// The first of them.
    pub first: Vec<String>,
}

impl Class {
    fn add(&mut self, name: &str) {
        self.n += 1;
        if self.first.len() < FIRST {
            self.first.push(name.to_owned());
        }
    }
}

/// The key of a flop instance path of the netlist (`/` between instances, the escape removed):
/// the dotted path and the indices, `None` when the last name is no `<register>_reg` with
/// integer indices (after the generate scopes inside it).
fn flop_key(inst: &str) -> Option<Key> {
    let inst = reg_name::unescape(inst);
    if !reg_name::is_flop_path(&inst) {
        return None;
    }
    reg_name::split(&inst.replace('/', "."))
}

/// What the trace holds for a stem with one index: the bits it has and the variable they are of.
#[derive(Default)]
struct Vector {
    bits: usize,
    width: u32,
    zero_based: bool,
    /// More than one variable (the widths differ).
    mixed: bool,
}

impl Vector {
    /// The vector is one variable `[width-1:0]` and every bit of it has one name.
    fn is_whole(&self) -> bool {
        !self.mixed && self.zero_based && self.bits == self.width as usize
    }
}

/// A flop of an array register that the trace holds as one vector, to be placed by the layout.
struct Pending {
    flop: usize,
    stem: String,
    element: i64,
    bit: i64,
}

/// The bit of the vector for the flop `(element, bit)` of an array register with `elements` and
/// `width` bits per element, when the vector has `total` bits: `None` when the numbers do not
/// fit.
fn layout_index(element: i64, bit: i64, elements: i64, width: i64, total: usize) -> Option<usize> {
    if element < 0 || bit < 0 || elements.checked_mul(width)? != i64::try_from(total).ok()? {
        return None;
    }
    usize::try_from(element * width + bit).ok()
}

/// Pairs the `flops` (instance paths of the netlist) and the port bits with the bits of the
/// trace by the register name rule and by the packed-array layout. `other` are the sequential
/// cells that are no flop.
#[must_use]
#[allow(
    clippy::too_many_lines,
    reason = "the flops, the layout, the pairs and the classes of one pairing, in order"
)]
pub fn map_names(
    flops: &[String],
    other: &[OtherSeq],
    ports: &[String],
    bits: &[TraceBit],
) -> Mapping {
    let mut m = Mapping {
        flops: flops.len(),
        trace_bits: bits.len(),
        ports: ports.len(),
        ..Mapping::default()
    };
    for o in other {
        m.other_seq.entry(o.kind.name()).or_default().add(&o.name);
    }
    // key -> the trace bits with it.
    let mut by_key: HashMap<Key, Vec<usize>> = HashMap::new();
    let mut trace_key: Vec<Option<Key>> = Vec::with_capacity(bits.len());
    let mut vectors: HashMap<&str, Vector> = HashMap::new();
    for (i, b) in bits.iter().enumerate() {
        let k = reg_name::split(&b.name);
        if let Some(k) = &k {
            by_key.entry(k.clone()).or_default().push(i);
        }
        trace_key.push(k);
    }
    for (b, k) in bits.iter().zip(&trace_key) {
        let Some((stem, idx)) = k else { continue };
        if idx.len() == 1 {
            let v = vectors.entry(stem.as_str()).or_insert_with(|| Vector {
                width: b.width,
                zero_based: true,
                ..Vector::default()
            });
            v.bits += 1;
            v.mixed |= v.width != b.width;
            v.zero_based &= b.zero_based;
        }
    }
    let stems: HashSet<&str> = by_key.keys().map(|(s, _)| s.as_str()).collect();
    // The flops by the trace bit they pick, and the bit each flop picked.
    let mut claims: HashMap<usize, Vec<usize>> = HashMap::new();
    let mut flop_stems: HashSet<String> = HashSet::new();
    let mut picked: Vec<Option<usize>> = vec![None; flops.len()];
    let mut by_layout: Vec<bool> = vec![false; flops.len()];
    let mut pending: Vec<Pending> = Vec::new();
    for (fi, inst) in flops.iter().enumerate() {
        let Some(key) = flop_key(inst) else {
            m.unreadable.add(inst);
            continue;
        };
        for k in reg_name::keys(&key) {
            flop_stems.insert(k.0);
        }
        let hit = reg_name::keys(&key).find_map(|k| by_key.get(&k).map(|v| (k, v)));
        match hit {
            Some((_, v)) if v.len() == 1 => {
                claims.entry(v[0]).or_default().push(fi);
                picked[fi] = Some(v[0]);
            }
            Some(_) => m.ambiguous.add(inst),
            None => {
                let vector = reg_name::keys(&key).find(|(s, _)| vectors.contains_key(s.as_str()));
                if let (2, Some((stem, _))) = (key.1.len(), vector) {
                    pending.push(Pending {
                        flop: fi,
                        stem,
                        element: key.1[0],
                        bit: key.1[1],
                    });
                } else if reg_name::keys(&key).any(|(s, _)| stems.contains(s.as_str())) {
                    m.bit_absent.add(inst);
                } else {
                    m.register_absent.add(inst);
                }
            }
        }
    }
    // The array registers: the elements and the bits per element are the largest indices of the
    // flops plus one.
    let mut dims: HashMap<&str, (i64, i64)> = HashMap::new();
    for p in &pending {
        let d = dims.entry(p.stem.as_str()).or_default();
        d.0 = d.0.max(p.element + 1);
        d.1 = d.1.max(p.bit + 1);
    }
    for p in &pending {
        let v = &vectors[p.stem.as_str()];
        let (elements, width) = dims[p.stem.as_str()];
        let hit = v
            .is_whole()
            .then(|| layout_index(p.element, p.bit, elements, width, v.bits))
            .flatten()
            .and_then(|pos| i64::try_from(pos).ok())
            .and_then(|pos| by_key.get(&(p.stem.clone(), vec![pos])));
        match hit {
            Some(t) if t.len() == 1 => {
                claims.entry(t[0]).or_default().push(p.flop);
                picked[p.flop] = Some(t[0]);
                by_layout[p.flop] = true;
            }
            Some(_) => m.ambiguous.add(&flops[p.flop]),
            None => m.array_unfit.add(&flops[p.flop]),
        }
    }
    let paired = pair_flops(&mut m, flops, &picked, &by_layout, &claims, bits.len());
    classify_trace(
        &mut m,
        bits,
        &trace_key,
        &by_key,
        &paired,
        &claims,
        &flop_stems,
    );
    match_ports(&mut m, ports, bits);
    m
}

/// Counts the flops whose trace bit is claimed by that flop alone as matched (by name or by the
/// layout), and the flops of a shared bit as ambiguous. Returns which trace bits are paired.
fn pair_flops(
    m: &mut Mapping,
    flops: &[String],
    picked: &[Option<usize>],
    by_layout: &[bool],
    claims: &HashMap<usize, Vec<usize>>,
    n_bits: usize,
) -> Vec<bool> {
    let mut paired = vec![false; n_bits];
    for (fi, p) in picked.iter().enumerate() {
        let Some(ti) = *p else { continue };
        if claims[&ti].len() == 1 {
            if by_layout[fi] {
                m.packed.add(&flops[fi]);
            } else {
                m.matched += 1;
            }
            m.pairs.push((fi, ti));
            paired[ti] = true;
        } else {
            m.ambiguous.add(&flops[fi]);
        }
    }
    m.trace_matched = paired.iter().filter(|p| **p).count();
    paired
}

/// Puts every unpaired bit of the trace in one class.
fn classify_trace(
    m: &mut Mapping,
    bits: &[TraceBit],
    trace_key: &[Option<Key>],
    by_key: &HashMap<Key, Vec<usize>>,
    paired: &[bool],
    claims: &HashMap<usize, Vec<usize>>,
    flop_stems: &HashSet<String>,
) {
    for (i, b) in bits.iter().enumerate() {
        if paired[i] {
            continue;
        }
        let key = trace_key[i].as_ref();
        let stem = key.map(|(s, _)| s.as_str());
        let has_flop_stem = stem.is_some_and(|s| flop_stems.contains(s));
        let leaf_q = stem
            .and_then(|s| s.rsplit('.').next())
            .is_some_and(|l| l.ends_with("_q"));
        let shared =
            key.is_some_and(|k| by_key[k].len() > 1) || claims.get(&i).is_some_and(|c| c.len() > 1);
        if shared {
            m.trace_ambiguous.add(&b.name);
        } else if has_flop_stem {
            if b.toggles == 0 {
                m.bit_constant.add(&b.name);
            } else {
                m.bit_toggles.add(&b.name);
            }
        } else if leaf_q {
            m.register_named.add(&b.name);
        } else {
            m.not_register.add(&b.name);
        }
    }
}

/// Counts the port bits that have a bit of the same name directly in the scope of the design.
fn match_ports(m: &mut Mapping, ports: &[String], bits: &[TraceBit]) {
    let direct: HashSet<&str> = bits
        .iter()
        .map(|b| b.name.as_str())
        .filter(|n| !n.contains('.'))
        .collect();
    for p in ports {
        if direct.contains(p.as_str()) {
            m.ports_matched += 1;
        } else if m.ports_unmatched.len() < FIRST {
            m.ports_unmatched.push(p.clone());
        }
    }
}

impl Mapping {
    /// The text of the report: every class with its count and first names.
    #[must_use]
    pub fn render(&self) -> String {
        let mut s = String::new();
        let class = |s: &mut String, what: &str, c: &Class| {
            let _ = writeln!(s, "  {what}: {}", c.n);
            if !c.first.is_empty() {
                let _ = writeln!(s, "    first: {}", c.first.join(", "));
            }
        };
        let _ = writeln!(s, "netlist flops: {}", self.flops);
        let _ = writeln!(s, "  matched by name to one trace bit: {}", self.matched);
        class(
            &mut s,
            "paired by the packed-array layout (element * width + bit)",
            &self.packed,
        );
        class(&mut s, "ambiguous name (no pair)", &self.ambiguous);
        class(
            &mut s,
            "register in the trace, this bit not",
            &self.bit_absent,
        );
        class(
            &mut s,
            "array register in the trace as one vector that does not fit the layout",
            &self.array_unfit,
        );
        class(&mut s, "register not in the trace", &self.register_absent);
        class(&mut s, "name is no register name", &self.unreadable);
        let _ = writeln!(
            s,
            "other sequential cells (no flop): {}",
            self.other_seq.values().map(|c| c.n).sum::<usize>()
        );
        for (kind, c) in &self.other_seq {
            class(&mut s, kind, c);
        }
        let _ = writeln!(s, "trace bits below the design: {}", self.trace_bits);
        let _ = writeln!(s, "  matched to a flop: {}", self.trace_matched);
        class(
            &mut s,
            "name held by more than one bit or claimed by more than one flop (no pair)",
            &self.trace_ambiguous,
        );
        class(
            &mut s,
            "bit of a register with flops, no flop, constant after the reset in this run",
            &self.bit_constant,
        );
        class(
            &mut s,
            "bit of a register with flops, no flop, toggles after the reset in this run",
            &self.bit_toggles,
        );
        class(
            &mut s,
            "named `*_q`, no flop of that register",
            &self.register_named,
        );
        class(
            &mut s,
            "no register name (wires, ports, generate signals)",
            &self.not_register,
        );
        let _ = writeln!(s, "ports of {TOP}: {} bits", self.ports);
        let _ = writeln!(s, "  matched to a trace bit: {}", self.ports_matched);
        let _ = writeln!(s, "  not matched: {}", self.ports - self.ports_matched);
        if !self.ports_unmatched.is_empty() {
            let _ = writeln!(s, "    first: {}", self.ports_unmatched.join(", "));
        }
        s
    }
}

/// The port bits of the top module: a scalar by its name, a vector as `name[i]` from its lowest
/// index to its highest.
#[must_use]
pub fn port_bits(ports: &[PortInfo]) -> Vec<String> {
    let mut out = Vec::new();
    for p in ports {
        match p.range {
            Some((msb, lsb)) => {
                for i in msb.min(lsb)..=msb.max(lsb) {
                    out.push(format!("{}[{i}]", p.name));
                }
            }
            None => out.push(p.name.clone()),
        }
    }
    out
}

/// The bits of a trace below the design scope, and what the trace has besides.
#[derive(Debug, Default)]
pub struct Trace {
    /// The bits below the scope of the design, in the order of the trace.
    pub bits: Vec<TraceBit>,
    /// The bits outside it by group.
    pub outside: BTreeMap<String, usize>,
    /// The variables that are no bit vectors (counted by kind, never read).
    pub not_bits: BTreeMap<&'static str, usize>,
    /// The tick at which the reset is released.
    pub begin: u64,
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

/// Reads the bits of the trace and their toggles from the release of the reset.
///
/// # Errors
/// The reset cannot be found, the activity of a bit variable is missing.
pub fn read_trace(wave: &Wave) -> Result<Trace> {
    let begin = reset_release(wave)?;
    let mut t = Trace {
        begin,
        ..Trace::default()
    };
    let mut counted: Vec<usize> = Vec::new();
    for (v, var) in wave.vars().iter().enumerate() {
        match var.kind() {
            VarKind::Bits => counted.push(v),
            VarKind::Real => *t.not_bits.entry("real").or_default() += 1,
            VarKind::Text => *t.not_bits.entry("string").or_default() += 1,
            VarKind::Event => *t.not_bits.entry("event").or_default() += 1,
        }
    }
    let act = wave
        .activity(
            &counted,
            &ActivityOptions {
                begin: Some(begin),
                ..ActivityOptions::default()
            },
        )
        .map_err(|d| anyhow::anyhow!("{}", d.message))?;
    let toggles: HashMap<usize, &[sc_wave::BitActivity]> =
        act.vars.iter().map(|s| (s.var, act.of(s))).collect();
    let mut missing: Option<String> = None;
    wave.walk_bits(&counted, |e| {
        if let Some(name) = e.file.strip_prefix(SCOPE) {
            let Some(a) = toggles.get(&e.var).and_then(|b| b.get(e.position as usize)) else {
                missing.get_or_insert_with(|| e.file.to_owned());
                return;
            };
            let var = &wave.vars()[e.var];
            t.bits.push(TraceBit {
                name: name.to_owned(),
                toggles: a.transitions,
                width: var.width(),
                zero_based: var.width() < 2
                    || (var.bit_index(0) == Some(0) && var.bit_index(1) == Some(1)),
            });
        } else {
            // The testbench signals one by one, the packages (their parameters are traced) as
            // one group each.
            let mut scopes = e.file.split('.');
            let first = scopes.next().unwrap_or("");
            let key = if first == "ibex_tb" {
                let second = scopes.next().unwrap_or("");
                let second = second.split('[').next().unwrap_or(second);
                format!("{first}.{second}")
            } else {
                first.to_owned()
            };
            *t.outside.entry(key).or_default() += 1;
        }
    });
    if let Some(name) = missing {
        bail!("the activity of the trace has no entry for the bit `{name}`");
    }
    Ok(t)
}

/// The sequential cells and the ports of the routed reference netlist.
struct Netlist {
    flops: Vec<String>,
    other: Vec<OtherSeq>,
    ports: Vec<String>,
}

/// Reads the routed reference netlist with the compiled library.
fn load_netlist(root: &Path, work: &Path) -> Result<Netlist> {
    let netlist = root.join(NETLIST);
    let packed =
        std::fs::read(&netlist).with_context(|| format!("cannot read {}", netlist.display()))?;
    let plain = zstd::stream::decode_all(&packed[..])
        .with_context(|| format!("cannot decompress {}", netlist.display()))?;
    let plain_path = work.join("netlist.v");
    std::fs::write(&plain_path, plain)?;
    let libs = super::design::sky130()?;
    let regs = Registers::load(&plain_path, TOP, &libs)?;
    Ok(Netlist {
        flops: regs.flops.iter().map(|f| f.name.clone()).collect(),
        ports: port_bits(&regs.ports),
        other: regs.other_seq,
    })
}

/// Reads a trace and renders its mapping to the netlist.
fn map_report(n: &Netlist, fst: &Path) -> Result<String> {
    let wave = Wave::open(fst).map_err(|d| anyhow::anyhow!("{}", d.message))?;
    let t = read_trace(&wave)?;
    let m = map_names(&n.flops, &n.other, &n.ports, &t.bits);
    let mut out = m.render();
    let _ = writeln!(
        out,
        "toggles are counted from the release of the reset, tick {}",
        t.begin
    );
    let _ = writeln!(out, "trace bits outside the design scope `{SCOPE}`:");
    for (k, n) in &t.outside {
        let _ = writeln!(out, "  {k}: {n}");
    }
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
    use super::super::power_regs::OtherKind;
    use super::*;

    fn bit(name: &str, toggles: u64) -> TraceBit {
        TraceBit {
            name: name.to_owned(),
            toggles,
            width: 1,
            zero_based: true,
        }
    }

    /// The bits `name[0]` to `name[width-1]` of one variable.
    fn vector(name: &str, width: u32, zero_based: bool) -> Vec<TraceBit> {
        (0..width)
            .map(|i| TraceBit {
                name: format!("{name}[{i}]"),
                toggles: 1,
                width,
                zero_based,
            })
            .collect()
    }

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

    #[test]
    fn the_ports_are_bits_from_the_lowest_index() {
        let port = |name: &str, range: Option<(i32, i32)>| PortInfo {
            name: name.to_owned(),
            range,
            input: true,
        };
        assert_eq!(
            port_bits(&[
                port("a", None),
                port("b", Some((1, 0))),
                port("c", Some((1, 2)))
            ]),
            vec!["a", "b[0]", "b[1]", "c[1]", "c[2]"]
        );
    }

    /// Latches, clock gates and flops are told apart by the library, and the flops keep the
    /// names of their instances.
    #[test]
    fn the_flops_and_the_other_sequential_cells_come_from_the_library() {
        let text = "module t (clk, d, g, q, ql, gq);\n input clk;\n input d;\n input g;\n output q;\n\
 output ql;\n output gq;\n\
 sky130_fd_sc_hd__dfxtp_1 \\u/q_reg  (.CLK(clk), .D(d), .Q(q));\n\
 sky130_fd_sc_hd__dlxtp_1 lat (.D(d), .GATE(g), .Q(ql));\n\
 sky130_fd_sc_hd__dlclkp_1 icg (.CLK(clk), .GATE(g), .GCLK(gq));\nendmodule\n";
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.v");
        std::fs::write(&path, text).unwrap();
        let libs = super::super::design::sky130().unwrap();
        let regs = Registers::load(&path, "t", &libs).unwrap();
        assert_eq!(regs.flops.len(), 1);
        assert!(
            regs.flops[0].name.ends_with("u/q_reg"),
            "{}",
            regs.flops[0].name
        );
        let other: Vec<(String, OtherKind)> = regs
            .other_seq
            .iter()
            .map(|o| (o.name.clone(), o.kind))
            .collect();
        assert_eq!(
            other,
            vec![
                ("lat".to_owned(), OtherKind::Latch),
                ("icg".to_owned(), OtherKind::ClockGate)
            ]
        );
        // The reader of the names takes the library cell of a latch of any name, which the
        // prefixes of the cell names of a library never did.
        assert!(
            regs.other_seq
                .iter()
                .all(|o| o.cell.starts_with("sky130_fd_sc_hd__dl"))
        );
    }

    #[test]
    fn every_other_sequential_cell_is_a_class_with_first_names() {
        let other: Vec<OtherSeq> = [
            ("l0", OtherKind::Latch),
            ("l1", OtherKind::Latch),
            ("g0", OtherKind::ClockGate),
            ("n0", OtherKind::NoNextState),
        ]
        .iter()
        .map(|(n, k)| OtherSeq {
            name: (*n).to_owned(),
            cell: "c".to_owned(),
            kind: *k,
        })
        .collect();
        let m = map_names(&[], &other, &[], &[]);
        assert_eq!(m.other_seq["latch"].n, 2);
        assert_eq!(m.other_seq["latch"].first, vec!["l0", "l1"]);
        assert_eq!(m.other_seq["clock gate"].first, vec!["g0"]);
        assert_eq!(m.other_seq["flop with no next-state function"].n, 1);
        let text = m.render();
        assert!(
            text.contains("other sequential cells (no flop): 4"),
            "{text}"
        );
        assert!(text.contains("latch: 2\n    first: l0, l1"), "{text}");
    }

    #[test]
    fn flops_pair_by_the_register_rule_and_every_class_is_counted() {
        let flops = names(&[
            "\\u/q_reg[0]",    // matched
            "\\u/q_reg[1]",    // matched
            "\\u/q_reg[7]",    // the register is in the trace, this bit not
            "\\u/gone_reg[0]", // no such register in the trace
            "\\u/weird",       // no register name
            "\\u/dup_reg",     // two trace bits of the name
            "\\u/s_reg",       // scalar, matched to `s`
        ]);
        let bits = vec![
            bit("u.q[0]", 3),
            bit("u.q[1]", 4),
            bit("u.q[2]", 0), // a constant bit, no flop
            bit("u.q[3]", 9), // a bit with toggles, no flop
            bit("u.cnt_q[0]", 1),
            bit("u.dup", 1),
            bit("u.dup", 1),
            bit("u.s", 2),
            bit("u.w", 5),
            bit("clk_i", 0),
        ];
        let m = map_names(&flops, &[], &names(&["clk_i", "x_i"]), &bits);
        assert_eq!(m.flops, 7);
        assert_eq!(m.matched, 3);
        assert_eq!(m.pairs, vec![(0, 0), (1, 1), (6, 7)]);
        assert_eq!(m.bit_absent.first, vec!["\\u/q_reg[7]"]);
        assert_eq!(m.register_absent.n, 1);
        assert_eq!(m.unreadable.n, 1);
        assert_eq!(m.ambiguous.n, 1);
        assert_eq!(m.trace_matched, 3);
        assert_eq!(m.bit_constant.first, vec!["u.q[2]"]);
        assert_eq!(m.bit_toggles.first, vec!["u.q[3]"]);
        // The two bits of the ambiguous name are a class of their own: no merge made them.
        assert_eq!(m.trace_ambiguous.first, vec!["u.dup", "u.dup"]);
        assert_eq!(m.register_named.first, vec!["u.cnt_q[0]"]);
        // `u.w` and `clk_i`.
        assert_eq!(m.not_register.first, vec!["u.w", "clk_i"]);
        assert_eq!((m.ports, m.ports_matched), (2, 1));
        assert_eq!(m.ports_unmatched, vec!["x_i"]);
        // Every flop and every trace bit is in exactly one class.
        assert_eq!(
            m.matched
                + m.packed.n
                + m.ambiguous.n
                + m.bit_absent.n
                + m.array_unfit.n
                + m.register_absent.n
                + m.unreadable.n,
            m.flops
        );
        assert_eq!(
            m.trace_matched
                + m.trace_ambiguous.n
                + m.bit_constant.n
                + m.bit_toggles.n
                + m.register_named.n
                + m.not_register.n,
            m.trace_bits
        );
    }

    #[test]
    fn two_flops_of_one_trace_bit_leave_the_bit_ambiguous() {
        // `q_reg` and `q__reg` (the clash name) both read as `q`.
        let flops = names(&["\\u/q_reg", "\\u/q__reg"]);
        let m = map_names(&flops, &[], &[], &[bit("u.q", 1)]);
        assert_eq!((m.matched, m.ambiguous.n), (0, 2));
        assert_eq!(m.trace_ambiguous.first, vec!["u.q"]);
        assert_eq!(m.bit_toggles.n, 0);
    }

    /// The flops of an array register of 3 elements of 32 bits, as the routed netlist names them
    /// (only the elements and bits that have a flop).
    fn array_flops(elements: &[i64], bits: &[i64]) -> Vec<String> {
        let mut v = Vec::new();
        for e in elements {
            for b in bits {
                v.push(format!("\\f/rdata_q_reg[{e}][{b}]"));
            }
        }
        v
    }

    #[test]
    fn an_array_register_pairs_with_its_vector_by_the_packed_array_layout() {
        // `rdata_q_reg[1][5]` is bit 1 * 32 + 5 = 37 of the 96-bit vector.
        let flops = array_flops(&[0, 1, 2], &[0, 5, 31]);
        let bits = vector("f.rdata_q", 96, true);
        let m = map_names(&flops, &[], &[], &bits);
        assert_eq!((m.matched, m.packed.n, m.array_unfit.n), (0, 9, 0));
        assert_eq!(m.packed.first[0], "\\f/rdata_q_reg[0][0]");
        let pair_of = |name: &str| {
            let fi = flops.iter().position(|f| f == name).unwrap();
            let ti = m.pairs.iter().find(|p| p.0 == fi).unwrap().1;
            bits[ti].name.clone()
        };
        assert_eq!(pair_of("\\f/rdata_q_reg[1][5]"), "f.rdata_q[37]");
        assert_eq!(pair_of("\\f/rdata_q_reg[2][31]"), "f.rdata_q[95]");
        assert_eq!(pair_of("\\f/rdata_q_reg[0][0]"), "f.rdata_q[0]");
        assert_eq!(m.trace_matched, 9);
        // The other 87 bits have no flop: counted, none lost.
        assert_eq!(m.bit_toggles.n, 87);
        let text = m.render();
        assert!(
            text.contains("paired by the packed-array layout (element * width + bit): 9"),
            "{text}"
        );
    }

    #[test]
    fn an_array_register_whose_numbers_do_not_fit_stays_unpaired_and_named() {
        let flops = array_flops(&[0, 1, 2], &[0, 5, 31]);
        // 3 * 32 is 96: a vector of 97 bits, of 95 bits, one that is not `[w-1:0]`.
        for (width, zero_based) in [(97, true), (95, true), (96, false)] {
            let m = map_names(&flops, &[], &[], &vector("f.rdata_q", width, zero_based));
            assert_eq!(
                (m.packed.n, m.array_unfit.n, m.pairs.len()),
                (0, 9, 0),
                "{width} {zero_based}"
            );
            assert_eq!(m.array_unfit.first[0], "\\f/rdata_q_reg[0][0]");
        }
        // Two variables of the name (the widths differ) are no vector.
        let mut bits = vector("f.rdata_q", 96, true);
        bits[0].width = 8;
        let m = map_names(&flops, &[], &[], &bits);
        assert_eq!((m.packed.n, m.array_unfit.n), (0, 9));
    }

    #[test]
    fn a_flop_in_a_generate_scope_and_an_array_pair_with_their_trace_bits() {
        let flops = names(&[
            "\\g.r/g_rf_flops[10].rf_reg_q_reg[0]",
            "\\a/imd_val_q_reg[1][33]",
        ]);
        let bits = vec![
            bit("g.r.g_rf_flops[10].rf_reg_q[0]", 1),
            bit("a.imd_val_q[1][33]", 1),
        ];
        let m = map_names(&flops, &[], &[], &bits);
        assert_eq!((m.matched, m.trace_matched), (2, 2), "{}", m.render());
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

    #[test]
    fn toggles_are_counted_from_the_release_of_the_reset() {
        let t = read_trace(&wave(VCD)).unwrap();
        assert_eq!(t.begin, 95_000);
        let toggles: Vec<(&str, u64)> = t
            .bits
            .iter()
            .map(|b| (b.name.as_str(), b.toggles))
            .collect();
        // `q[1]` rose at 5 ns, before the release, and never changed after it; `q[0]` rises at
        // 100 ns and falls at 200 ns; `r` rose before the release only.
        assert_eq!(toggles, vec![("q[0]", 2), ("q[1]", 0), ("r", 0), ("s", 0)]);
        // Over the whole trace `r` has one toggle: the window is what makes it constant.
        let all = wave(VCD)
            .activity(&[2], &ActivityOptions::default())
            .map_err(|d| d.message)
            .unwrap();
        assert_eq!(all.of(&all.vars[0])[0].transitions, 1);
        assert_eq!(t.bits[0].width, 2);
        assert!(t.bits.iter().all(|b| b.zero_based));
        // A bit that rose once before the release and never after is a constant bit.
        let flops = names(&["\\u/r_reg[3]"]);
        let m = map_names(&flops, &[], &[], &[bit("u.s", 0), bit("u.r", 0)]);
        assert_eq!(m.bit_constant.first, vec!["u.r"]);
    }

    #[test]
    fn only_a_vector_of_the_range_width_minus_one_to_zero_is_zero_based() {
        let vcd = VCD.replace(
            "$var wire 1 $ s $end",
            "$var wire 1 $ s $end\n$var wire 4 ' a [0:3] $end\n$var wire 4 ( b [7:4] $end\n$var wire 4 ) c [3:0] $end",
        );
        let t = read_trace(&wave(&vcd)).unwrap();
        let zero = |p: &str| {
            let v: Vec<bool> = t
                .bits
                .iter()
                .filter(|b| b.name.starts_with(p))
                .map(|b| b.zero_based)
                .collect();
            assert_eq!(v.len(), 4, "{p}");
            v
        };
        assert_eq!(zero("a["), vec![false; 4]);
        assert_eq!(zero("b["), vec![false; 4]);
        assert_eq!(zero("c["), vec![true; 4]);
    }

    #[test]
    fn variables_that_are_no_bits_are_counted_by_kind() {
        let vcd = VCD.replace(
            "$var wire 1 $ s $end",
            "$var wire 1 $ s $end\n$var real 64 % x $end\n$var event 1 & ev $end",
        );
        let t = read_trace(&wave(&vcd)).unwrap();
        assert_eq!(t.not_bits.get("real"), Some(&1));
        assert_eq!(t.not_bits.get("event"), Some(&1));
        assert_eq!(t.bits.len(), 4);
    }
}
