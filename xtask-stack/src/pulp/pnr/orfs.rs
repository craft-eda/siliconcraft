//! The corpus flow of ORFS from the RTL (`bench corpus pnr --flow orfs`): the pinned
//! OpenROAD-flow-scripts (`ref_pnr::FullJob`) from the same RTL and the same constraint text as
//! our flow, through floorplan, global placement, `repair_design`, detailed placement and the
//! stage `4_1_cts`, which carries its setup repair. The stage database is exported as a DEF and
//! judged by the judge of `front.rs`, so both flows are timed by one tool on one text.
//!
//! The pinned scripts give ABC no clock period: `synth_preamble.tcl` calls `abc` with `-script`
//! `abc_speed.script` and the constraint file of the driving cell and load, and that script has
//! no `{D}` term, so the synthesis of ORFS does not depend on the target period. The target
//! reaches ORFS through the constraint file, which every later stage reads. The scripts are read
//! unmodified.
//!
//! The DEF of the stage is kept at `<run folder>/4_1_cts.def` (the run folder is
//! `out/corpus/<sweep>/<variant>`, with `front<index>` or `search<target>` below it for a
//! front or a search run), for both kits.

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
use crate::ref_pnr::{CTS_ODB, CTS_STAGE, FullJob, FullRun, RtlSources};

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
    orfs: &'a Path,
    buffering: &'a BufferingKit,
    areas: &'a crate::synth_area::LibCells,
    ctx: Option<&'a FrontCtx>,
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
fn step_row(s: &crate::ref_pnr::StageRun) -> StepRow {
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
/// has no ORFS flow, and a variant that is its own sources (a `[[derived]]` row with copies of
/// sources, as `cva6.narrow`) would run the sources of its base under its name, because the job
/// reads the sources of the package.
fn orfs_variants(all: Vec<Variant>, kit: Kit) -> Result<(Vec<Variant>, Vec<Skipped>)> {
    let chips = super::chip::ChipData::builtin()?;
    let mut run = Vec::new();
    let mut skipped = Vec::new();
    for v in all {
        let reason = if chips.row(&v.id, kit).is_some() {
            Some("a chip floorplan has no ORFS flow".to_owned())
        } else if v.base.is_some() && !v.source_copies.is_empty() {
            Some(format!(
                "its design is made of source copies of its base {}, which the ORFS job does not read",
                v.base.as_deref().unwrap_or_default()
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

/// The job of ORFS for variant `v`: its RTL and the constraint file `sdc`, stopped at the stage
/// `4_1_cts`.
fn job_of(env: &OrfsEnv, v: &Variant, sdc: &Path) -> Result<FullJob> {
    job_for(
        env.root,
        env.pkg,
        env.o.kit,
        env.o.threads,
        env.o.cpu_limit_s.unwrap_or(STAGE_TIMEOUT_S),
        env.o
            .mem_cap_mib
            .map_or(STAGE_CAP_GIB, |m| m.div_ceil(1024)),
        v,
        sdc,
        CTS_STAGE,
    )
}

/// The stage of ORFS that writes the synthesised netlist.
const SYNTH_STAGE: &str = "1_synth";

/// The job of ORFS for variant `v` on sky130, stopped after its synthesis stage
/// (`bench synth-compare --reference orfs`). The inputs are those of the corpus run.
pub(crate) fn synth_job(
    root: &Path,
    pkg: &Path,
    v: &Variant,
    threads: u32,
    timeout_s: u64,
    sdc: &Path,
) -> Result<FullJob> {
    job_for(
        root,
        pkg,
        Kit::SKY130,
        threads,
        timeout_s,
        STAGE_CAP_GIB,
        v,
        sdc,
        SYNTH_STAGE,
    )
}

/// The RTL files that the job of ORFS for `v` reads: the sources of the file list and the headers
/// they include (what a cache key hashes).
pub(crate) fn rtl_files(root: &Path, pkg: &Path, v: &Variant) -> Result<Vec<PathBuf>> {
    let list = rtl_bench::variant_of(root, &v.id)?.file_list(pkg)?;
    let mut files = list.sources.clone();
    files.extend(crate::pulp::filelist::headers(&list)?);
    Ok(files)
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
    sdc: &Path,
    stop_after: &'static str,
) -> Result<FullJob> {
    kit.require_orfs_flow()?;
    let rv = rtl_bench::variant_of(root, &v.id)?;
    let list = rv.file_list(pkg)?;
    let slang_args: Vec<String> = rv
        .read_slang_args()
        .into_iter()
        .filter(|s| !ORFS_SLANG_ARGS.contains(&s.as_str()))
        .collect();
    Ok(FullJob {
        kit,
        // The top of the package: the wrapper top of a source copy (`pnr_top`) exists in the copy
        // only, and the job reads the sources of the package.
        top: rv.top.clone(),
        rtl: RtlSources {
            files: list.sources.clone(),
            include_dirs: list.include_dirs.clone(),
            defines: list.defines.clone(),
            slang_args,
        },
        sdc: sdc.to_path_buf(),
        utilisation: super::FLOORPLAN_UTILISATION,
        aspect_ratio: super::FLOORPLAN_ASPECT_RATIO,
        core_margin_um: super::FLOORPLAN_CORE_MARGIN_UM,
        threads,
        out: PathBuf::new(),
        timeout_s,
        mem_cap_gib,
        stop_after: Some(stop_after),
    })
}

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
    let res = (|| -> Result<(Option<FullRun>, Option<serde_json::Value>)> {
        std::fs::create_dir_all(&work)?;
        let text = kept_sdc_text(
            env.root,
            env.pkg,
            v,
            env.o.kit,
            env.buffering,
            period,
            env.o.front.measures(),
        )?;
        let sdc = work.join(super::KEPT_SDC);
        std::fs::write(&sdc, &text)?;
        let mut job = job_of(env, v, &sdc)?;
        let key = crate::ref_pnr::orfs_key(env.orfs, &job.config_text(env.root)?, &text);
        job.out = std::path::absolute(
            env.root
                .join("out/orfs")
                .join(&v.id)
                .join(env.o.kit.id())
                .join(&key),
        )?;
        std::fs::create_dir_all(&job.out)?;
        // The constraint text of the key is the one ORFS reads.
        let kept_sdc = job.out.join("flow.sdc");
        std::fs::write(&kept_sdc, &text)?;
        job.sdc = kept_sdc;
        let run = job.run(env.root, false)?;
        if run.failed.is_some() {
            return Ok((Some(run), None));
        }
        let def = stage_def_path(&work);
        let _ = std::fs::remove_file(&def);
        run.run
            .export(&run.openroad, &run.results.join(CTS_ODB), &def, "stage_cts")?;
        let point = match (env.ctx, period) {
            (Some(ctx), Some(p)) => {
                let mut o = front_run::judge_value(ctx, env.areas, &work, &def, &sdc, p.ps, None)?;
                // What its own logs say, beside what the judge found in the DEF.
                // A log that cannot be read leaves the two figures out; it never counts as zero.
                if let Ok(log) = std::fs::read_to_string(run.orfs_logs.join("4_1_cts.log")) {
                    o["hold_buffers_logged"] = serde_json::json!(crate::ref_pnr::sum_counts(
                        &log,
                        "Inserted",
                        "hold buffers"
                    ));
                    o["clock_buffers_logged"] = serde_json::json!(crate::ref_pnr::sum_counts(
                        &log,
                        "Created",
                        "clock buffers"
                    ));
                }
                Some(o)
            }
            _ => None,
        };
        Ok((Some(run), point))
    })();
    match res {
        Ok((run, point)) => {
            if let Some(run) = &run {
                let steps: Vec<StepRow> = run.stages.iter().map(step_row).collect();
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
            if let Some(p) = point {
                row.outputs.insert("front".to_owned(), p);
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
    let (variants, more) = orfs_variants(variants, o.kit)?;
    skipped.extend(more);
    crate::pulp::select::refuse_named(&o.variants, &skipped)?;
    let out_dir = crate::pulp::results::output_dir_of(root, o.dry, o.record)?;
    for s in &skipped {
        println!("skip {}: {}", s.design_id, s.reason);
    }
    let orfs = std::env::var_os("SC_ORFS")
        .map(PathBuf::from)
        .context("SC_ORFS is not set (run inside `nix develop .#ref`)")?;
    crate::reference::binary("Yosys", "SC_YOSYS", "bin/yosys")?;
    let (commit, dirty) = source_state(|args| git(root, args));
    let sc = crate::ref_designs::sc_binary(root)?;
    let kit = crate::pulp::kit::prepare(root, o.kit, &sc)?;
    let areas = crate::synth_area::liberty_files_cells(&kit.libertys)?;
    // A plain run is judged too: its stage DEF and its point at the period of the manifest.
    let ctx = front_run::context(o.kit, &kit.libertys)?;
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let target_id = super::target_for(Flow::Orfs, o.kit, o.front);
    let sweep_id = format!("{}-{target_id}", utc_stamp(secs));
    let logs = root.join(crate::pulp::set::LOGS_DIR).join(&sweep_id);
    std::fs::create_dir_all(&logs)?;
    let env = OrfsEnv {
        root,
        o,
        pkg: &pkg,
        logs: &logs,
        orfs: &orfs,
        buffering: &kit.buffering,
        areas: &areas,
        ctx: Some(&ctx),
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
        tool_version: format!("ORFS {}", crate::ref_pnr::orfs_version(root)),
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
        print!("{}", front_run::front_at_report(&sweep.rows, false));
    }
    front_run::finish_searches(root, o, &searches, &commit)?;
    Ok(logs)
}

#[cfg(test)]
mod tests {
    use super::*;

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
            &sdc,
            SYNTH_STAGE,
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
            wire: Some(crate::place_eval::WireRc::default()),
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
    fn orfs_does_not_run_a_chip_floorplan_or_a_design_made_of_source_copies() {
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
        let (run, skipped) = orfs_variants(all, Kit::SKY130).unwrap();
        let run: Vec<&str> = run.iter().map(|v| v.id.as_str()).collect();
        // `cva6.default` keeps the top of its manifest with the sources of the package.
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
        assert!(why("cva6.narrow").contains("source copies of its base cva6.default"));
    }

    fn job(kit: crate::pulp::kit::Kit, stop: Option<&'static str>) -> FullJob {
        FullJob {
            kit,
            top: "ibex_top".into(),
            rtl: RtlSources {
                files: vec![],
                include_dirs: vec![],
                defines: vec![],
                slang_args: vec![],
            },
            sdc: PathBuf::from("/x/flow.sdc"),
            utilisation: 0.5,
            aspect_ratio: 1.0,
            core_margin_um: 5.0,
            threads: 1,
            out: PathBuf::from("/o"),
            timeout_s: 1,
            mem_cap_gib: 1,
            stop_after: stop,
        }
    }

    #[test]
    fn stop_after_cts_ends_the_stage_list_at_4_1_cts() {
        let j = job(crate::pulp::kit::Kit::SKY130, Some(CTS_STAGE));
        let names: Vec<&str> = j.stages().iter().map(|s| s.name).collect();
        assert_eq!(names.last().copied(), Some("4_1_cts"));
        assert!(names.contains(&"3_5_place_dp"));
        assert!(!names.contains(&"5_1_grt"));
        assert_eq!(names.len(), 11);
        // Without a stop every stage runs.
        let all = job(crate::pulp::kit::Kit::SKY130, None);
        assert_eq!(all.stages().last().map(|s| s.name), Some("6_finish"));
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
            let j = job(kit, Some(CTS_STAGE));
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
}
