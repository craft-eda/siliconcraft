//! The corpus flow of ORFS from the RTL (`bench corpus pnr --flow orfs`): the pinned
//! OpenROAD-flow-scripts (`runner::FullJob`) from the same RTL and the same constraint text as
//! our flow, from synthesis through the stage `--to` names (default `cts`: the stage `4_1_cts`,
//! which carries its setup repair). `--from` starts at one of our stages from the files of an
//! earlier run folder (`--from-dir`, read only). The database of `4_1_cts` is exported as a DEF and judged by the
//! judge of `front.rs`, so both flows are timed by one tool on one text.
//!
//! The pinned scripts give ABC no clock period: `synth_preamble.tcl` calls `abc` with `-script`
//! `abc_speed.script` and the constraint file of the driving cell and load, and that script has
//! no `{D}` term, so the synthesis of ORFS does not depend on the target period. The target
//! reaches ORFS through the constraint file, which every later stage reads. The scripts are read
//! unmodified.
//!
//! Every stage leaves its files in `<run folder>/orfs/` (`results`, `logs`, `reports`), and a stage
//! whose key (`runner::stage_keys`) has an entry in `out/orfs-cache` is restored, not run.
//!
//! The DEF of the stage is kept at `<run folder>/4_1_cts.def` (the run folder is
//! `out/corpus/<sweep>/<variant>`, with `front<index>` or `search<target>` below it for a
//! front or a search run), for both kits.

pub(crate) mod cache;
pub(crate) mod runner;

/// The paths whose change makes a recorded result of ORFS out of date (`bench corpus stale`): the
/// pins and builds of the tools and the corpus (`nix/`, `flake.nix`, `flake.lock`), the corpus
/// tables, and all the code that runs the flow and judges its result. The periods file and the
/// kit table of `bench/reference/synth.toml` are not here: they are compared for each kit. Our
/// crates are no input of a result of ORFS, but the code of this folder is wide: no narrowing.
pub(crate) const ORFS_INPUTS: &[&str] = &[
    "nix/",
    "flake.nix",
    "flake.lock",
    "bench/corpus/",
    ":(exclude)bench/corpus/rtl-bench-periods.toml",
    "xtask-stack/src/pulp/",
    "xtask-stack/src/sram/",
    "xtask-stack/data/sram/",
];

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};

use super::front_run::{self, Done, FrontCtx, Item, SearchDone, SearchRun};
use super::{
    Flow, Options, Row, Status, Sweep, ThreadRun, Variant, WALL_FACTOR, git, load_average, machine,
    read, select_variants, sha256_hex, source_state, utc_stamp,
};
use crate::pulp::kit::{BufferingKit, Kit};
use crate::pulp::results::Skipped;
use crate::pulp::rtl_bench;
use crate::pulp::rtl_bench::Period;
use crate::pulp::synth::StepRow;
use runner::{CTS_ODB, CTS_STAGE, FullJob, FullRun, RtlSources, Start};

/// The name of the DEF of the stage `4_1_cts` in the run folder.
pub(crate) const STAGE_DEF: &str = "4_1_cts.def";

/// The Slang options of ORFS that the package passes and ORFS sets itself.
const ORFS_SLANG_ARGS: [&str; 2] = ["--compat=vcs", "--compat-mode"];

/// The wall time limit of one ORFS stage in seconds (`--cpu-limit` sets it for a measurement).
/// The CPU budgets of `bench/corpus/pnr-budgets.toml` apply to our flow only until the first
/// measurement of ORFS writes its own.
const STAGE_TIMEOUT_S: u64 = 7200;
/// The memory cap of one ORFS stage in GiB.
const STAGE_CAP_GIB: u64 = 32;

/// The path of the DEF of the stage `4_1_cts` in a run folder.
pub(crate) fn stage_def_path(run_folder: &Path) -> PathBuf {
    run_folder.join(STAGE_DEF)
}

/// What the runs of ORFS share.
struct OrfsEnv<'a> {
    root: &'a Path,
    o: &'a Options,
    pkg: &'a Path,
    logs: &'a Path,
    buffering: &'a BufferingKit,
    areas: &'a crate::lib_cells::LibCells,
    ctx: Option<&'a FrontCtx>,
    /// The judge and the cell areas of the variants with memory macros, by id: the views of the
    /// macros are cells of the design for the judge.
    macro_judges: BTreeMap<String, (FrontCtx, crate::lib_cells::LibCells)>,
    /// The generated inputs of each variant, built once before the jobs start.
    inputs: BTreeMap<String, VariantInputs>,
    /// Our first stage of the runs (`--from`).
    from: &'static str,
}

impl OrfsEnv<'_> {
    /// The judge and the cell areas for variant `id`.
    fn judge_of(&self, id: &str) -> (Option<&FrontCtx>, &crate::lib_cells::LibCells) {
        match self.macro_judges.get(id) {
            Some((ctx, areas)) => (Some(ctx), areas),
            None => (self.ctx, self.areas),
        }
    }
}

/// The folder of a run of variant `id`: the variant's folder, with the tag of the run below it.
fn run_folder(logs: &Path, id: &str, tag: Option<&str>) -> PathBuf {
    let d = logs.join(id);
    match tag {
        Some(t) => d.join(t),
        None => d,
    }
}

/// The step row of a finished stage of ORFS.
fn step_row(s: &runner::StageRun) -> StepRow {
    use crate::pulp::proctree::Killed;
    let m = &s.measured;
    let status = match (m.killed, m.signal, m.exit_code) {
        (Some(Killed::Timeout | Killed::CpuLimit), _, _) => Status::Timeout,
        (Some(Killed::MemoryCap), _, _) => Status::MemoryCap,
        (None, Some(_), _) => Status::Crash,
        (None, None, Some(0)) => Status::Ok,
        _ => Status::Error,
    };
    StepRow {
        step: s.name.to_owned(),
        status,
        wall_s: super::round1(m.wall_s),
        cpu_s: super::round1(m.cpu_s),
        max_rss_mib: m.max_rss_kib / 1024,
        sampled_peak_mib: m.sampled_peak_kib / 1024,
        exit_code: m.exit_code,
        signal: m.signal,
        first_error: None,
        loadavg: Some(s.load.clone()),
        phases: Vec::new(),
        output_bytes: None,
    }
}

/// The variants of `all` that ORFS runs, and the others skipped with the reason: a chip floorplan
/// has no ORFS flow, and a variant with memory macros runs only with a hand floorplan on the kit
/// (the die, the macro positions and the pin region that the job hands to ORFS; ORFS has no
/// placer of its own that compares with ours).
fn orfs_variants(root: &Path, all: Vec<Variant>, kit: Kit) -> Result<(Vec<Variant>, Vec<Skipped>)> {
    let chips = super::chip::ChipData::builtin()?;
    let macros = crate::pulp::macros::MacroData::builtin()?;
    let mut run = Vec::new();
    let mut skipped = Vec::new();
    for v in all {
        let reason = if chips.row(&v.id, kit).is_some() {
            Some("a chip floorplan has no ORFS flow".to_owned())
        } else if macros.has_views(&v.id) && macros.hand_floorplan(&v.id, kit, root)?.is_none() {
            Some(format!(
                "{} has memory macros and no hand floorplan on {}",
                v.id,
                kit.technology()
            ))
        } else {
            None
        };
        match reason {
            Some(reason) => skipped.push(Skipped {
                design_id: v.id.clone(),
                reason,
            }),
            None => run.push(v),
        }
    }
    Ok((run, skipped))
}

/// The last of our stages a run of variant `id` ends with (`--to`; by default the later of `cts`
/// and the first stage `from`, so `--from routing` alone runs to `routing`).
fn to_of(o: &Options, id: &str, from: &str) -> Result<&'static str> {
    runner::our_stage(o.stage_of(id).unwrap_or_else(|| default_to(from)))
}

/// The default of `--to`: `cts`, or `from` when that is later.
fn default_to(from: &str) -> &str {
    let rank = |n: &str| runner::OURS.iter().position(|o| *o == n);
    if rank(from) > rank("cts") {
        from
    } else {
        "cts"
    }
}

/// The job of ORFS for variant `v`: its RTL (or our netlist in the input folder `input` for a run
/// from `placement`) and the constraint file `sdc`, from our stage `--from` to `--to`; its
/// results go to the run folder `work`.
fn job_of(
    env: &OrfsEnv,
    v: &Variant,
    sdc: &Path,
    input: Option<&Path>,
    work: &Path,
) -> Result<FullJob> {
    let mut job = job_for(
        env.root,
        env.pkg,
        env.o.kit,
        env.o.threads,
        env.o.cpu_limit_s.unwrap_or(STAGE_TIMEOUT_S),
        env.o
            .mem_cap_mib
            .map_or(STAGE_CAP_GIB, |m| m.div_ceil(1024)),
        v,
        env.inputs
            .get(&v.id)
            .with_context(|| format!("no generated inputs for {}", v.id))?,
        sdc,
        (env.from, to_of(env.o, &v.id, env.from)?),
    )?;
    if env.from == "placement" {
        let input = input.context("--from placement needs the folder of --from-dir")?;
        job.source = Start::Netlist(input.join(super::KEPT_NETLIST));
    }
    job.no_repair = env.o.orfs_no_repair;
    // A recorded row says what ran: the time of a restored stage is that of the run that stored it.
    job.cache = (!env.o.record).then(|| env.root.join(CACHE_DIR));
    job.out = work.join("orfs");
    Ok(job)
}

/// The folder of the stage cache, below the repository.
const CACHE_DIR: &str = "out/orfs-cache";

/// The result of [`synth_run`]: the netlist, the constraint file of the run and the top.
pub(crate) struct SynthRun {
    pub netlist: PathBuf,
    pub sdc: PathBuf,
    pub top: String,
}

/// The synthesis stage of ORFS for the corpus variant `variant` on `kit`: its netlist
/// (`1_2_yosys.v`, copied to `out/orfs-synth/<variant>/netlist.v`), the constraint file and the
/// top module of the variant. The stage runs through the runner and its cache
/// (`out/orfs-cache`), so a second call restores it. The constraint file `flow.sdc` next to the
/// netlist is the front-mode constraint file of the package with the overlay of
/// `bench/corpus/sdc.toml` (generated clocks) at the period of the package
/// (`kept_sdc_text(.., None, true)`), the one the timing correlation gate reads.
///
/// # Errors
/// An unknown variant, a missing tool, or a failed stage.
pub(crate) fn synth_run(root: &Path, kit: Kit, variant: &str) -> Result<SynthRun> {
    let pkg = crate::pulp::set::package()?;
    let manifest = rtl_bench::checked_manifest(root, &pkg)?;
    let v = manifest
        .variant
        .iter()
        .find(|v| v.id == variant)
        .with_context(|| format!("no corpus variant `{variant}`"))?;
    let sc = crate::sc_tools::sc_binary(root)?;
    let files = crate::pulp::kit::prepare(root, kit, &sc)?;
    let text = kept_sdc_text(root, &pkg, v, kit, &files.buffering, None, true)?;
    let dir = std::path::absolute(root.join("out/orfs-synth").join(variant))?;
    let work = dir.join("orfs");
    std::fs::create_dir_all(&work)?;
    let sdc = dir.join("flow.sdc");
    std::fs::write(&sdc, text)?;
    let mut job = job_for(
        root,
        &pkg,
        kit,
        SYNTH_THREADS,
        STAGE_TIMEOUT_S,
        STAGE_CAP_GIB,
        v,
        &variant_inputs(root, &pkg, kit, &v.id)?,
        &sdc,
        ("synth", "synth"),
    )?;
    job.out = work;
    job.cache = Some(root.join(CACHE_DIR));
    let run = job.run(root)?;
    if let Some((stage, why)) = &run.failed {
        bail!("ORFS stage {stage} failed: {why}");
    }
    let made = run.results.join("1_2_yosys.v");
    let netlist = dir.join("netlist.v");
    std::fs::copy(&made, &netlist).with_context(|| format!("ORFS wrote no {}", made.display()))?;
    Ok(SynthRun {
        netlist,
        sdc,
        top: v.top.clone(),
    })
}

