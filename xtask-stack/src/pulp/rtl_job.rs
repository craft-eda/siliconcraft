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
/// no black boxes; the adapter defines every module of that source once
/// ([`rtl_bench::Replace::check_modules`]). The library of the I/O cells the adapter
/// instantiates is loaded with the views; the cells of the standard cell library need none.
///
/// The kit view of the package (`[[variant.kits]]`, [`rtl_bench::Variant::kit_file_list`]) swaps
/// its files in the same list, before the overlay copies, with the same swap as `[[replace]]`;
/// the library cells it names are bound as black boxes by the same code as the cells of an
/// adapter (`bind_cells`).
pub(crate) fn rtl_bench_job(
    root: &Path,
    pkg: &Path,
    id: &str,
    with_slang_args: bool,
    runner: &dyn Fn() -> Result<Runner>,
    kit: Kit,
    stubs: bool,
) -> Result<(Job, Macros)> {
    let manifest = crate::pulp::set::MANIFEST;
    let m = rtl_bench::Manifest::parse(&read(&root.join(manifest))?)?;
    let v = m
        .variant
        .iter()
        .find(|v| v.id == id)
        .with_context(|| format!("{id} is not in {manifest}"))?;
    let (mut list, kit_cells) = v.kit_file_list(pkg, kit.technology())?;
    let replaced = v.replacements_for(kit.technology());
    let corpus = root.join(filelist::CORPUS_DIR);
    let sources: Vec<filelist::Replace> = replaced
        .iter()
        .map(|r| r.source_of(&v.id))
        .chain(v.source_copy_replaces())
        .collect();
    for r in &replaced {
        r.check_modules(&v.id, &v.defines, pkg, &corpus)?;
    }
    filelist::replace_sources_of(rtl_bench::OVERLAY, &mut list, &sources, pkg, &corpus, &v.id)?;
    let mut job = filelist::job_of("RTL_BENCH", pkg, &list, &v.top)?;
    if !sources.is_empty() {
        job.roots.push(format!("CORPUS={}", corpus.display()));
    }
    set_options(&mut job, v, with_slang_args)?;
    log_sources(id, &job);
    // A variant whose memory macros have views of the sram generator (`macros.toml`) takes
    // those from the caller; it has no stub rows.
    let data = rtl_macros::RtlMacroData::builtin()?;
    let dir = root.join(crate::pulp::set::LOGS_DIR).join("views").join(id);
    // The libraries of the kit cells that the standard cell library does not have.
    let cell_libs = kit_cell_libraries(&data, kit, &kit_cells, &dir)?;
    for r in &replaced {
        r.check_also(&v.id, pkg)?;
    }
    if !stubs {
        let mut black_boxes = Vec::new();
        bind_cells(&mut black_boxes, &kit_cells);
        let mut sclibs = cell_libs;
        sclibs.extend(adapter_cells(
            &data,
            kit,
            &replaced,
            &dir,
            &mut black_boxes,
        )?);
        return Ok((
            job,
            Macros {
                sclibs,
                black_boxes,
                read_only: false,
            },
        ));
    }
    let skip: Vec<&str> = replaced
        .iter()
        .flat_map(|r| r.modules.iter().map(String::as_str))
        .collect();
    let mut views = data.views(runner, v, &job, Kit::SKY130, &dir, &skip)?;
    eprintln!("{} macro views in {}", views.sclibs.len(), dir.display());
    for line in &views.summaries {
        eprintln!("  {line}");
    }
    bind_cells(&mut views.black_boxes, &kit_cells);
    views.sclibs.extend(cell_libs);
    let libs = adapter_cells(&data, kit, &replaced, &dir, &mut views.black_boxes)?;
    views.sclibs.extend(libs);
    let macros = Macros {
        sclibs: views.sclibs,
        black_boxes: views.black_boxes,
        read_only: false,
    };
    Ok((job, macros))
}

/// The cells that the adapters of `replaced` instantiate, each bound as a black box in
/// `black_boxes`, and the libraries of the I/O cells among them (built from the files of the row,
/// one library each). The cells of the standard cell library of the kit need no library.
fn adapter_cells(
    data: &rtl_macros::RtlMacroData,
    kit: Kit,
    replaced: &[&rtl_bench::Replace],
    dir: &Path,
    black_boxes: &mut Vec<serde_json::Value>,
) -> Result<Vec<std::path::PathBuf>> {
    let mut libs = Vec::new();
    for r in replaced {
        bind_cells(black_boxes, &r.cells);
        if r.liberty.is_none() {
            eprintln!(
                "  {}: the adapter {} with cells of the standard cell library",
                r.modules.join(", "),
                r.adapter
            );
            continue;
        }
        let lib = rtl_macros::io_library(data, kit, r, dir)?;
        eprintln!(
            "  {}: the adapter {} with the library {}",
            r.modules.join(", "),
            r.adapter,
            lib.display()
        );
        libs.push(lib);
    }
    Ok(libs)
}

