//! The job of an rtl-bench variant: its sources, knobs and macro views for the frontend.

use std::path::Path;

use anyhow::{Context, Result};

use super::filelist;
use super::host::read;
use super::kit::Kit;
use super::rtl_bench;
use super::rtl_macros;
use crate::corpus::{Job, Macros, Runner};

/// The job of an rtl-bench variant: the file list as the package gives it, one compilation
/// unit when `single_unit` is set (else one per file, as slang reads files by default), and the
/// `slang_flags` and `frontend_flags` of the package as knobs.
///
/// The modules that `kit` builds from an adapter (`[[replace]]` of the overlay) are read from the
/// adapter in place of their upstream source, which must still have the hash of the row, and are
/// no black boxes; the library of the I/O cells the adapter instantiates is loaded with the
/// views.
pub(crate) fn rtl_bench_job(
    root: &Path,
    id: &str,
    with_slang_args: bool,
    runner: &Runner,
    kit: Kit,
    stubs: bool,
) -> Result<(Job, Macros)> {
    let pkg = crate::pulp::set::package()?;
    let manifest = crate::pulp::set::MANIFEST;
    let m = rtl_bench::Manifest::parse(&read(&root.join(manifest))?)?;
    let v = m
        .variant
        .iter()
        .find(|v| v.id == id)
        .with_context(|| format!("{id} is not in {manifest}"))?;
    let mut list = v.file_list(&pkg)?;
    let replaced = v.replacements_for(kit.technology());
    let corpus = root.join(filelist::CORPUS_DIR);
    let sources: Vec<filelist::Replace> = replaced
        .iter()
        .map(|r| r.source_of(&v.id))
        .chain(v.source_copy_replaces())
        .collect();
    filelist::replace_sources_of(
        rtl_bench::OVERLAY,
        &mut list,
        &sources,
        &pkg,
        &corpus,
        &v.id,
    )?;
    let mut job = filelist::job_of("RTL_BENCH", &pkg, &list, &v.top)?;
    if !sources.is_empty() {
        job.roots.push(format!("CORPUS={}", corpus.display()));
    }
    set_options(&mut job, v, with_slang_args)?;
    log_sources(id, &job);
    // A variant whose memory macros have views of the sram generator (`pulp-macros.toml`) takes
    // those from the caller; it has no stub rows.
    if !stubs {
        return Ok((
            job,
            Macros {
                sclibs: Vec::new(),
                black_boxes: Vec::new(),
                read_only: false,
            },
        ));
    }
    let data = rtl_macros::RtlMacroData::builtin()?;
    data.check_against(&m)?;
    let dir = root
        .join(crate::pulp::set::logs_dir())
        .join("views")
        .join(id);
    for r in &replaced {
        r.check_also(&v.id, &pkg)?;
    }
    let skip: Vec<&str> = replaced.iter().map(|r| r.module.as_str()).collect();
    let mut views = data.views(runner, v, &job, Kit::Sky130, &dir, &skip)?;
    eprintln!("{} macro views in {}", views.sclibs.len(), dir.display());
    for line in &views.summaries {
        eprintln!("  {line}");
    }
    for r in &replaced {
        for cell in &r.cells {
            views.black_boxes.push(serde_json::json!({
                "module": cell,
                "parameters": Vec::<String>::new(),
                "ignore": Vec::<String>::new(),
                "cell": cell,
            }));
        }
        let lib = rtl_macros::io_library(&data, kit, r, &dir)?;
        eprintln!(
            "  {}: the adapter {} with the library {}",
            r.module,
            r.adapter,
            lib.display()
        );
        views.sclibs.push(lib);
    }
    let macros = Macros {
        sclibs: views.sclibs,
        black_boxes: views.black_boxes,
        read_only: false,
    };
    Ok((job, macros))
}

/// The language, unit, parameters and knobs of the job of variant `v`.
fn set_options(job: &mut Job, v: &rtl_bench::Variant, with_slang_args: bool) -> Result<()> {
    job.vhdl_library.clone_from(&v.vhdl_library);
    let is_vhdl = v.language.starts_with("vhdl-");
    if is_vhdl {
        job.unit.clear();
    } else {
        (if v.single_unit { "single" } else { "per_file" }).clone_into(&mut job.unit);
    }
    job.parameters = v
        .parameters
        .iter()
        .map(|(k, val)| format!("{k}={val}"))
        .collect();
    if is_vhdl {
        job.knobs.push((
            "frontend.vhdl_std".to_owned(),
            sc_api::knob::KnobValue::Str(v.language.clone()),
        ));
        eprintln!(
            "VHDL standard: {}, library: {}",
            v.language,
            v.vhdl_library.as_deref().unwrap_or("work")
        );
    } else if with_slang_args {
        job.knobs = v.knobs()?;
        eprintln!("Slang options of the variant, as knobs:");
        for (name, value) in &job.knobs {
            eprintln!("  knob {name} = {value:?}");
        }
    } else {
        eprintln!("Slang options: none (--no-slang-options)");
    }
    if !is_vhdl {
        eprintln!("compilation unit: {}", job.unit);
    }
    Ok(())
}

fn log_sources(id: &str, job: &Job) {
    eprintln!(
        "{id}: {} sources, {} headers, {} include dirs, {} defines",
        job.sources.len(),
        job.headers.len(),
        job.include_dirs.len(),
        job.defines.len(),
    );
}