/// The threads of the synthesis stage of [`synth_run`].
const SYNTH_THREADS: u32 = 8;

/// The utilisation of the floorplan of `v`: the table of the corpus, as our flow reads it.
fn utilisation_of(v: &Variant) -> Result<f64> {
    Ok(crate::pulp::utilisation::Utilisations::builtin()?.of(&v.id, super::FLOORPLAN_UTILISATION))
}

/// The generated inputs of a variant for its jobs of ORFS: its memory macros and hand floorplan.
/// Built once for a run, before its jobs start (they share the folders).
#[derive(Debug, Clone, Default)]
pub(crate) struct VariantInputs {
    macros: Option<runner::MacroInputs>,
    hand: Option<runner::HandInputs>,
}

/// The source files of variant `rv` as our flow reads them (`pnr_variant`, `pulp_inputs`): a
/// source copy of the overlay in place of its source.
fn source_list(
    root: &Path,
    pkg: &Path,
    rv: &rtl_bench::Variant,
) -> Result<crate::pulp::filelist::FileList> {
    let mut list = rv.file_list(pkg)?;
    crate::pulp::filelist::replace_sources_of(
        rtl_bench::OVERLAY,
        &mut list,
        &rv.source_copy_replaces(),
        pkg,
        &root.join(crate::pulp::filelist::CORPUS_DIR),
        &rv.id,
    )?;
    Ok(list)
}

/// The generated inputs of variant `id` on `kit`.
pub(crate) fn variant_inputs(root: &Path, pkg: &Path, kit: Kit, id: &str) -> Result<VariantInputs> {
    let rv = rtl_bench::variant_of(root, id)?;
    let list = source_list(root, pkg, &rv)?;
    Ok(VariantInputs {
        macros: macro_inputs(root, kit, id, &list.sources)?,
        hand: hand_inputs(root, kit, id)?,
    })
}

#[allow(clippy::too_many_arguments, reason = "the inputs of one job of ORFS")]
fn job_for(
    root: &Path,
    pkg: &Path,
    kit: Kit,
    threads: u32,
    timeout_s: u64,
    mem_cap_gib: u64,
    v: &Variant,
    inputs: &VariantInputs,
    sdc: &Path,
    (from, to): (&'static str, &'static str),
) -> Result<FullJob> {
    kit.require_orfs_flow()?;
    let rv = rtl_bench::variant_of(root, &v.id)?;
    let mut list = source_list(root, pkg, &rv)?;
    for (from, to) in inputs.macros.iter().flat_map(|m| &m.sources) {
        for f in &mut list.sources {
            if f == from {
                f.clone_from(to);
            }
        }
    }
    let slang_args: Vec<String> = rv
        .read_slang_args()
        .into_iter()
        .filter(|s| !ORFS_SLANG_ARGS.contains(&s.as_str()))
        .collect();
    Ok(FullJob {
        kit,
        top: rv.pnr_top().to_owned(),
        source: Start::Rtl(RtlSources {
            files: list.sources.clone(),
            headers: crate::pulp::filelist::headers(&list)?,
            include_dirs: list.include_dirs.clone(),
            defines: list.defines.clone(),
            slang_args,
        }),
        sdc: sdc.to_path_buf(),
        utilisation: utilisation_of(v)?,
        macros: inputs.macros.clone(),
        hand: inputs.hand.clone(),
        aspect_ratio: super::FLOORPLAN_ASPECT_RATIO,
        core_margin_um: super::FLOORPLAN_CORE_MARGIN_UM,
        threads,
        out: PathBuf::new(),
        timeout_s,
        mem_cap_gib,
        from,
        to,
        no_repair: false,
        plant: None,
        cache: None,
    })
}

/// The folder of the inputs of ORFS that we generate, below the repository. A folder is named by
/// the variant, the kit and a hash of its files, so a stage key that holds a path holds the
/// content.
const INPUTS_DIR: &str = "out/orfs-inputs";

