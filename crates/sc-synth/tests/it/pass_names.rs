//! The registered passes against the table of pass names (`craft_pass::names`): the id is in the
//! table and the Rust type is the `UpperCamelCase` form of the id.

use craft_pass::names::{banned_spelling, camel, is_pass_name, is_snake};
use sc_synth::{
    Canonicalize, ClockGating, Dce, DissolveAdders, ExpandArrayGet, ExpandMul, ExpandShiftx,
    ExpandXor, FfExtract, Gvn, InsertTies, LegalizeBooth, LogicCommand, Lower, MarkArrayReads,
    MemoryMap, MemoryShare, Predecode, RefineUndef, ResourceShare, Scan, Scorr, SeqConstprop, Sroa,
    Techmap, WidthReduce,
};

/// The id of a pass and the last segment of the name of its type.
fn row<T>(id: &'static str) -> (&'static str, String) {
    let full = std::any::type_name::<T>();
    let bare = full.split('<').next().unwrap_or(full);
    (id, bare.rsplit("::").next().unwrap_or(bare).to_owned())
}

fn registered() -> Vec<(&'static str, String)> {
    vec![
        row::<MarkArrayReads>(MarkArrayReads::META.name),
        row::<FfExtract>(FfExtract::META.name),
        row::<WidthReduce>(WidthReduce::META.name),
        row::<Gvn>(Gvn::META.name),
        row::<Canonicalize>(Canonicalize::META.name),
        row::<ResourceShare>(ResourceShare::META.name),
        row::<MemoryShare>(MemoryShare::META.name),
        row::<MemoryMap>(MemoryMap::META.name),
        row::<Sroa>(Sroa::META.name),
        row::<ExpandArrayGet>(ExpandArrayGet::META.name),
        row::<ExpandShiftx>(ExpandShiftx::META.name),
        row::<Predecode>(Predecode::META.name),
        row::<ExpandMul>(ExpandMul::META.name),
        row::<LegalizeBooth>(LegalizeBooth::META.name),
        row::<RefineUndef>(RefineUndef::META.name),
        row::<Lower<'static>>(Lower::META.name),
        row::<SeqConstprop>(SeqConstprop::META.name),
        row::<Scorr>(Scorr::META.name),
        row::<Dce>(Dce::META.name),
        row::<DissolveAdders>(DissolveAdders::META.name),
        row::<ExpandXor>(ExpandXor::META.name),
        row::<ClockGating<'static>>(ClockGating::META.name),
        row::<Techmap<'static>>(Techmap::META.name),
        row::<Scan>(Scan::META.name),
        row::<InsertTies>(InsertTies::META.name),
    ]
}

#[test]
fn every_registered_pass_is_in_the_table_in_us_snake_case() {
    for (id, _) in registered() {
        assert!(is_pass_name(id), "`{id}` is not in the table of pass names");
        assert!(is_snake(id), "`{id}` is not lower snake case");
        assert_eq!(banned_spelling(id), None, "`{id}` is not US spelling");
    }
}

#[test]
fn the_type_of_a_pass_is_the_camel_form_of_its_id() {
    for (id, ty) in registered() {
        assert_eq!(ty, camel(id), "the type of pass `{id}`");
    }
}

#[test]
fn the_ids_of_the_passes_are_the_expected_ones() {
    let ids: Vec<&str> = registered().into_iter().map(|(id, _)| id).collect();
    assert_eq!(
        ids,
        [
            "mark_array_reads",
            "ff_extract",
            "width_reduce",
            "gvn",
            "canonicalize",
            "resource_share",
            "memory_share",
            "memory_map",
            "sroa",
            "expand_array_get",
            "expand_shiftx",
            "predecode",
            "expand_mul",
            "legalize_booth",
            "refine_undef",
            "lower",
            "seq_constprop",
            "scorr",
            "dce",
            "dissolve_adders",
            "expand_xor",
            "clock_gating",
            "techmap",
            "scan",
            "insert_ties"
        ]
    );
}

/// Every case file under `tests/passes`, as `(folder, path)`.
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "test code: a missing folder is a failed test"
)]
fn case_files() -> Vec<(String, std::path::PathBuf)> {
    let manifest =
        std::env::var("CARGO_MANIFEST_DIR").expect("run the tests with cargo test or nextest");
    let root = std::path::Path::new(&manifest).join("tests/passes");
    let mut out = Vec::new();
    for dir in std::fs::read_dir(&root).unwrap() {
        let dir = dir.unwrap().path();
        if !dir.is_dir() {
            continue;
        }
        let folder = dir.file_name().unwrap().to_string_lossy().into_owned();
        for f in std::fs::read_dir(&dir).unwrap() {
            out.push((folder.clone(), f.unwrap().path()));
        }
    }
    out.sort();
    out
}

/// The pass ids of a pipeline text such as `word(canonicalize{decoders=false}, width_reduce)`: the
/// words that are neither an anchor (`word`, `bit`), a nest (`modules`) nor inside an option block.
fn pass_ids(pipeline: &str) -> Vec<String> {
    // `block=<module>` words follow the pipeline.
    let pipeline = pipeline.split(" block=").next().unwrap_or(pipeline);
    let mut depth = 0u32;
    let mut text = String::new();
    for c in pipeline.chars() {
        match c {
            '{' => depth += 1,
            '}' => depth = depth.saturating_sub(1),
            c if depth == 0 => text.push(c),
            _ => {}
        }
    }
    text.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .filter(|w| !w.is_empty() && !["word", "bit", "netlist", "modules"].contains(w))
        .map(str::to_owned)
        .collect()
}

#[test]
fn every_folder_under_tests_passes_is_a_registered_pass() {
    let mut folders: Vec<String> = case_files().into_iter().map(|(f, _)| f).collect();
    folders.dedup();
    assert!(folders.len() > 2, "{folders:?}");
    for f in folders {
        // `pipeline` holds the cases of the pipeline text itself, not of one pass.
        assert!(
            f == "pipeline" || is_pass_name(&f),
            "the folder `tests/passes/{f}` is not a pass id of the table"
        );
    }
}

#[test]
fn every_pass_in_a_run_line_is_a_registered_pass() {
    let mut seen = 0;
    for (_, path) in case_files() {
        let text = std::fs::read_to_string(&path).unwrap();
        let Some(run) = text
            .lines()
            .find_map(|l| l.strip_prefix("# RUN:"))
            .map(str::trim)
        else {
            continue;
        };
        for id in pass_ids(run) {
            seen += 1;
            assert!(
                is_pass_name(&id),
                "`{id}` in the RUN line of {} is not a pass id of the table",
                path.display()
            );
        }
    }
    assert!(seen > 50, "only {seen} pass ids in RUN lines");
}

#[test]
fn the_pass_ids_of_a_pipeline_text_skip_anchors_and_options() {
    assert_eq!(
        pass_ids("word(canonicalize{decoders=false}, width_reduce)"),
        ["canonicalize", "width_reduce"]
    );
    assert_eq!(pass_ids("modules(narrow)"), ["narrow"]);
    assert_eq!(pass_ids("bit(dce)"), ["dce"]);
}

/// The one type `LogicCommand` runs under the id of each command of the script: each id is in the
/// table.
#[test]
fn the_commands_of_the_script_are_in_the_table() {
    let ids: Vec<&str> = LogicCommand::METAS.iter().map(|m| m.name).collect();
    assert_eq!(
        ids,
        [
            "balance", "rewrite", "refactor", "resub", "fraig", "dc2", "fx"
        ]
    );
    for id in ids {
        assert!(is_pass_name(id), "`{id}` is not in the table of pass names");
    }
}