/// The libraries of the cells of `cells` that a row of `[[io_library]]` of the overlay defines
/// (the pad cells of the I/O cell package), each built once into `dir`.
fn kit_cell_libraries(
    data: &rtl_macros::RtlMacroData,
    kit: Kit,
    cells: &[String],
    dir: &Path,
) -> Result<Vec<std::path::PathBuf>> {
    let overlay = rtl_bench::Overlay::builtin()?;
    let mut out = Vec::new();
    for l in overlay
        .io_library
        .iter()
        .filter(|l| l.kit == kit.technology() && l.cells.iter().any(|c| cells.contains(c)))
    {
        let lib = rtl_macros::io_library_of(data, kit, &l.cells[0], &l.liberty, &l.lef, dir)?;
        eprintln!(
            "  {}: the I/O library {}",
            l.cells.join(", "),
            lib.display()
        );
        out.push(lib);
    }
    Ok(out)
}

/// Binds each module of `cells` (declared without a body) to the library cell of the same name:
/// a black box each, with the pins of the cell.
pub(crate) fn bind_cells(black_boxes: &mut Vec<serde_json::Value>, cells: &[String]) {
    for cell in cells {
        black_boxes.push(serde_json::json!({
            "module": cell,
            "parameters": Vec::<String>::new(),
            "ignore": Vec::<String>::new(),
            "cell": cell,
        }));
    }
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
            craft_api::knob::KnobValue::Str(v.language.clone()),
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

#[cfg(test)]
mod tests {
    use super::*;

    /// The job of `id` on `kit` without macro stubs, from the package of the environment; `None`
    /// without it.
    fn job_of_variant(id: &str, kit: Kit) -> Option<(Job, Macros)> {
        let pkg = std::env::var_os("SC_RTL_BENCH")?;
        let root = crate::xtask_dir().join("..");
        let run = || anyhow::bail!("the runner is for the macro stubs");
        Some(rtl_bench_job(&root, Path::new(&pkg), id, false, &run, kit, false).unwrap())
    }

    #[test]
    fn a_clock_cell_adapter_is_read_in_place_of_its_source_and_its_cells_are_black_boxes() {
        for (kit, cell) in [
            (Kit::SKY130, "sky130_fd_sc_hd__sdlclkp_1"),
            (Kit::ASAP7, "ICGx1_ASAP7_75t_R"),
        ] {
            let Some((job, macros)) = job_of_variant("cv32e40p.default", kit) else {
                eprintln!("skipped: SC_RTL_BENCH is not set (nix develop .#synth)");
                return;
            };
            let tech = kit.technology();
            let adapter = format!("adapters/{tech}/cv32e40p_sim_clock_gate.sv");
            let name = |p: &std::path::PathBuf| p.to_string_lossy().into_owned();
            // The adapter is read, the upstream source is not, once each.
            let adapters = job.sources.iter().filter(|p| name(p).ends_with(&adapter));
            assert_eq!(adapters.count(), 1, "{tech}");
            assert!(
                !job.sources
                    .iter()
                    .any(|p| name(p).ends_with("bhv/cv32e40p_sim_clock_gate.sv")),
                "{tech}"
            );
            // The cell is a black box bound to the library cell of the same name; the standard
            // cell library has it, so no library is built.
            let boxes: Vec<_> = macros
                .black_boxes
                .iter()
                .map(|b| (b["module"].as_str().unwrap(), b["cell"].as_str().unwrap()))
                .collect();
            assert_eq!(boxes, [(cell, cell)], "{tech}");
            assert!(macros.sclibs.is_empty(), "{tech}");
        }
    }

    #[test]
    fn the_cells_of_a_variant_are_those_of_its_kit_only() {
        // The variant has rows for both kits; only the rows of the kit of the run are applied.
        let Some((_, macros)) = job_of_variant("spi_host.default", Kit::SKY130) else {
            eprintln!("skipped: SC_RTL_BENCH is not set (nix develop .#synth)");
            return;
        };
        let cells: Vec<&str> = macros
            .black_boxes
            .iter()
            .map(|b| b["module"].as_str().unwrap())
            .collect();
        assert!(cells.contains(&"sky130_fd_sc_hd__mux2_1"), "{cells:?}");
        assert!(
            !cells.iter().any(|c| c.ends_with("_ASAP7_75t_R")),
            "{cells:?}"
        );
    }
}
