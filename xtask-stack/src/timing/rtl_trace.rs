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
//! - **Checks.** Every tool must succeed, the build must print no error, the run must print
//!   `TEST PASSED` and end with exit code 0, and the FST must exist. A failed program fails the
//!   step.
//! - **Mapping.** The trace of the first program is read with `sc-wave` and paired with the
//!   flops and ports of the routed reference netlist by the register name rule
//!   (`sc_core::reg_name`); every class is counted and named in `mapping.txt` ([`Mapping`]).
//!
//! Work folder: `out/timing/ibex.minimal/rtl-trace/`. Not part of CI.

use std::collections::{BTreeMap, HashMap};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use sc_core::reg_name::{self, Key};
use sc_wave::{ActivityOptions, VarKind, Wave};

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
    let mut summary = String::new();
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

    let first = runs.first().context("no run")?;
    let report = map_report(root, &first.fst)?;
    println!("mapping of the trace of {}:\n{report}", first.name);
    std::fs::write(work.join("mapping.txt"), &report)?;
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
        .args([
            "--binary",
            "--trace-fst",
            "--timing",
            "--timescale",
            "1ns/1ps",
            "-Wno-fatal",
            "--top-module",
            "ibex_tb",
            "--Mdir",
            "obj",
            "-o",
            "sim",
        ])
        .args(["-j", &JOBS.to_string()])
        .args(list.defines.iter().map(|d| format!("+define+{d}")))
        .arg(format!("+incdir+{}", headers.display()))
        .args(&list.sources)
        .arg(sim.join("tb.sv"));
    let (ok, text, wall, rss) =
        run_measured_for(cmd, &work.join("verilator.log"), "verilator", LIMIT)?;
    if !ok {
        let errors: Vec<&str> = text
            .lines()
            .filter(|l| l.starts_with("%Error") || l.contains("rror"))
            .take(10)
            .collect();
        bail!(
            "verilator failed (see {}):\n{}",
            work.join("verilator.log").display(),
            errors.join("\n")
        );
    }
    let warnings = text.lines().filter(|l| l.starts_with("%Warning")).count();
    println!("verilator: {warnings} warnings (see verilator.log)");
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
    if !ok {
        bail!(
            "the simulation of {name} failed (see {}):\n{}",
            dir.join("sim.log").display(),
            text.lines().rev().take(5).collect::<Vec<_>>().join("\n")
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
/// appended, and its toggles in the run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TraceBit {
    /// `i_ibex.i_ibex_top.u_ibex_core.id_stage_i.id_fsm_q[1]`.
    pub name: String,
    /// The changes between 0 and 1.
    pub toggles: u64,
}

/// The classes of the pairing of the flops and ports of a netlist with the bits of a trace.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Mapping {
    /// The flops of the netlist.
    pub flops: usize,
    /// Flops paired with one trace bit.
    pub matched: usize,
    /// Flops whose register name is claimed by more than one flop or one trace bit: no pair.
    pub ambiguous: Class,
    /// Flops whose register is in the trace (another bit of the same stem is) but this bit is not.
    pub bit_absent: Class,
    /// Flops of an array register (two indices) whose stem is in the trace as one vector: the
    /// trace flattens the packed array, the bit is at a position of the vector that the names
    /// do not give (`rdata_q_reg[1][5]` against `rdata_q[37]`).
    pub flattened: Class,
    /// Flops whose register stem is not in the trace at all.
    pub register_absent: Class,
    /// Flops whose name is no register name (`<element>_reg` with integer indices).
    pub unreadable: Class,
    /// Bits of the trace below the design scope.
    pub trace_bits: usize,
    /// Trace bits paired with a flop.
    pub trace_matched: usize,
    /// Unpaired bits of a vector that the trace flattens from an array register of flops (the
    /// other side of [`Mapping::flattened`]).
    pub trace_flattened: Class,
    /// Unpaired bits of a register that has other bits with a flop, constant in the run: a
    /// constant bit, the flop of which synthesis removed.
    pub bit_constant: Class,
    /// The same, changing in the run: a merged bit (a copy of another register) or removed.
    pub bit_changing: Class,
    /// Unpaired bits of a name ending in `_q` whose stem has no flop at all.
    pub register_named: Class,
    /// Every other unpaired trace bit: a wire, a port, a signal of a generate scope.
    pub not_register: usize,
    /// The first of those names.
    pub not_register_first: Vec<String>,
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

/// Pairs the `flops` (instance paths of the netlist) and the port bits with the bits of the
/// trace by the register name rule.
#[must_use]
pub fn map_names(flops: &[String], ports: &[String], bits: &[TraceBit]) -> Mapping {
    let mut m = Mapping {
        flops: flops.len(),
        trace_bits: bits.len(),
        ports: ports.len(),
        ..Mapping::default()
    };
    // key -> the trace bits with it.
    let mut by_key: HashMap<Key, Vec<usize>> = HashMap::new();
    let mut trace_key: Vec<Option<Key>> = Vec::with_capacity(bits.len());
    for (i, b) in bits.iter().enumerate() {
        let k = reg_name::split(&b.name);
        if let Some(k) = &k {
            by_key.entry(k.clone()).or_default().push(i);
        }
        trace_key.push(k);
    }
    let stems: std::collections::HashSet<&str> = by_key.keys().map(|(s, _)| s.as_str()).collect();
    // The stems that the trace has with one index.
    let flat_stems: std::collections::HashSet<&str> = by_key
        .keys()
        .filter(|(_, i)| i.len() == 1)
        .map(|(s, _)| s.as_str())
        .collect();
    // The flops by the trace key they pick.
    let mut claims: HashMap<usize, Vec<usize>> = HashMap::new();
    let mut flop_stems: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut array_stems: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut picked: Vec<Option<usize>> = vec![None; flops.len()];
    for (fi, inst) in flops.iter().enumerate() {
        let Some(key) = flop_key(inst) else {
            m.unreadable.add(inst);
            continue;
        };
        for k in reg_name::keys(&key) {
            if k.1.len() == 2 {
                array_stems.insert(k.0.clone());
            }
            flop_stems.insert(k.0);
        }
        let hit = reg_name::keys(&key).find_map(|k| by_key.get(&k).map(|v| (k, v)));
        match hit {
            Some((_, v)) if v.len() == 1 => {
                claims.entry(v[0]).or_default().push(fi);
                picked[fi] = Some(v[0]);
            }
            Some((_, v)) => {
                // More than one trace bit has the name.
                let _ = v;
                m.ambiguous.add(inst);
            }
            None => {
                if key.1.len() == 2
                    && reg_name::keys(&key).any(|(s, _)| flat_stems.contains(s.as_str()))
                {
                    m.flattened.add(inst);
                } else if reg_name::keys(&key).any(|(s, _)| stems.contains(s.as_str())) {
                    m.bit_absent.add(inst);
                } else {
                    m.register_absent.add(inst);
                }
            }
        }
    }
    let paired = pair_flops(&mut m, flops, &picked, &claims, bits.len());
    classify_trace(&mut m, bits, &trace_key, &paired, &flop_stems, &array_stems);
    match_ports(&mut m, ports, bits);
    m
}

/// Counts the flops whose trace bit is claimed by that flop alone as matched, and the flops of a
/// shared bit as ambiguous. Returns which trace bits are paired.
fn pair_flops(
    m: &mut Mapping,
    flops: &[String],
    picked: &[Option<usize>],
    claims: &HashMap<usize, Vec<usize>>,
    n_bits: usize,
) -> Vec<bool> {
    let mut paired = vec![false; n_bits];
    for (fi, p) in picked.iter().enumerate() {
        let Some(ti) = *p else { continue };
        if claims[&ti].len() == 1 {
            m.matched += 1;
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
    paired: &[bool],
    flop_stems: &std::collections::HashSet<String>,
    array_stems: &std::collections::HashSet<String>,
) {
    for (i, b) in bits.iter().enumerate() {
        if paired[i] {
            continue;
        }
        let stem = trace_key[i].as_ref().map(|(s, _)| s.as_str());
        let has_flop_stem = stem.is_some_and(|s| flop_stems.contains(s));
        let leaf_q = stem
            .and_then(|s| s.rsplit('.').next())
            .is_some_and(|l| l.ends_with("_q"));
        let one_index = trace_key[i].as_ref().is_some_and(|(_, i)| i.len() == 1);
        if has_flop_stem && one_index && stem.is_some_and(|s| array_stems.contains(s)) {
            m.trace_flattened.add(&b.name);
        } else if has_flop_stem {
            if b.toggles == 0 {
                m.bit_constant.add(&b.name);
            } else {
                m.bit_changing.add(&b.name);
            }
        } else if leaf_q {
            m.register_named.add(&b.name);
        } else {
            m.not_register += 1;
            if m.not_register_first.len() < FIRST {
                m.not_register_first.push(b.name.clone());
            }
        }
    }
}

/// Counts the port bits that have a bit of the same name directly in the scope of the design.
fn match_ports(m: &mut Mapping, ports: &[String], bits: &[TraceBit]) {
    let direct: std::collections::HashSet<&str> = bits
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
        let _ = writeln!(s, "  matched to one trace bit: {}", self.matched);
        class(&mut s, "ambiguous name (no pair)", &self.ambiguous);
        class(
            &mut s,
            "register in the trace, this bit not",
            &self.bit_absent,
        );
        class(
            &mut s,
            "array register that the trace flattens to one vector",
            &self.flattened,
        );
        class(&mut s, "register not in the trace", &self.register_absent);
        class(&mut s, "name is no register name", &self.unreadable);
        let _ = writeln!(s, "trace bits below the design: {}", self.trace_bits);
        let _ = writeln!(s, "  matched to a flop: {}", self.trace_matched);
        class(
            &mut s,
            "bit of an array register that the trace flattens to one vector",
            &self.trace_flattened,
        );
        class(
            &mut s,
            "bit of a register with flops, constant in the run (constant bit)",
            &self.bit_constant,
        );
        class(
            &mut s,
            "bit of a register with flops, changing in the run (merged or removed)",
            &self.bit_changing,
        );
        class(
            &mut s,
            "named `*_q`, no flop of that register",
            &self.register_named,
        );
        let _ = writeln!(
            s,
            "  no register name (wires, ports, generate signals): {}",
            self.not_register
        );
        if !self.not_register_first.is_empty() {
            let _ = writeln!(s, "    first: {}", self.not_register_first.join(", "));
        }
        let _ = writeln!(s, "ports of {TOP}: {} bits", self.ports);
        let _ = writeln!(s, "  matched to a trace bit: {}", self.ports_matched);
        let _ = writeln!(s, "  not matched: {}", self.ports - self.ports_matched);
        if !self.ports_unmatched.is_empty() {
            let _ = writeln!(s, "    first: {}", self.ports_unmatched.join(", "));
        }
        s
    }
}

/// The flop instance paths and the port bits of the top module of the netlist text.
///
/// A flop is an instance of a master whose base name starts with `df`, `edf`, `sdf`, `sedf` or
/// `dlx` (the library of the netlist is sky130 hd); `dlygate` and `dlclkp` cells are no flops.
#[must_use]
pub fn netlist_flops_and_ports(text: &str) -> (Vec<String>, Vec<String>) {
    let mut flops = Vec::new();
    let mut ports = Vec::new();
    for line in text.lines() {
        let line = line.trim_start();
        if let Some(rest) = line
            .strip_prefix("input ")
            .or_else(|| line.strip_prefix("output "))
            .or_else(|| line.strip_prefix("inout "))
        {
            let rest = rest.trim_end_matches(';').trim();
            let (range, name) = match rest.strip_prefix('[') {
                Some(r) => {
                    let (r, n) = r.split_once(']').unwrap_or((r, ""));
                    let (hi, lo) = r.split_once(':').unwrap_or((r, r));
                    (
                        Some((
                            hi.trim().parse::<i64>().unwrap_or(0),
                            lo.trim().parse::<i64>().unwrap_or(0),
                        )),
                        n.trim(),
                    )
                }
                None => (None, rest),
            };
            match range {
                Some((hi, lo)) => {
                    let (a, b) = (hi.min(lo), hi.max(lo));
                    for i in a..=b {
                        ports.push(format!("{name}[{i}]"));
                    }
                }
                None => ports.push(name.to_owned()),
            }
            continue;
        }
        let Some(rest) = line.strip_prefix("sky130_fd_sc_hd__") else {
            continue;
        };
        let Some((master, rest)) = rest.split_once(' ') else {
            continue;
        };
        let base = master.rsplit_once('_').map_or(master, |(b, _)| b);
        let is_flop = ["df", "edf", "sdf", "sedf", "dlx"]
            .iter()
            .any(|p| base.starts_with(p))
            && !base.starts_with("dly");
        if is_flop && let Some(name) = rest.split_whitespace().next() {
            flops.push(name.to_owned());
        }
    }
    (flops, ports)
}

/// Reads the trace and the routed netlist and renders the mapping.
fn map_report(root: &Path, fst: &Path) -> Result<String> {
    let netlist = root.join(NETLIST);
    let packed =
        std::fs::read(&netlist).with_context(|| format!("cannot read {}", netlist.display()))?;
    let plain = zstd::stream::decode_all(&packed[..])
        .with_context(|| format!("cannot decompress {}", netlist.display()))?;
    let text = String::from_utf8(plain).context("the netlist is not UTF-8")?;
    let (flops, ports) = netlist_flops_and_ports(&text);

    let wave = Wave::open(fst).map_err(|d| anyhow::anyhow!("{}", d.message))?;
    let all: Vec<usize> = (0..wave.vars().len()).collect();
    let counted: Vec<usize> = all
        .iter()
        .copied()
        .filter(|&v| wave.vars()[v].kind() == VarKind::Bits)
        .collect();
    let act = wave
        .activity(&counted, &ActivityOptions::default())
        .map_err(|d| anyhow::anyhow!("{}", d.message))?;
    let toggles: HashMap<usize, &[sc_wave::BitActivity]> =
        act.vars.iter().map(|s| (s.var, act.of(s))).collect();
    let mut bits = Vec::new();
    let mut outside: BTreeMap<String, usize> = BTreeMap::new();
    wave.walk_bits(&counted, |e| {
        if let Some(name) = e.file.strip_prefix(SCOPE) {
            let t = toggles
                .get(&e.var)
                .and_then(|b| b.get(e.position as usize))
                .map_or(0, |a| a.transitions);
            bits.push(TraceBit {
                name: name.to_owned(),
                toggles: t,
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
            *outside.entry(key).or_default() += 1;
        }
    });
    let m = map_names(&flops, &ports, &bits);
    let mut out = m.render();
    let _ = writeln!(out, "trace bits outside the design scope `{SCOPE}`:");
    for (k, n) in &outside {
        let _ = writeln!(out, "  {k}: {n}");
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bit(name: &str, toggles: u64) -> TraceBit {
        TraceBit {
            name: name.to_owned(),
            toggles,
        }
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
    fn the_netlist_gives_flops_by_master_and_the_bits_of_the_ports() {
        let text = "module t (a, b);\n input a;\n input [1:0] b;\n output [2:1] c;\n\
 sky130_fd_sc_hd__dfxtp_1 \\u/q_reg[0]  (.D(n1),\n    .Q(n2));\n\
 sky130_fd_sc_hd__dlygate4sd3_1 hold1 (.A(a));\n\
 sky130_fd_sc_hd__edfxtp_1 \\u/r_reg  (.D(n1));\n\
 sky130_fd_sc_hd__nand2_1 g1 (.A(a));\nendmodule\n";
        let (flops, ports) = netlist_flops_and_ports(text);
        assert_eq!(flops, vec!["\\u/q_reg[0]", "\\u/r_reg"]);
        assert_eq!(ports, vec!["a", "b[0]", "b[1]", "c[1]", "c[2]"]);
    }

    #[test]
    fn flops_pair_by_the_register_rule_and_every_class_is_counted() {
        let flops: Vec<String> = [
            "\\u/q_reg[0]",    // matched
            "\\u/q_reg[1]",    // matched
            "\\u/q_reg[7]",    // the register is in the trace, this bit not
            "\\u/gone_reg[0]", // no such register in the trace
            "\\u/weird",       // no register name
            "\\u/dup_reg",     // two trace bits of the name
            "\\u/s_reg",       // scalar, matched to `s`
        ]
        .into_iter()
        .map(str::to_owned)
        .collect();
        let bits = vec![
            bit("u.q[0]", 3),
            bit("u.q[1]", 4),
            bit("u.q[2]", 0), // a constant bit, no flop
            bit("u.q[3]", 9), // a changing bit, no flop
            bit("u.cnt_q[0]", 1),
            bit("u.dup", 1),
            bit("u.dup", 1),
            bit("u.s", 2),
            bit("u.w", 5),
            bit("clk_i", 0),
        ];
        let m = map_names(&flops, &["clk_i".to_owned(), "x_i".to_owned()], &bits);
        assert_eq!(m.flops, 7);
        assert_eq!(m.matched, 3);
        assert_eq!(m.bit_absent.n, 1);
        assert_eq!(m.bit_absent.first, vec!["\\u/q_reg[7]"]);
        assert_eq!(m.register_absent.n, 1);
        assert_eq!(m.unreadable.n, 1);
        assert_eq!(m.ambiguous.n, 1);
        assert_eq!(m.trace_matched, 3);
        assert_eq!(m.bit_constant.first, vec!["u.q[2]"]);
        // The two bits of the ambiguous name have a flop stem and no pair.
        assert_eq!(m.bit_changing.first, vec!["u.q[3]", "u.dup", "u.dup"]);
        assert_eq!(m.register_named.first, vec!["u.cnt_q[0]"]);
        // `u.w` and `clk_i`.
        assert_eq!(m.not_register, 2);
        assert_eq!((m.ports, m.ports_matched), (2, 1));
        assert_eq!(m.ports_unmatched, vec!["x_i"]);
        // Every flop and every trace bit is in exactly one class.
        assert_eq!(
            m.matched
                + m.ambiguous.n
                + m.bit_absent.n
                + m.flattened.n
                + m.register_absent.n
                + m.unreadable.n,
            m.flops
        );
        assert_eq!(
            m.trace_matched
                + m.trace_flattened.n
                + m.bit_constant.n
                + m.bit_changing.n
                + m.register_named.n
                + m.not_register,
            m.trace_bits
        );
    }

    #[test]
    fn an_array_register_that_the_trace_flattens_is_a_class_of_its_own() {
        let flops = vec!["\\f/rdata_q_reg[1][5]".to_owned()];
        let bits = vec![bit("f.rdata_q[37]", 1)];
        let m = map_names(&flops, &[], &bits);
        assert_eq!((m.matched, m.flattened.n, m.bit_absent.n), (0, 1, 0));
        // The unpaired trace bit is the other side of the same class.
        assert_eq!(m.trace_flattened.first, vec!["f.rdata_q[37]"]);
    }

    #[test]
    fn a_flop_in_a_generate_scope_and_an_array_pair_with_their_trace_bits() {
        let flops = vec![
            "\\g.r/g_rf_flops[10].rf_reg_q_reg[0]".to_owned(),
            "\\a/imd_val_q_reg[1][33]".to_owned(),
        ];
        let bits = vec![
            bit("g.r.g_rf_flops[10].rf_reg_q[0]", 1),
            bit("a.imd_val_q[1][33]", 1),
        ];
        let m = map_names(&flops, &[], &bits);
        assert_eq!((m.matched, m.trace_matched), (2, 2), "{}", m.render());
    }
}