/// The memory macros of variant `id` on `kit` for the ORFS job, in
/// `out/orfs-inputs/<variant>-<kit>-<hash>/`: the LEF and Liberty views of the generator
/// (`MacroData::write_views`, the files our flow reads) and a copy of the source file of each
/// memory module in `sources` whose body is the choice of the view by parameter set
/// (`MacroData::wrapper_bodies`); none for a variant without macros.
fn macro_inputs(
    root: &Path,
    kit: Kit,
    id: &str,
    sources: &[PathBuf],
) -> Result<Option<runner::MacroInputs>> {
    let data = crate::pulp::macros::MacroData::builtin()?;
    if !data.has_views(id) {
        return Ok(None);
    }
    let base = std::path::absolute(root.join(INPUTS_DIR))?;
    std::fs::create_dir_all(&base)?;
    let tmp = base.join(format!(
        ".{id}-{}-{}-{}",
        kit.technology(),
        std::process::id(),
        TMP_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    if tmp.exists() {
        std::fs::remove_dir_all(&tmp)?;
    }
    let w = data.write_views(id, kit, &tmp)?;
    // The copies of the sources: each memory module is defined in exactly one file.
    let mut copies: Vec<(PathBuf, String, String)> = Vec::new();
    for (module, body) in data.wrapper_bodies(id)? {
        let mut found = Vec::new();
        for f in sources {
            let text = std::fs::read_to_string(f)
                .with_context(|| format!("cannot read {}", f.display()))?;
            if text.contains(&format!("module {module}")) {
                found.push((f, text));
            }
        }
        let [(file, text)] = found.as_slice() else {
            bail!(
                "{id}: the memory module `{module}` is in {} source files, not in one",
                found.len()
            );
        };
        let at = copies.iter().position(|c| c.0 == **file);
        let text = at.map_or_else(|| text.clone(), |i| copies[i].2.clone());
        let text = crate::pulp::macros::replace_black_box(&text, &module, &body)
            .with_context(|| format!("{id}: {}", file.display()))?;
        match at {
            Some(i) => copies[i].2 = text,
            None => copies.push(((*file).clone(), copy_name(file), text)),
        }
    }
    for (_, name, text) in &copies {
        std::fs::write(tmp.join(name), text)?;
    }
    // The hash is of the names and bytes of every file, in name order.
    let mut names: Vec<String> = w
        .order
        .iter()
        .flat_map(|n| [format!("{n}.lef"), format!("{n}.lib")])
        .chain(copies.iter().map(|c| c.1.clone()))
        .collect();
    names.sort();
    let mut all = Vec::new();
    for n in &names {
        all.extend_from_slice(n.as_bytes());
        all.push(0);
        all.extend(std::fs::read(tmp.join(n))?);
        all.push(0);
    }
    let hash = sha256_hex(&all);
    let dir = base.join(format!("{id}-{}-{}", kit.technology(), &hash[..16]));
    // Another caller may have made the folder since: the content is the same.
    if dir.exists() || std::fs::rename(&tmp, &dir).is_err() {
        std::fs::remove_dir_all(&tmp)?;
        if !dir.is_dir() {
            bail!("cannot make {}", dir.display());
        }
    }
    Ok(Some(runner::MacroInputs {
        lefs: w
            .order
            .iter()
            .map(|n| dir.join(format!("{n}.lef")))
            .collect(),
        libs: w
            .order
            .iter()
            .map(|n| dir.join(format!("{n}.lib")))
            .collect(),
        sources: copies
            .into_iter()
            .map(|(from, name, _)| (from, dir.join(name)))
            .collect(),
    }))
}

/// The number of the next temporary folder of [`macro_inputs`] of this process.
static TMP_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// The name of the copy of source file `f` in the folder of the generated inputs.
fn copy_name(f: &Path) -> String {
    f.file_name().map_or_else(
        || "source.sv".to_owned(),
        |n| n.to_string_lossy().into_owned(),
    )
}

/// The judge of each variant with memory macros: the kit's files and the views of the macros
/// (`macro_inputs`, the files the job gives ORFS).
fn macro_judges(
    kit: Kit,
    variants: &[Variant],
    inputs: &BTreeMap<String, VariantInputs>,
    libertys: &[PathBuf],
) -> Result<BTreeMap<String, (FrontCtx, crate::lib_cells::LibCells)>> {
    let mut m = BTreeMap::new();
    for v in variants {
        if let Some(mi) = inputs.get(&v.id).and_then(|i| i.macros.clone()) {
            let views: Vec<(PathBuf, PathBuf)> = mi.lefs.into_iter().zip(mi.libs).collect();
            m.insert(
                v.id.clone(),
                front_run::variant_judge(kit, libertys, &views)?,
            );
        }
    }
    Ok(m)
}

/// The hand floorplan of variant `id` on `kit` for the ORFS job: die, core, the macro placement
/// and the pin exclusions. The Tcl is in a folder of its own named by its hash, so a new
/// placement changes the keys of the floorplan stage on, and not those of synthesis.
fn hand_inputs(root: &Path, kit: Kit, id: &str) -> Result<Option<runner::HandInputs>> {
    let data = crate::pulp::macros::MacroData::builtin()?;
    let Some(h) = data.hand_floorplan(id, kit, root)? else {
        return Ok(None);
    };
    let layers = runner::pin_layers(root, kit)?;
    let tcl = h
        .orfs_macro_placement()
        .with_context(|| format!("{id}: the hand floorplan"))?;
    let hash = sha256_hex(tcl.as_bytes());
    let dir = std::path::absolute(root.join(INPUTS_DIR))?.join(format!(
        "{id}-{}-floorplan-{}",
        kit.technology(),
        &hash[..16]
    ));
    std::fs::create_dir_all(&dir)?;
    let placement = dir.join(PLACEMENT_TCL);
    // The folder holds the hash of the text: write it once, whole, and never in place.
    if std::fs::read_to_string(&placement).ok().as_deref() != Some(tcl.as_str()) {
        let tmp = dir.join(format!(
            ".{PLACEMENT_TCL}.{}.{}",
            std::process::id(),
            TMP_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        std::fs::write(&tmp, &tcl)?;
        std::fs::rename(&tmp, &placement)?;
    }
    Ok(Some(runner::HandInputs {
        die_area: h.orfs_die_area(),
        core_area: h.orfs_core_area(),
        placement,
        pin_args: h
            .orfs_pin_args((&layers.0, &layers.1))
            .with_context(|| format!("{id}: the hand floorplan"))?,
    }))
}

/// The name of the macro placement Tcl in the folder of the hand floorplan.
const PLACEMENT_TCL: &str = "macro_placement.tcl";

/// The constraint text of a run of ORFS: the file of the package with the overlay of the corpus
/// for `kit`, in the units of the kit and at the period of the run.
fn kept_sdc_text(
    root: &Path,
    pkg: &Path,
    v: &Variant,
    kit: Kit,
    buffering: &BufferingKit,
    period: Option<&Period>,
    overlay: bool,
) -> Result<String> {
    let file = rtl_bench::variant_of(root, &v.id)?
        .kit_sdc(pkg)
        .with_context(|| format!("{} has no constraint file written for one kit", v.id))?;
    // The same condition as our flow (`pnr::prepare`): a plain run without a front mode reads the
    // package file as it is, so a plain comparison constrains the same clocks on both sides.
    let package = if overlay {
        crate::pulp::sdc_overlay::package_sdc(&file, &v.id, kit)?
    } else {
        std::fs::read_to_string(&file).with_context(|| format!("cannot read {}", file.display()))?
    };
    crate::pulp::timing::kit_sdc(
        &package,
        &buffering.sdc_units(kit)?,
        period.filter(|p| p.in_sdc).map(|p| p.ps),
    )
}

/// For a variant with a hand floorplan: the macros of the result `def` of ORFS are where the
/// floorplan puts them, at the position and with the orientation of its DEF (ORFS places and
/// does not move them; a macro that moved is a run that did not take the floorplan).
fn check_hand_macros(env: &OrfsEnv, id: &str, def: &Path) -> Result<()> {
    let data = crate::pulp::macros::MacroData::builtin()?;
    let Some(h) = data.hand_floorplan(id, env.o.kit, env.root)? else {
        return Ok(());
    };
    let moved = crate::pulp::macros::macros_moved(&read(&h.def)?, &read(def)?)?;
    if !moved.is_empty() {
        bail!(
            "{} macros of the hand floorplan of {} are not where it puts them in {}: {}",
            moved.len(),
            id,
            def.display(),
            moved.iter().take(3).cloned().collect::<Vec<_>>().join("; ")
        );
    }
    Ok(())
}

/// What the judge found in the clock tree stage of a run of ORFS.
struct StageJudged {
    /// The point at the period of the run; none without a period.
    point: Option<serde_json::Value>,
    /// The clock section of the tree of the stage `4_1_cts`.
    clock: Option<serde_json::Value>,
    /// The clock section of our tree (`post-cts.def`) of a run from our files, by the same judge.
    ours_clock: Option<serde_json::Value>,
}

/// What one run gives: the stages, the judge's result and the DEF whose units the routed lengths
/// take. A failed judge is the failure of the row, but the stages and the routing metrics that ran
/// stay in it.
type Ran = (Option<FullRun>, Option<Result<StageJudged>>, PathBuf);

/// The DEF of the stage `4_1_cts` of `run` in the run folder `work`, and, when the sweep has a
/// judge and a period, the point the judge finds in it. A run from the files of our flow
/// (`ours_tree`: our DEF right after `cts_refine`) judges our tree too, in the same process, by
/// the same judge and under the same constraints.
fn judge_stage(
    env: &OrfsEnv,
    id: &str,
    work: &Path,
    sdc: &Path,
    period: Option<&Period>,
    run: &FullRun,
    ours_tree: Option<&Path>,
) -> Result<StageJudged> {
    let def = stage_def_path(work);
    let _ = std::fs::remove_file(&def);
    run.run
        .export(&run.openroad, &run.results.join(CTS_ODB), &def, "stage_cts")?;
    let (judge, areas) = env.judge_of(id);
    check_hand_macros(env, id, &def)?;
    let point = match (judge, period) {
        (Some(ctx), Some(p)) => {
            let mut o = front_run::judge_value(
                ctx,
                areas,
                work,
                (&def, sdc),
                p.ps,
                None,
                // Both sides of a run from our folder read one netlist and one `flow.sdc`: the
                // unclocked pins are the design's own and are counted, not fatal.
                ours_tree.is_none(),
            )?;
            // What its own metrics say, beside what the judge found in the DEF. A file that
            // cannot be read, or has no such number, leaves the figure out; it never counts as
            // zero. The pin has no metric of the clock buffers of CTS: the key stays absent.
            if let Some(n) = std::fs::read_to_string(run.orfs_logs.join("4_1_cts.json"))
                .ok()
                .as_deref()
                .and_then(runner::cts_hold_buffers)
            {
                o["hold_buffers_logged"] = serde_json::json!(n);
            }
            Some(o)
        }
        _ => None,
    };
    // The clock section needs no period: the tree is judged in the DEF of the stage.
    let (clock, ours_clock) = match judge {
        Some(ctx) => (
            Some(front_run::judge_clock(
                ctx,
                areas,
                work,
                &def,
                sdc,
                "front-clock",
            )?),
            ours_tree
                .map(|t| front_run::judge_clock(ctx, areas, work, t, sdc, "front-clock-ours"))
                .transpose()?,
        ),
        None => (None, None),
    };
    Ok(StageJudged {
        point,
        clock,
        ours_clock,
    })
}

/// How the value of a metric file becomes the value of our key.
#[derive(Clone, Copy)]
enum Unit {
    /// As it is.
    Same,
    /// Um in the file, database units in our key (the units of the DEF of the run).
    UmToDbu,
}

/// One mapping: our key, the metric of ORFS and the unit conversion.
type Metric = (&'static str, &'static str, Unit);

/// The metrics of the stage `5_1_grt` of ORFS (`<logs>/5_1_grt.json`) and the key of our `groute`
/// output each one gives. The length of `OpenROAD` adds one `GCell` side per straight run, which is
/// what `run_wirelength_um` counts; `wirelength_um` and the overflow have no counterpart (ORFS
/// counts overflow in tracks, ours is um of demand over capacity), so they stay absent. The via
/// count of `5_1_grt` is not the number of vias of our global route (it was 355 and 9 on runs
/// where ours was 56507), so `groute.vias` stays absent on a row of ORFS.
const GRT_METRICS: [Metric; 1] = [(
    "run_wirelength_um",
    "globalroute__global_route__wirelength",
    Unit::Same,
)];

/// The metrics of the stage `5_2_route` (`<logs>/5_2_route.json`) and the key of our `droute`
/// output each one gives; the wirelength is in um in the file.
const DRT_METRICS: [Metric; 3] = [
    ("vias", "detailedroute__route__vias", Unit::Same),
    ("violations", "detailedroute__route__drc_errors", Unit::Same),
    (
        "wire_dbu",
        "detailedroute__route__wirelength",
        Unit::UmToDbu,
    ),
];

/// The `groute` and `droute` outputs of a row of ORFS from the metrics files of its routing
/// stages (`None`: the stage did not run), with the notes for a stage that ran and lacks a
/// metric (the key stays absent, and so does an output with no key). `dbu_per_um` is the unit of
/// the DEF of the run.
fn route_outputs_of(
    grt: Option<&serde_json::Value>,
    route: Option<&serde_json::Value>,
    dbu_per_um: Option<f64>,
) -> (BTreeMap<String, serde_json::Value>, Vec<String>) {
    let mut notes = Vec::new();
    let mut pick = |out: &str, stage: &str, file: Option<&serde_json::Value>, table: &[Metric]| {
        let file = file?;
        let mut o = serde_json::Map::new();
        for (key, name, unit) in table {
            let Some(v) = file.get(name).and_then(serde_json::Value::as_f64) else {
                notes.push(format!(
                    "{stage}.json has no number `{name}`: {out}.{key} is left out"
                ));
                continue;
            };
            let value = match (unit, dbu_per_um) {
                (Unit::Same, _) => file[name].clone(),
                (Unit::UmToDbu, Some(d)) => serde_json::json!((v * d).round()),
                (Unit::UmToDbu, None) => {
                    notes.push(format!(
                        "the database unit of the DEF of the run is unknown: {out}.{key} is left out"
                    ));
                    continue;
                }
            };
            o.insert((*key).to_owned(), value);
        }
        Some((out.to_owned(), serde_json::Value::Object(o)))
    };
    let mut out = BTreeMap::new();
    for (name, o) in [
        pick("groute", "5_1_grt", grt, &GRT_METRICS),
        pick("droute", "5_2_route", route, &DRT_METRICS),
    ]
    .into_iter()
    .flatten()
    {
        if o.as_object().is_some_and(|m| !m.is_empty()) {
            out.insert(name, o);
        }
    }
    (out, notes)
}

/// The database units per um of the DEF `def` (its first lines).
fn def_units(def: &Path) -> Result<f64> {
    use std::io::Read as _;
    let mut head = Vec::new();
    std::fs::File::open(def)
        .with_context(|| format!("cannot read {}", def.display()))?
        .take(1 << 16)
        .read_to_end(&mut head)?;
    crate::drc_tiles::def_dbu(&String::from_utf8_lossy(&head))
        .with_context(|| format!("{} has no units", def.display()))
}

/// The routing outputs of the run and its notes: the metrics files of the stages that ran, none
/// for a stage that did not run or whose file does not read. `units_def` is the DEF whose units
/// the wire length of the detailed route takes.
fn route_outputs(
    logs: &Path,
    units_def: &Path,
) -> (BTreeMap<String, serde_json::Value>, Vec<String>) {
    let read = |stage: &str| -> Option<serde_json::Value> {
        serde_json::from_str(&std::fs::read_to_string(logs.join(format!("{stage}.json"))).ok()?)
            .ok()
    };
    let dbu = def_units(units_def).ok();
    route_outputs_of(read("5_1_grt").as_ref(), read("5_2_route").as_ref(), dbu)
}

/// Refuses `--no-repair` for a run that does not end at the placement: the placement without
/// repair is a variant of the detailed placement, and the rows of a later stage would not say
/// which placement they continue.
fn check_no_repair(from: &str, to: &str, id: &str) -> Result<()> {
    if from == "cts" || from == "routing" || to != "placement" {
        bail!(
            "{id}: --no-repair leaves the detailed placement and runs the stage placement: use --to placement and no --from cts or routing"
        );
    }
    Ok(())
}

/// Refuses a floorplan record that is not the one the job of ORFS builds: the utilisation of the
/// variant. Our flow writes the record (`floorplan.json`); the folder of a run of ORFS has none.
fn check_floorplan(input: &Path, v: &Variant, from: &str) -> Result<()> {
    let file = input.join(super::KEPT_FLOORPLAN);
    let text = match std::fs::read_to_string(&file) {
        Ok(t) => t,
        Err(_) if from != "placement" => return Ok(()),
        Err(e) => bail!("--from placement reads {}: {e}", file.display()),
    };
    let fp: super::FloorplanRecord =
        serde_json::from_str(&text).with_context(|| format!("cannot read {}", file.display()))?;
    let want = utilisation_of(v)?;
    if (fp.utilisation - want).abs() > 1e-9 {
        bail!(
            "{} was run at utilisation {}, the ORFS job of {} takes {want}: the placements would not compare",
            input.display(),
            fp.utilisation,
            v.id
        );
    }
    Ok(())
}

/// The DEF of our flow that a run from `cts` or `routing` starts from, in its run folder: the
/// placed design before the clock tree for `cts`, with the clock tree for `routing`.
fn boundary_def(from: &str) -> &'static str {
    if from == "cts" {
        super::KEPT_PRE_CTS_DEF
    } else {
        super::KEPT_DEF
    }
}

/// Takes the files of the earlier run folder `input` (read only) that `--from` starts from: the
/// constraint file into `sdc` of the run folder `work`, and for `cts` and `routing` either the
/// databases of `<input>/orfs/results` into `<work>/orfs/results` (a folder of a run of ORFS) or,
/// for a folder of our flow (no `orfs/results`), the DEF at the boundary of the stage, which the
/// run imports.
fn take_input(
    input: &Path,
    work: &Path,
    sdc: &Path,
    v: &Variant,
    from: &str,
) -> Result<Option<runner::Plant>> {
    let kept = input.join(super::KEPT_SDC);
    if !kept.is_file() {
        bail!(
            "--from {from} needs the files of an earlier run in {}: {} is missing",
            input.display(),
            kept.display()
        );
    }
    check_floorplan(input, v, from)?;
    std::fs::copy(&kept, sdc).with_context(|| format!("cannot copy {}", kept.display()))?;
    if from == "cts" || from == "routing" {
        let (from_results, to) = (input.join("orfs/results"), work.join("orfs"));
        if !from_results.is_dir() {
            let def = input.join(boundary_def(from));
            if !def.is_file() {
                bail!(
                    "--from {from} needs the databases of a run of ORFS ({} is missing) or the DEF of a run of our flow ({} is missing)",
                    from_results.display(),
                    def.display()
                );
            }
            // The clock tree ran in our flow: the DEFs before and after it are there.
            let ours_tree = input.join(super::KEPT_POST_CTS_DEF);
            for needed in [input.join(super::KEPT_PRE_CTS_DEF), ours_tree.clone()] {
                if !needed.is_file() {
                    bail!(
                        "--from {from} needs the run of our flow to have built its clock tree: {} is missing",
                        needed.display()
                    );
                }
            }
            let _ = std::fs::remove_dir_all(&to);
            return Ok(Some(runner::Plant {
                def,
                sdc: sdc.to_path_buf(),
                ours_tree,
            }));
        }
        let _ = std::fs::remove_dir_all(&to);
        copy_tree(&from_results, &to.join("results"))?;
    }
    Ok(None)
}

/// Copies the folder `from` to `to`, with its files and folders.
fn copy_tree(from: &Path, to: &Path) -> Result<()> {
    std::fs::create_dir_all(to)?;
    for e in std::fs::read_dir(from)? {
        let e = e?;
        let target = to.join(e.file_name());
        if e.file_type()?.is_dir() {
            copy_tree(&e.path(), &target)?;
        } else {
            std::fs::copy(e.path(), &target)
                .with_context(|| format!("cannot copy {}", e.path().display()))?;
        }
    }
    Ok(())
}

/// One run of ORFS for `v` at `period` (none: the period of the constraint file of the
/// package), judged when the sweep has a judge. The row says why when a stage fails.
fn run_one(env: &OrfsEnv, v: &Variant, period: Option<&Period>, tag: Option<&str>) -> Row {
    println!("{}: ORFS run ({} cells)", v.id, v.cells);
    let load_start = load_average();
    let work = run_folder(env.logs, &v.id, tag);
    let mut row = Row::blank(&v.id, v.cells);
    row.clock_period_ps = period.map(|p| p.ps);
    row.period_source = period.map(|p| p.source.clone());
    row.loadavg_start = load_start;
    row.log_dir = work
        .strip_prefix(env.root)
        .unwrap_or(&work)
        .to_string_lossy()
        .into_owned();
    let res = (|| -> Result<Ran> {
        std::fs::create_dir_all(&work)?;
        let sdc = work.join(super::KEPT_SDC);
        if env.from == "synth" {
            let text = kept_sdc_text(
                env.root,
                env.pkg,
                v,
                env.o.kit,
                env.buffering,
                period,
                env.o.front.measures(),
            )?;
            std::fs::write(&sdc, &text)?;
        }
        let mut plant = None;
        let input = if env.from == "synth" {
            None
        } else {
            let from_dir = env.o.from_dir.as_deref().with_context(|| {
                format!("--from {} needs the run folder of --from-dir", env.from)
            })?;
            let input = run_folder(from_dir, &v.id, tag);
            plant = take_input(&input, &work, &sdc, v, env.from)?;
            Some(input)
        };
        let mut job = job_of(env, v, &sdc, input.as_deref(), &work)?;
        // The database units of the routed lengths: the DEF the run starts from, or the DEF of
        // the stage `4_1_cts`.
        let units_def = plant
            .as_ref()
            .map_or_else(|| stage_def_path(&work), |p| p.def.clone());
        let ours_tree = plant.as_ref().map(|p| p.ours_tree.clone());
        job.plant = plant;
        std::fs::create_dir_all(&job.out)?;
        let run = job.run(env.root)?;
        if run.failed.is_some() || !run.stages.iter().any(|s| s.name == CTS_STAGE) {
            return Ok((Some(run), None, units_def));
        }
        let judged = judge_stage(env, &v.id, &work, &sdc, period, &run, ours_tree.as_deref());
        Ok((Some(run), Some(judged), units_def))
    })();
    match res {
        Ok((run, judged, units_def)) => {
            if let Some(run) = &run {
                record_stages(env, v, &mut row, run);
            }
            if let Some(run) = &run {
                let (outputs, notes) = route_outputs(&run.orfs_logs, &units_def);
                row.outputs.extend(outputs);
                for n in notes {
                    println!("{}: note: {n}", v.id);
                }
            }
            match judged {
                Some(Ok(j)) => {
                    for (key, value) in [
                        ("front", j.point),
                        (front_run::CLOCK_OUTPUT, j.clock),
                        (front_run::OURS_CLOCK_OUTPUT, j.ours_clock),
                    ] {
                        if let Some(value) = value {
                            row.outputs.insert(key.to_owned(), value);
                        }
                    }
                }
                Some(Err(e)) => {
                    row.status = Status::Error;
                    row.failed_step = Some("front_judge".to_owned());
                    row.first_error = Some(format!("{e:#}"));
                }
                None => {}
            }
        }
        Err(e) => {
            row.status = Status::Error;
            row.failed_step = Some("front_judge".to_owned());
            row.first_error = Some(format!("{e:#}"));
        }
    }
    row.loadavg_end = load_average();
    row
}

/// The steps, the memory and the failure of the stages of `run` in `row`.
fn record_stages(env: &OrfsEnv, v: &Variant, row: &mut Row, run: &FullRun) {
    let steps: Vec<StepRow> = run.stages.iter().map(step_row).collect();
    let restored = run.stages.iter().filter(|s| s.cached).count();
    if restored > 0 {
        println!(
            "{}: {restored} of {} stages restored from the cache",
            v.id,
            run.stages.len()
        );
    }
    row.runs = vec![ThreadRun {
        threads: env.o.threads,
        wall_s: super::round1(steps.iter().map(|s| s.wall_s).sum()),
        cpu_s: super::round1(steps.iter().map(|s| s.cpu_s).sum()),
        max_rss_mib: steps.iter().map(|s| s.max_rss_mib).max().unwrap_or(0),
        sampled_peak_mib: steps.iter().map(|s| s.sampled_peak_mib).max().unwrap_or(0),
        steps,
    }];
    row.kept_step = run.stages.last().map(|s| s.name.to_owned());
    if let Some((stage, why)) = &run.failed {
        row.status = Status::Error;
        row.failed_step = Some((*stage).to_owned());
        row.first_error = Some(why.clone());
    }
}

/// The row of a variant whose period cannot be found: it did not run, and says why.
fn setup_error_row(v: &Variant, e: &anyhow::Error) -> Row {
    let mut row = Row::blank(&v.id, v.cells);
    row.status = Status::Error;
    row.failed_step = Some("setup".to_owned());
    row.first_error = Some(format!("{e:#}"));
    row
}

/// One job of the sweep for ORFS.
fn run_item(env: &OrfsEnv, item: &Item) -> Done {
    match item {
        Item::Plain(v) => {
            let row = match v.period_ps(env.o.kit, env.o.period_ps) {
                Ok(period) => run_one(env, v, period.as_ref(), None),
                Err(e) => setup_error_row(v, &e),
            };
            Done {
                rows: vec![row],
                search: None,
            }
        }
        Item::Front(v, r) => {
            let tag = r.tag();
            let mut row = run_one(env, v, Some(&r.period), Some(&tag));
            row.front_index = r.index;
            Done {
                rows: vec![row],
                search: None,
            }
        }
        Item::Search(v, start) => {
            let mut s = search(env, v, start);
            Done {
                rows: std::mem::take(&mut s.rows),
                search: Some(SearchDone {
                    variant: v.id.clone(),
                    start: start.ps,
                    result: Ok(s),
                }),
            }
        }
    }
}

/// The search of the minimum period of ORFS: each target is one run in `search<target>`.
fn search(env: &OrfsEnv, v: &Variant, start: &Period) -> front_run::Search {
    front_run::search_min(start.ps, |t| {
        let tag = format!("search{t}");
        let period = Period {
            ps: t,
            source: format!("the search of the minimum period, target {t} ps"),
            in_sdc: true,
        };
        let v = front_run::at_period(v, &period);
        let row = run_one(env, &v, Some(&period), Some(&tag));
        let point = front_run::point_of(&row);
        SearchRun { row, point }
    })
}

/// Whether a run from `cts` or `routing` starts from folders of our flow (no `orfs/results`
/// below the variant folder) and not from those of a run of ORFS.
///
/// # Errors
/// Some variant folders are ours and some are of ORFS: the rows would have two origins.
fn from_ours(o: &Options, variants: &[Variant], from: &str) -> Result<bool> {
    let Some(dir) = o
        .from_dir
        .as_deref()
        .filter(|_| from == "cts" || from == "routing")
    else {
        return Ok(false);
    };
    let ours: Vec<bool> = variants
        .iter()
        .map(|v| !run_folder(dir, &v.id, None).join("orfs/results").is_dir())
        .collect();
    if ours.iter().any(|b| *b) && !ours.iter().all(|b| *b) {
        bail!(
            "{} holds folders of our flow and folders of ORFS: a run starts from one kind",
            dir.display()
        );
    }
    let ours = ours.first().copied().unwrap_or(false);
    if ours && o.front != crate::pulp::pnr::FrontMode::Off {
        bail!(
            "--front, --front-at and --min-search take no folder of our flow in --from-dir ({}): our flow keeps one run per variant, not one per period",
            dir.display()
        );
    }
    Ok(ours)
}

/// Runs the sweep of ORFS and returns the folder of its logs. The same options as the sweep of our
/// flow, but no `--set`, macro option, thread-count check or timing steps.
///
/// # Errors
/// A missing tool or input, or an option that has no meaning for ORFS.
#[allow(
    clippy::too_many_lines,
    reason = "the set-up, the jobs and the result file in one place, as `run`"
)]
#[allow(
    clippy::disallowed_methods,
    reason = "the stamp of a result file names when it ran; no result reads it"
)]
pub(super) fn run(root: &Path, o: &Options) -> Result<PathBuf> {
    front_run::check_options(o)?;
    if o.compare || !o.extra_sets.is_empty() || o.macro_def.is_some() || o.macro_placer.is_some() {
        bail!(
            "--flow orfs takes no --set, --macro-def or --macro-placer and no thread-count check"
        );
    }
    if o.record && (o.cpu_limit_s.is_some() || o.period_ps.is_some()) {
        bail!("--record does not take --cpu-limit or --period-ps");
    }
    let pkg = crate::pulp::set::package()?;
    let (variants, mut skipped): (Vec<Variant>, Vec<Skipped>) = select_variants(root, &pkg, o)?;
    let (variants, more) = orfs_variants(root, variants, o.kit)?;
    skipped.extend(more);
    crate::pulp::select::refuse_named(&o.variants, &skipped)?;
    let out_dir = crate::pulp::results::output_dir_of(root, o.dry, o.record)?;
    for s in &skipped {
        println!("skip {}: {}", s.design_id, s.reason);
    }
    let from = runner::our_stage(o.from.as_deref().unwrap_or("synth"))?;
    for v in &variants {
        runner::select(from, to_of(o, &v.id, from)?)?;
        if o.orfs_no_repair {
            check_no_repair(from, to_of(o, &v.id, from)?, &v.id)?;
        }
    }
    crate::reference::binary("Yosys", "SC_YOSYS", "bin/yosys")?;
    let (commit, dirty) = source_state(|args| git(root, args));
    let sc = crate::sc_tools::sc_binary(root)?;
    let kit = crate::pulp::kit::prepare(root, o.kit, &sc)?;
    let areas = crate::lib_cells::liberty_files_cells(&kit.libertys)?;
    // A plain run is judged too: its stage DEF and its point at the period of the manifest.
    let ctx = front_run::context(o.kit, &kit.libertys)?;
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let target_id = if from_ours(o, &variants, from)? {
        super::target_from_ours(o.kit)
    } else {
        super::target_for(Flow::Orfs, o.kit, o.front)
    };
    let sweep_id = format!("{}-{target_id}", utc_stamp(secs));
    let logs = root.join(crate::pulp::set::LOGS_DIR).join(&sweep_id);
    std::fs::create_dir_all(&logs)?;
    let inputs = variants
        .iter()
        .map(|v| Ok((v.id.clone(), variant_inputs(root, &pkg, o.kit, &v.id)?)))
        .collect::<Result<BTreeMap<_, _>>>()?;
    let env = OrfsEnv {
        root,
        o,
        pkg: &pkg,
        logs: &logs,
        buffering: &kit.buffering,
        areas: &areas,
        ctx: Some(&ctx),
        macro_judges: macro_judges(o.kit, &variants, &inputs, &kit.libertys)?,
        inputs,
        from,
    };
    let items = front_run::items(&variants, o)?;
    let partial = logs.join("rows.jsonl");
    let done = super::run_parallel(
        items.len(),
        o.jobs,
        |i| run_item(&env, &items[i]),
        |d: &Done| {
            use std::io::Write as _;
            for row in &d.rows {
                if let (Ok(line), Ok(mut f)) = (
                    serde_json::to_string(row),
                    std::fs::OpenOptions::new()
                        .create(true)
                        .append(true)
                        .open(&partial),
                ) {
                    let _ = writeln!(f, "{line}");
                }
            }
        },
    );
    let (rows, searches) = front_run::split(done);
    let mut sweep = Sweep {
        missing: Vec::new(),
        schema_version: super::SCHEMA_VERSION,
        id: sweep_id,
        target_id: target_id.to_owned(),
        corpus_version: read(&pkg.join("VERSION"))?.trim().to_owned(),
        corpus_commit: read(&pkg.join("SOURCE_COMMIT"))?.trim().to_owned(),
        corpus_path: pkg.to_string_lossy().into_owned(),
        siliconcraft_commit: commit.clone(),
        siliconcraft_dirty: dirty,
        flake_lock_sha256: sha256_hex(&std::fs::read(root.join("flake.lock")).unwrap_or_default()),
        tool_version: format!("ORFS {}", runner::orfs_rev(root)),
        library: kit.library.clone(),
        dont_use: kit.dont_use.clone(),
        cpu_limit_s: o.cpu_limit_s,
        wall_limit_s: o.cpu_limit_s.map(|c| c * WALL_FACTOR),
        mem_cap_mib: o.mem_cap_mib.unwrap_or(STAGE_CAP_GIB * 1024),
        threads: o.threads,
        machine: machine(),
        rows,
        skipped,
        issues: BTreeMap::new(),
    };
    print!("\n{}", sweep.summary());
    if let Some(dir) = out_dir {
        sweep.carry_issues(&dir);
        let path = sweep.write(&dir)?;
        println!(
            "wrote {}",
            path.strip_prefix(root).unwrap_or(&path).display()
        );
    }
    if o.front == super::FrontMode::FrontAt {
        print!("{}", front_run::front_at_report(&sweep.rows));
    }
    front_run::finish_searches(root, o, &searches, &commit)?;
    Ok(logs)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn to_defaults_to_the_later_of_cts_and_from() {
        assert_eq!(super::default_to("synth"), "cts");
        assert_eq!(super::default_to("placement"), "cts");
        assert_eq!(super::default_to("cts"), "cts");
        assert_eq!(super::default_to("routing"), "routing");
        // An unknown name is left to `our_stage`, which refuses it.
        assert_eq!(super::default_to("elaborate"), "cts");
    }

    #[test]
    fn a_kit_without_a_reference_flow_has_no_job_of_orfs() {
        let tmp = tempfile::tempdir().unwrap();
        let pkg = crate::pulp::testpkg::write(tmp.path());
        let v = crate::pulp::rtl_bench::variant_of(tmp.path(), "serial_link.default").unwrap();
        let sdc = tmp.path().join("a.sdc");
        let e = job_for(
            tmp.path(),
            &pkg,
            Kit::ASAP7_MVT,
            1,
            60,
            STAGE_CAP_GIB,
            &v,
            &VariantInputs::default(),
            &sdc,
            ("synth", "synth"),
        )
        .map(|_| ())
        .unwrap_err()
        .to_string();
        assert!(e.contains("asap7-mvt") && e.contains("one Vt class"), "{e}");
    }

    #[test]
    fn the_orfs_constraint_text_has_the_overlay_of_its_kit() {
        let tmp = tempfile::tempdir().unwrap();
        let pkg = crate::pulp::testpkg::write(tmp.path());
        let v = crate::pulp::rtl_bench::variant_of(tmp.path(), "serial_link.default").unwrap();
        let kit = BufferingKit {
            buffers: vec![],
            site: String::new(),
            io_layers: crate::pulp::kit::IoLayers::default(),
            wire: Some(crate::pulp::kit_wire::WireRc::default()),
            tap: None,
            reference: None,
            tie_cells: std::collections::BTreeMap::new(),
            place_density: 0.6,
        };
        let text = kept_sdc_text(tmp.path(), &pkg, &v, Kit::SKY130, &kit, None, true).unwrap();
        assert!(
            text.contains("create_generated_clock -name clk_slow"),
            "{text}"
        );
        assert!(
            text.contains("[get_nets -hierarchical *clk_slow]"),
            "{text}"
        );
        let text = kept_sdc_text(tmp.path(), &pkg, &v, Kit::ASAP7, &kit, None, true).unwrap();
        assert!(!text.contains("clk_slow"), "{text}");
        // A plain run (no front mode) reads the package file as it is, as our full flow does.
        let text = kept_sdc_text(tmp.path(), &pkg, &v, Kit::SKY130, &kit, None, false).unwrap();
        assert!(!text.contains("clk_slow"), "{text}");
    }

    #[test]
    fn orfs_runs_a_variant_with_macros_only_with_a_hand_floorplan() {
        let m = crate::pulp::rtl_bench::Manifest::parse(
            &std::fs::read_to_string(crate::xtask_dir().join("../bench/corpus/rtl-bench.toml"))
                .unwrap(),
        )
        .unwrap();
        let ids = [
            "cva6.default",
            "cva6.narrow",
            "opentitan.earlgrey",
            "ibex.minimal",
        ];
        let all: Vec<Variant> = m
            .variant
            .iter()
            .filter(|v| ids.contains(&v.id.as_str()))
            .cloned()
            .collect();
        assert_eq!(all.len(), 4);
        let root = crate::xtask_dir().join("..");
        let (run, skipped) = orfs_variants(&root, all.clone(), Kit::SKY130).unwrap();
        let run: Vec<&str> = run.iter().map(|v| v.id.as_str()).collect();
        // The one variant with memory macros and a hand floorplan on sky130 runs.
        assert_eq!(run, ["cva6.default", "ibex.minimal"]);
        let why = |id: &str| {
            skipped
                .iter()
                .find(|s| s.design_id == id)
                .map(|s| s.reason.as_str())
                .unwrap()
        };
        assert_eq!(
            why("opentitan.earlgrey"),
            "a chip floorplan has no ORFS flow"
        );
        // A variant with memory macros and no hand floorplan is refused by name, not left to
        // fail inside ORFS; so is the one with a floorplan on the other kit.
        assert_eq!(
            why("cva6.narrow"),
            "cva6.narrow has memory macros and no hand floorplan on sky130"
        );
        let (run, skipped) = orfs_variants(&root, all, Kit::ASAP7).unwrap();
        assert!(!run.iter().any(|v| v.id.starts_with("cva6")));
        assert!(skipped.iter().any(|s| s.design_id == "cva6.default"
            && s.reason == "cva6.default has memory macros and no hand floorplan on asap7"));
        let e = crate::pulp::select::refuse_named(&["cva6.narrow".to_owned()], &skipped)
            .unwrap_err()
            .to_string();
        assert!(
            e.contains("cva6.narrow") && e.contains("hand floorplan"),
            "{e}"
        );
    }

    /// The job reads the copy of a source and the top that our flow reads (`pnr_top`), not the
    /// sources and top of the package.
    #[test]
    fn the_job_reads_the_source_copies_and_the_top_of_our_flow() {
        let tmp = tempfile::tempdir().unwrap();
        let pkg = crate::pulp::testpkg::write(tmp.path());
        let copy_text = "module ibex_minimal_synth; endmodule\nmodule wrapped; endmodule\n";
        let corpus = tmp.path().join("bench/corpus");
        std::fs::write(corpus.join("copy.sv"), copy_text).unwrap();
        let source = "designs/ibex/src/a.sv";
        let sha256 = sha256_hex(&std::fs::read(pkg.join(source)).unwrap());
        let path = tmp.path().join(crate::pulp::set::MANIFEST);
        let mut m = rtl_bench::Manifest::parse(&std::fs::read_to_string(&path).unwrap()).unwrap();
        let v = m
            .variant
            .iter_mut()
            .find(|v| v.id == "ibex.minimal")
            .unwrap();
        v.source_copies.push(rtl_bench::SourceCopy {
            source: source.to_owned(),
            sha256,
            with: "copy.sv".to_owned(),
            reason: "test".to_owned(),
            pnr_top: Some("wrapped".to_owned()),
        });
        std::fs::write(&path, m.text().unwrap()).unwrap();
        let v = rtl_bench::variant_of(tmp.path(), "ibex.minimal").unwrap();
        let job = job_for(
            tmp.path(),
            &pkg,
            Kit::SKY130,
            1,
            1,
            1,
            &v,
            &VariantInputs::default(),
            Path::new("/x/flow.sdc"),
            ("synth", "synth"),
        )
        .unwrap();
        assert_eq!(job.top, "wrapped");
        let Start::Rtl(r) = &job.source else {
            panic!("not RTL")
        };
        assert_eq!(r.files, [corpus.join("copy.sv")]);
        // A variant without a copy keeps the package sources and its top.
        let plain = rtl_bench::variant_of(tmp.path(), "serial_link.default").unwrap();
        let job = job_for(
            tmp.path(),
            &pkg,
            Kit::SKY130,
            1,
            1,
            1,
            &plain,
            &VariantInputs::default(),
            Path::new("/x/flow.sdc"),
            ("synth", "synth"),
        )
        .unwrap();
        assert_eq!(job.top, "t");
        let Start::Rtl(r) = &job.source else {
            panic!("not RTL")
        };
        assert_eq!(r.files, [pkg.join("designs/serial_link/src/a.sv")]);
    }

    /// The inputs of ORFS for a macro variant are the files our flow reads, in a folder that
    /// holds their hash, and a copy of the source with the module of the memories; the paths of
    /// `ORFS_INPUTS` hold the generator. The views of ASAP7 need no kit directory.
    #[test]
    fn the_macro_inputs_are_the_views_of_our_flow_in_a_folder_of_their_content() {
        let root = tempfile::tempdir().unwrap();
        let stub = crate::workspace_root().join("bench/corpus/cva6-tc_sram_stubs.sv");
        // The module is in the stub only; the other file has none.
        std::fs::write(root.path().join("other.sv"), "module x; endmodule\n").unwrap();
        let sources = [root.path().join("other.sv"), stub.clone()];
        let a = macro_inputs(root.path(), Kit::ASAP7, "cva6.default", &sources)
            .unwrap()
            .unwrap();
        let dir = a.lefs[0].parent().unwrap();
        let name = dir.file_name().unwrap().to_str().unwrap();
        assert!(
            name.starts_with("cva6.default-asap7-")
                && name.len() == "cva6.default-asap7-".len() + 16,
            "{name}"
        );
        assert_eq!(a.lefs.len(), 2);
        // The memory module of the stub is the choice of the views; the copy is in the folder.
        assert_eq!(
            a.sources,
            [(stub.clone(), dir.join("cva6-tc_sram_stubs.sv"))]
        );
        let copy = std::fs::read_to_string(&a.sources[0].1).unwrap();
        let (_, body) = &crate::pulp::macros::MacroData::builtin()
            .unwrap()
            .wrapper_bodies("cva6.default")
            .unwrap()[0];
        assert!(copy.contains(body.as_str()), "{copy}");
        assert!(!copy.contains("syn_black_box"), "{copy}");
        // The files are what `write_views` writes.
        let other = tempfile::tempdir().unwrap();
        let w = crate::pulp::macros::MacroData::builtin()
            .unwrap()
            .write_views("cva6.default", Kit::ASAP7, other.path())
            .unwrap();
        for (i, n) in w.order.iter().enumerate() {
            let (lef, lib) = &w.files[n];
            assert_eq!(
                std::fs::read(lef).unwrap(),
                std::fs::read(&a.lefs[i]).unwrap()
            );
            assert_eq!(
                std::fs::read(lib).unwrap(),
                std::fs::read(&a.libs[i]).unwrap()
            );
        }
        // A second call finds the folder and leaves no temporary one.
        let b = macro_inputs(root.path(), Kit::ASAP7, "cva6.default", &sources)
            .unwrap()
            .unwrap();
        assert_eq!(a, b);
        let entries = std::fs::read_dir(root.path().join(INPUTS_DIR))
            .unwrap()
            .count();
        assert_eq!(entries, 1);
        assert!(
            macro_inputs(root.path(), Kit::ASAP7, "ibex.minimal", &sources)
                .unwrap()
                .is_none()
        );
        // The module in no source file or in two is refused.
        let e = macro_inputs(root.path(), Kit::ASAP7, "cva6.default", &sources[..1])
            .unwrap_err()
            .to_string();
        assert!(
            e.contains("tc_sram_blackbox") && e.contains("0 source files"),
            "{e}"
        );
        let e = macro_inputs(
            root.path(),
            Kit::ASAP7,
            "cva6.default",
            &[stub.clone(), stub],
        )
        .unwrap_err()
        .to_string();
        assert!(e.contains("2 source files"), "{e}");
    }

    /// Jobs of a sweep make the inputs of a variant at the same time: every caller gets the same
    /// folder and no error, and no temporary folder is left.
    #[test]
    fn the_macro_inputs_of_a_variant_can_be_made_by_several_threads_at_once() {
        let root = tempfile::tempdir().unwrap();
        let stub = crate::workspace_root().join("bench/corpus/cva6-tc_sram_stubs.sv");
        let all = super::super::run_parallel(
            8,
            8,
            |_| {
                macro_inputs(
                    root.path(),
                    Kit::ASAP7,
                    "cva6.default",
                    std::slice::from_ref(&stub),
                )
                .map_err(|e| format!("{e:#}"))
            },
            |_| {},
        );
        let first = all[0].as_ref().unwrap();
        assert!(all.iter().all(|r| r.as_ref().unwrap() == first), "{all:?}");
        assert_eq!(
            std::fs::read_dir(root.path().join(INPUTS_DIR))
                .unwrap()
                .count(),
            1
        );
    }

    /// The paths that the generator and the views of a macro variant come from are inputs of
    /// ORFS (a change there changes the keys).
    #[test]
    fn the_generator_is_an_input_of_orfs() {
        for p in ["xtask-stack/src/sram/", "xtask-stack/data/sram/"] {
            assert!(ORFS_INPUTS.contains(&p), "{p}");
            assert!(crate::workspace_root().join(p).is_dir(), "{p}");
        }
    }

    fn job(kit: crate::pulp::kit::Kit) -> FullJob {
        FullJob {
            kit,
            top: "ibex_top".into(),
            source: Start::Rtl(RtlSources {
                files: vec![],
                headers: vec![],
                include_dirs: vec![],
                defines: vec![],
                slang_args: vec![],
            }),
            sdc: PathBuf::from("/x/flow.sdc"),
            utilisation: 0.5,
            macros: None,
            hand: None,
            aspect_ratio: 1.0,
            core_margin_um: 5.0,
            threads: 1,
            out: PathBuf::from("/o"),
            timeout_s: 1,
            mem_cap_gib: 1,
            from: "synth",
            to: "cts",
            no_repair: false,
            plant: None,
            cache: None,
        }
    }

    /// The key of the first stage holds the headers the sources include, not only the sources.
    #[test]
    fn a_header_change_changes_the_key_of_the_run() {
        let tmp = tempfile::tempdir().unwrap();
        let (src, hdr) = (tmp.path().join("a.sv"), tmp.path().join("h.svh"));
        std::fs::write(&src, "module a; endmodule").unwrap();
        std::fs::write(&hdr, "`define W 3").unwrap();
        let mut j = job(Kit::SKY130);
        j.source = Start::Rtl(RtlSources {
            files: vec![src],
            headers: vec![hdr.clone()],
            include_dirs: vec![],
            defines: vec![],
            slang_args: vec![],
        });
        let stages = j.stages().unwrap();
        let before = j.base_key(&stages).unwrap();
        assert_eq!(before, j.base_key(&stages).unwrap());
        std::fs::write(&hdr, "`define W 4").unwrap();
        assert_ne!(before, j.base_key(&stages).unwrap());
    }

    /// A folder of our flow gives the DEF at the boundary of the stage (before the clock tree for
    /// `cts`, with it for `routing`) and the constraint file; a folder of a run of ORFS gives its
    /// databases and no plant. A folder with neither is refused with both names.
    #[test]
    fn a_run_from_our_folder_plants_the_def_at_the_stage_boundary() {
        let v = super::super::front_run::tests::variant("ibex.minimal", 1000, None);
        let tmp = tempfile::tempdir().unwrap();
        let (input, work) = (tmp.path().join("in"), tmp.path().join("work"));
        std::fs::create_dir_all(&input).unwrap();
        std::fs::create_dir_all(&work).unwrap();
        std::fs::write(input.join(crate::pulp::pnr::KEPT_SDC), "create_clock").unwrap();
        let sdc = work.join(crate::pulp::pnr::KEPT_SDC);
        let e = take_input(&input, &work, &sdc, &v, "cts")
            .unwrap_err()
            .to_string();
        assert!(
            e.contains("orfs/results") && e.contains("pre-cts.def"),
            "{e}"
        );
        std::fs::write(input.join("pre-cts.def"), "a").unwrap();
        std::fs::write(input.join("placed.def"), "b").unwrap();
        // Our flow built a clock tree: the DEF after it is needed too, for `cts` and `routing`.
        for from in ["cts", "routing"] {
            let e = take_input(&input, &work, &sdc, &v, from)
                .unwrap_err()
                .to_string();
            assert!(
                e.contains("post-cts.def") && e.contains("is missing"),
                "{from}: {e}"
            );
        }
        std::fs::write(input.join("post-cts.def"), "c").unwrap();
        std::fs::remove_file(input.join("pre-cts.def")).unwrap();
        let e = take_input(&input, &work, &sdc, &v, "routing")
            .unwrap_err()
            .to_string();
        assert!(e.contains("pre-cts.def") && e.contains("is missing"), "{e}");
        std::fs::write(input.join("pre-cts.def"), "a").unwrap();
        let p = take_input(&input, &work, &sdc, &v, "cts").unwrap().unwrap();
        assert_eq!(p.def, input.join("pre-cts.def"));
        assert_eq!(p.ours_tree, input.join("post-cts.def"));
        assert_eq!(p.sdc, sdc);
        assert_eq!(std::fs::read_to_string(&sdc).unwrap(), "create_clock");
        let p = take_input(&input, &work, &sdc, &v, "routing")
            .unwrap()
            .unwrap();
        assert_eq!(p.def, input.join("placed.def"));
        // A folder of ORFS: its databases are copied, nothing is planted.
        std::fs::create_dir_all(input.join("orfs/results")).unwrap();
        std::fs::write(input.join("orfs/results/3_place.odb"), "o").unwrap();
        assert!(
            take_input(&input, &work, &sdc, &v, "cts")
                .unwrap()
                .is_none()
        );
        assert!(work.join("orfs/results/3_place.odb").is_file());
    }

    /// A run from our files has its own target; a run from the databases of ORFS keeps the target
    /// of ORFS. A folder that is both is refused.
    #[test]
    fn a_run_from_our_folder_has_its_own_target() {
        assert_eq!(
            crate::pulp::pnr::target_from_ours(Kit::SKY130),
            format!("orfs-from-sc-{}", Kit::SKY130.id())
        );
        let tmp = tempfile::tempdir().unwrap();
        let v = |id: &str| super::super::front_run::tests::variant(id, 1000, None);
        let variants = [v("ibex.minimal"), v("ibex.full")];
        let mut o = super::super::front_run::tests::options(crate::pulp::pnr::FrontMode::Off);
        o.from_dir = Some(tmp.path().to_path_buf());
        for from in ["synth", "placement"] {
            assert!(!from_ours(&o, &variants, from).unwrap(), "{from}");
        }
        for from in ["cts", "routing"] {
            assert!(from_ours(&o, &variants, from).unwrap(), "{from}");
        }
        std::fs::create_dir_all(tmp.path().join("ibex.full/orfs/results")).unwrap();
        let e = from_ours(&o, &variants, "cts").unwrap_err().to_string();
        assert!(e.contains("folders of our flow and folders of ORFS"), "{e}");
        std::fs::create_dir_all(tmp.path().join("ibex.minimal/orfs/results")).unwrap();
        assert!(!from_ours(&o, &variants, "cts").unwrap());
    }

    #[test]
    fn the_floorplan_of_the_input_run_must_have_the_utilisation_of_the_orfs_job() {
        // The table of the corpus, as our flow reads it: not the constant of the harness.
        let v = |id: &str| super::super::front_run::tests::variant(id, 1000, None);
        assert!((utilisation_of(&v("cvfpu.full")).unwrap() - 0.35).abs() < 1e-12);
        assert!((utilisation_of(&v("ibex.minimal")).unwrap() - 0.5).abs() < 1e-12);
        let dir = tempfile::tempdir().unwrap();
        let record = |utilisation: f64| {
            let mut fp = crate::pulp::pnr::FloorplanRecord::new(
                "site",
                0.6,
                &crate::pulp::kit::IoLayers::default(),
                &[],
                &[],
            );
            fp.utilisation = utilisation;
            std::fs::write(
                dir.path().join(crate::pulp::pnr::KEPT_FLOORPLAN),
                serde_json::to_string(&fp).unwrap(),
            )
            .unwrap();
        };
        record(0.5);
        check_floorplan(dir.path(), &v("ibex.minimal"), "placement").unwrap();
        let e = check_floorplan(dir.path(), &v("cvfpu.full"), "placement")
            .unwrap_err()
            .to_string();
        assert!(
            e.contains("utilisation 0.5") && e.contains("takes 0.35"),
            "{e}"
        );
        // A placement run needs the record; a run of ORFS (continued) has none.
        let empty = tempfile::tempdir().unwrap();
        let e = check_floorplan(empty.path(), &v("ibex.minimal"), "placement")
            .unwrap_err()
            .to_string();
        assert!(e.contains("floorplan.json"), "{e}");
        check_floorplan(empty.path(), &v("ibex.minimal"), "cts").unwrap();
    }

    #[test]
    fn no_repair_needs_a_run_that_ends_at_the_placement() {
        check_no_repair("synth", "placement", "a.x").unwrap();
        check_no_repair("placement", "placement", "a.x").unwrap();
        for (from, to) in [
            ("synth", "cts"),
            ("placement", "routing"),
            ("cts", "placement"),
        ] {
            let e = check_no_repair(from, to, "a.x").unwrap_err().to_string();
            assert!(
                e.contains("a.x") && e.contains("--to placement"),
                "{from} {to}: {e}"
            );
        }
    }

    /// A recorded row says what ran, so a recorded run restores nothing from the cache.
    #[test]
    fn a_recorded_run_does_not_use_the_stage_cache() {
        let tmp = tempfile::tempdir().unwrap();
        let pkg = crate::pulp::testpkg::write(tmp.path());
        let v = super::super::front_run::tests::variant("serial_link.default", 1000, None);
        let (ctx_kit, areas) = (
            BufferingKit {
                buffers: vec![],
                site: String::new(),
                io_layers: crate::pulp::kit::IoLayers::default(),
                wire: None,
                tap: None,
                reference: None,
                tie_cells: std::collections::BTreeMap::new(),
                place_density: 0.6,
            },
            crate::lib_cells::LibCells::default(),
        );
        let mut o = super::super::front_run::tests::options(crate::pulp::pnr::FrontMode::Off);
        let logs = tmp.path().join("logs");
        let sdc = tmp.path().join("flow.sdc");
        let cache = |o: &Options| {
            let env = OrfsEnv {
                root: tmp.path(),
                o,
                pkg: &pkg,
                logs: &logs,
                buffering: &ctx_kit,
                areas: &areas,
                ctx: None,
                macro_judges: BTreeMap::new(),
                inputs: BTreeMap::from([(v.id.clone(), VariantInputs::default())]),
                from: "synth",
            };
            job_of(&env, &v, &sdc, None, tmp.path())
                .map(|j| j.cache)
                .map_err(|e| e.to_string())
        };
        // The job needs the tools of `nix develop .#ref` only when it runs, not to be built.
        o.record = false;
        assert_eq!(
            cache(&o),
            Ok(Some(tmp.path().join(CACHE_DIR))),
            "a measurement uses the cache"
        );
        o.record = true;
        assert_eq!(cache(&o), Ok(None));
    }

    fn names(from: &str, to: &str) -> Vec<&'static str> {
        runner::select(from, to)
            .unwrap()
            .iter()
            .map(|s| s.name)
            .collect()
    }

    /// Each of our stages selects the ORFS stages of its prefix; a run from `placement` starts
    /// with the import of our netlist by `1_synth`, one from `cts` or `routing` does not.
    #[test]
    fn our_stage_names_select_the_orfs_stages() {
        let n = names("synth", "cts");
        assert_eq!(n.first().copied(), Some("1_yosys"));
        assert_eq!(n.last().copied(), Some("4_1_cts"));
        assert_eq!(n.len(), 12);
        assert_eq!(names("synth", "synth"), ["1_yosys", "1_synth"]);
        let r = names("synth", "routing");
        assert_eq!(
            r[12..],
            ["5_1_grt", "5_2_route", "5_3_fillcell", "6_finish"]
        );
        assert_eq!(names("placement", "placement"), names("synth", "placement"));
        assert_eq!(names("cts", "cts"), ["4_1_cts"]);
        assert_eq!(names("routing", "routing"), r[12..]);
    }

    /// The key of a stage is the key of the stage before it plus its own settings: a setting of
    /// the placement changes the keys from `3_*` on and not those of `1_yosys`, `1_synth` and `2_*`, the
    /// constraint text (the period) leaves the key of `1_synth`, and a second run with the same
    /// inputs has the same keys.
    #[test]
    fn the_key_of_a_stage_chains_the_key_of_the_stage_before() {
        let stages = runner::select("synth", "routing").unwrap();
        let entries = |gpl: &str, util: &str| {
            vec![
                ("DESIGN_NAME", "ibex_top".to_owned(), ""),
                ("CORE_UTILIZATION", util.to_owned(), ""),
                ("GPL_KEEP_OVERFLOW", gpl.to_owned(), ""),
                ("WORK_HOME", "/somewhere".to_owned(), ""),
            ]
        };
        let keys = |e: &[(&'static str, String, &'static str)], sdc: &str| {
            runner::stage_keys(Path::new("/orfs"), e, sdc, "base", &stages)
        };
        let k = keys(&entries("0", "50"), "period 10");
        assert_eq!(k, keys(&entries("0", "50"), "period 10"));
        assert_eq!(k.len(), stages.len());
        let distinct: std::collections::BTreeSet<_> = k.iter().collect();
        assert_eq!(distinct.len(), k.len());
        let first_of = |prefix: &str| {
            stages
                .iter()
                .position(|s| s.name.starts_with(prefix))
                .unwrap()
        };
        // A setting of stage 3 changes the keys of stage 3 and later only.
        let changed = keys(&entries("1", "50"), "period 10");
        let at = first_of("3_");
        assert_eq!(k[..at], changed[..at]);
        assert!(k[at..].iter().zip(&changed[at..]).all(|(a, b)| a != b));
        // A setting of the floorplan changes everything from `2_1_floorplan` on.
        let changed = keys(&entries("0", "60"), "period 10");
        assert_eq!(k[..2], changed[..2]);
        assert!(k[2..].iter().zip(&changed[2..]).all(|(a, b)| a != b));
        // The period leaves the key of synthesis alone.
        let changed = keys(&entries("0", "50"), "period 20");
        assert_eq!(k[..2], changed[..2]);
        assert!(k[2..].iter().zip(&changed[2..]).all(|(a, b)| a != b));
        // What the run starts from is in every key.
        let other = runner::stage_keys(
            Path::new("/orfs"),
            &entries("0", "50"),
            "period 10",
            "b2",
            &stages,
        );
        assert!(k.iter().zip(&other).all(|(a, b)| a != b));
    }

    /// The tools and the platform are in the key of every stage, so a run that starts past
    /// synthesis, whose chain starts from a database, still changes every key with the tool.
    #[test]
    fn the_tools_are_in_the_key_of_every_stage_of_a_run_that_starts_late() {
        for (from, to) in [
            ("cts", "routing"),
            ("routing", "routing"),
            ("synth", "routing"),
        ] {
            let stages = runner::select(from, to).unwrap();
            let keys = |exe: &str, platform: &str| {
                let e = vec![
                    ("OPENROAD_EXE", exe.to_owned(), ""),
                    ("PLATFORM", platform.to_owned(), ""),
                    ("NUM_CORES", "8".to_owned(), ""),
                ];
                runner::stage_keys(Path::new("/orfs"), &e, "period 10", "db", &stages)
            };
            let k = keys("/nix/store/a-openroad/bin/openroad", "sky130hd");
            let tool = keys("/nix/store/b-openroad/bin/openroad", "sky130hd");
            let platform = keys("/nix/store/a-openroad/bin/openroad", "asap7");
            for (i, s) in stages.iter().enumerate() {
                assert_ne!(k[i], tool[i], "{from}..{to}: {} keeps the old tool", s.name);
                assert_ne!(k[i], platform[i], "{from}..{to}: {}", s.name);
            }
        }
    }

    #[test]
    fn a_stage_without_an_orfs_counterpart_is_refused_by_name_and_so_is_a_backward_range() {
        let e = runner::select("elaborate", "cts").unwrap_err().to_string();
        assert!(
            e.contains("`elaborate`") && e.contains("no counterpart"),
            "{e}"
        );
        let e = runner::our_stage("elaborate").unwrap_err().to_string();
        assert!(e.contains("synth, placement, cts, routing"), "{e}");
        let e = runner::select("routing", "cts").unwrap_err().to_string();
        assert!(e.contains("--from routing is after --to cts"), "{e}");
    }

    #[test]
    fn a_variant_without_a_period_is_a_setup_error_row_not_a_run_without_period() {
        let o = super::super::front_run::tests::options(crate::pulp::pnr::FrontMode::Off);
        let mut v = super::super::front_run::tests::variant("a.x", 13000, None);
        v.period_ps.clear();
        v.period_source = None;
        let e = v.period_ps(o.kit, None).unwrap_err();
        let row = setup_error_row(&v, &e);
        assert_eq!(row.status, Status::Error);
        assert_eq!(row.failed_step.as_deref(), Some("setup"));
        assert!(
            row.first_error
                .as_deref()
                .unwrap_or("")
                .contains("a.x has no period_ps for kit sky130"),
            "{:?}",
            row.first_error
        );
        assert_eq!(row.design_id, "a.x");
    }

    #[test]
    fn the_stages_of_orfs_belong_to_the_pages_of_their_step() {
        use crate::pulp::pnr::stage_of;
        assert_eq!(stage_of("1_synth"), Some("synth"));
        assert_eq!(stage_of("2_1_floorplan"), Some("placement"));
        assert_eq!(stage_of("3_5_place_dp"), Some("placement"));
        assert_eq!(stage_of(CTS_STAGE), Some("cts"));
        assert_eq!(stage_of("6_finish"), Some("routing"));
        // The steps of our flow keep theirs.
        assert_eq!(stage_of("elaborate"), Some("elaborate"));
        assert_eq!(stage_of("constraints"), Some("elaborate"));
        assert_eq!(stage_of("lower"), Some("synth"));
        assert_eq!(stage_of("flatten"), Some("synth"));
        assert_eq!(stage_of("floorplan"), Some("placement"));
        assert_eq!(stage_of("front_grt"), Some("placement"));
    }

    #[test]
    fn the_4_1_cts_database_and_def_are_at_stable_paths_for_both_kits() {
        for (kit, platform) in [
            (crate::pulp::kit::Kit::SKY130, "sky130hd"),
            (crate::pulp::kit::Kit::ASAP7, "asap7"),
        ] {
            let j = job(kit);
            assert_eq!(
                j.results_dir().unwrap().join(CTS_ODB),
                PathBuf::from(format!("/o/results/{platform}/ibex_top/base/4_1_cts.odb"))
            );
        }
        // The DEF is in the run folder of the variant, below `front<index>` for a front run.
        let logs = Path::new("/r/out/corpus/20261117T000000Z-orfs-pnr-sky130");
        assert_eq!(
            stage_def_path(&run_folder(logs, "ibex.minimal", None)),
            logs.join("ibex.minimal/4_1_cts.def")
        );
        assert_eq!(
            stage_def_path(&run_folder(logs, "ibex.minimal", Some("front2"))),
            logs.join("ibex.minimal/front2/4_1_cts.def")
        );
        assert_eq!(STAGE_DEF, "4_1_cts.def");
    }

    /// The routing outputs come from the metrics files of the stages under the keys of our own
    /// `groute` and `droute` outputs (the names are those of the files of a real run); the length of
    /// the detailed route is um in the file and database units in our key. A metric that the
    /// file lacks, or that is not a number, is absent and a note names its key.
    #[test]
    fn the_routing_metrics_map_to_the_keys_of_our_row() {
        let grt = serde_json::json!({
            "globalroute__global_route__wirelength": 405_009,
            "globalroute__global_route__vias": 9,
        });
        let route = serde_json::json!({
            "detailedroute__route__vias": 80,
            "detailedroute__route__drc_errors": 0,
            "detailedroute__route__wirelength": 281_235,
        });
        let (o, notes) = route_outputs_of(Some(&grt), Some(&route), Some(1000.0));
        assert_eq!(o["groute"]["run_wirelength_um"], 405_009);
        // The via count of the global route is not our count: the key stays absent.
        assert!(o["groute"].get("vias").is_none(), "{o:?}");
        assert_eq!(o["droute"]["vias"], 80);
        assert_eq!(o["droute"]["violations"], 0);
        assert_eq!(o["droute"]["wire_dbu"], 281_235_000.0);
        // No key of the global route is the length without the `GCell` sides, or the overflow.
        assert!(o["groute"].get("wirelength_um").is_none(), "{o:?}");
        assert!(o["groute"].get("overflow_um").is_none(), "{o:?}");
        assert!(notes.is_empty(), "{notes:?}");
        // Every key is in the registry of the benchmark metrics.
        let reg = crate::bench_metrics::Registry::load(&crate::workspace_root()).unwrap();
        let flat = reg.flatten(&o, &[], 1).unwrap();
        for k in [
            "groute.run_wirelength_um",
            "droute.vias",
            "droute.violations",
            "droute.wire_dbu",
        ] {
            assert!(flat.contains_key(k), "{k} in {flat:?}");
        }
        // A stage that ran and lacks a number says so, naming the key; a stage that did not run
        // says nothing.
        let route = serde_json::json!({"detailedroute__route__vias": 80,
            "detailedroute__route__drc_errors": "none"});
        let (o, notes) = route_outputs_of(None, Some(&route), Some(1000.0));
        assert!(o["droute"].get("violations").is_none(), "{o:?}");
        assert!(o["droute"].get("wire_dbu").is_none(), "{o:?}");
        assert!(!o.contains_key("groute"), "{o:?}");
        assert_eq!(notes.len(), 2, "{notes:?}");
        assert!(notes[0].contains("droute.violations"), "{notes:?}");
        assert!(notes[1].contains("droute.wire_dbu"), "{notes:?}");
        // Without the unit of the DEF the length is left out with a note, never taken as um.
        let route = serde_json::json!({"detailedroute__route__wirelength": 5});
        let (o, notes) = route_outputs_of(None, Some(&route), None);
        assert!(o.is_empty(), "{o:?}");
        assert!(
            notes.iter().any(|n| n.contains("droute.wire_dbu")),
            "{notes:?}"
        );
        let (o, notes) = route_outputs_of(None, None, None);
        assert!(o.is_empty() && notes.is_empty());
    }

    /// The DEF units come from the DEF of the run.
    #[test]
    fn the_units_of_the_routed_lengths_are_those_of_the_def() {
        let tmp = tempfile::tempdir().unwrap();
        let def = tmp.path().join("a.def");
        std::fs::write(&def, "VERSION 5.8 ;\nUNITS DISTANCE MICRONS 2000 ;\n").unwrap();
        assert_eq!(def_units(&def).unwrap(), 2000.0);
        let logs = tmp.path().join("logs");
        std::fs::create_dir_all(&logs).unwrap();
        std::fs::write(
            logs.join("5_2_route.json"),
            r#"{"detailedroute__route__wirelength": 10.5}"#,
        )
        .unwrap();
        let (o, _) = route_outputs(&logs, &def);
        assert_eq!(o["droute"]["wire_dbu"], 21000.0);
        let (o, notes) = route_outputs(&logs, &tmp.path().join("none.def"));
        assert!(o.is_empty(), "{o:?}");
        assert!(notes.iter().any(|n| n.contains("unit")), "{notes:?}");
    }

    /// The clock sections of both trees are keyed in the registry, and a clock with no register
    /// clock pin has no latency or slew key.
    #[test]
    fn the_clock_sections_of_both_trees_are_registered() {
        let judged = crate::pulp::front::ClockJudged {
            clocks: vec![
                crate::pulp::front::ClockLatency {
                    name: "clk".into(),
                    sinks: 4,
                    min_ps: Some(1.0),
                    median_ps: Some(2.0),
                    max_ps: Some(3.0),
                    worst_slew_ps: Some(4.0),
                    skew_ps: Some(5.0),
                },
                crate::pulp::front::ClockLatency {
                    name: "idle".into(),
                    sinks: 0,
                    min_ps: None,
                    median_ps: None,
                    max_ps: None,
                    worst_slew_ps: None,
                    skew_ps: None,
                },
            ],
            clock_cells: std::collections::BTreeSet::new(),
        };
        let v = front_run::clock_value(&judged, &[]);
        let mut outs = BTreeMap::new();
        outs.insert(front_run::CLOCK_OUTPUT.to_owned(), v.clone());
        outs.insert(front_run::OURS_CLOCK_OUTPUT.to_owned(), v);
        let reg = crate::bench_metrics::Registry::load(&crate::workspace_root()).unwrap();
        let flat = reg.flatten(&outs, &[], 1).unwrap();
        for tree in ["clock_tree", "ours_clock_tree"] {
            for k in [
                "clocks.clk.sinks",
                "clocks.clk.latency_min_ps",
                "clocks.clk.latency_median_ps",
                "clocks.clk.latency_max_ps",
                "clocks.clk.skew_ps",
                "clocks.clk.worst_slew_ps",
                "clocks.idle.sinks",
                "worst_slew_ps",
                "buffers",
                "buffer_area_um2",
            ] {
                assert!(flat.contains_key(&format!("{tree}.{k}")), "{tree}.{k}");
            }
            assert!(
                !flat
                    .keys()
                    .any(|k| k.starts_with(&format!("{tree}.clocks.idle.l"))
                        || k == &format!("{tree}.clocks.idle.worst_slew_ps")),
                "{flat:?}"
            );
            assert_eq!(
                crate::pulp::pnr::stage_of(tree),
                Some("cts"),
                "the stage of {tree}"
            );
        }
    }

    /// A run from the files of our flow hashes the DEF and the constraint file it plants.
    #[test]
    fn the_key_of_a_planted_run_holds_its_def_and_its_constraints() {
        let tmp = tempfile::tempdir().unwrap();
        let (def, sdc, tree) = (
            tmp.path().join("pre-cts.def"),
            tmp.path().join("flow.sdc"),
            tmp.path().join("post-cts.def"),
        );
        std::fs::write(&def, "def a").unwrap();
        std::fs::write(&sdc, "sdc a").unwrap();
        std::fs::write(&tree, "tree").unwrap();
        let mut j = job(Kit::SKY130);
        j.from = "cts";
        j.plant = Some(runner::Plant {
            def: def.clone(),
            sdc: sdc.clone(),
            ours_tree: tree,
        });
        let stages = j.stages().unwrap();
        let before = j.base_key(&stages).unwrap();
        assert_eq!(before, j.base_key(&stages).unwrap());
        std::fs::write(&def, "def b").unwrap();
        let after_def = j.base_key(&stages).unwrap();
        assert_ne!(before, after_def);
        std::fs::write(&sdc, "sdc b").unwrap();
        assert_ne!(after_def, j.base_key(&stages).unwrap());
    }

    /// Our folder has one run per variant: the options that run per period are refused with it.
    #[test]
    fn a_folder_of_our_flow_takes_no_front_option() {
        let tmp = tempfile::tempdir().unwrap();
        let variants = [super::super::front_run::tests::variant(
            "ibex.minimal",
            1000,
            None,
        )];
        for mode in [
            crate::pulp::pnr::FrontMode::Front,
            crate::pulp::pnr::FrontMode::MinSearch,
            crate::pulp::pnr::FrontMode::FrontAt,
        ] {
            let mut o = super::super::front_run::tests::options(mode);
            o.from_dir = Some(tmp.path().to_path_buf());
            let e = from_ours(&o, &variants, "cts").unwrap_err().to_string();
            assert!(
                e.contains("--min-search") && e.contains("--from-dir"),
                "{e}"
            );
            // A folder of ORFS, or a run from the start, takes them as before.
            assert!(!from_ours(&o, &variants, "synth").unwrap());
        }
    }
}
