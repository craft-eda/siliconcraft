//! The check of #1703: every registered pass has IR-text cases that run, and fault hooks that
//! cases name.
//!
//! The rule is in `AGENTS.md` ("Passes are tested through the pass infrastructure") and the page
//! "Writing pass tests". The check reads the workspace in sorted order, with no network:
//!
//! - the registered passes are the `PassMeta` of the typed lists: the default pipelines of the
//!   commands (`sc_cmd_synth::PIPELINES`) and the lists of the hosts (`WORD_PASSES`,
//!   `BIT_PASSES`, `NETLIST_PASSES`, `TECHMAP_PASSES` of `sc_synth::host`, `NETLIST_PASSES` of
//!   `sc_cmd_synth::host`), which hold the passes of no pipeline too (`strash`);
//! - a case counts for a pass only when it runs: it is a file of a type that the harness of its
//!   crate runs ([`HARNESSES`]) and its `RUN:` pipeline names the pass;
//! - the fault hooks of a pass are the variants of its fault enums (read from the source, so a
//!   new variant is seen without an edit; each row of [`FAULT_ENUMS`] must read its file and give
//!   a variant) and the rules of `narrow` and of the facts it reads, named `<group>.<variant in
//!   snake case>`, the form of a `MUTATE:` line;
//! - a hook is reachable when `Mutation::all()` or `sc_opt::hooks::MUTATION_NAMES` holds its name;
//! - a fault enum that the table does not know is an error, so a new hook cannot hide.
//!
//! A pass fails the check when it has no case that runs, when it has no fault hook, when a hook
//! of it is named by no `MUTATE:` line of a case that runs, or when a hook is unreachable.
//! [`GAPS`] is the list of what fails today, as data. It only shrinks: an entry that no longer
//! matches a failure is itself a failure, so the list cannot go stale.

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use craft_pass::PassMeta;
use craft_word::{FactRule, NarrowRule};
use sc_cmd_synth::PIPELINES;
use sc_synth::host::{BIT_PASSES, Mutation, NETLIST_PASSES, TECHMAP_PASSES, WORD_PASSES};

/// One gap of the current tree. Each is a failure of the check that is known and not yet fixed.
/// The order of the variants is the order of [`GAPS`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Gap {
    /// The pass has no case that runs.
    NoCases(&'static str),
    /// The pass has no fault hook, so no `MUTATE:` line can show that its cases can fail.
    NoHooks(&'static str),
    /// A fault hook (by its `MUTATE:` name) that no case that runs names.
    Unnamed(&'static str),
    /// A fault hook (by its `MUTATE:` name) that `Mutation::all()` has no mutation of.
    Unreachable(&'static str),
}

/// The known gaps, in the order of `Gap`. The slices 3 to 6 of #1703 take entries out; the list
/// only shrinks.
const GAPS: &[Gap] = &[
    Gap::NoCases("scorr"),
    Gap::NoCases("seq_constprop"),
    // Bit IR passes (slice 3): scorr, seq_constprop.
    // Netlist passes (slice 4): scan, and the two hooks of the lowering.
    Gap::NoHooks("scan"),
    Gap::NoHooks("scorr"),
    Gap::NoHooks("seq_constprop"),
];

/// The crates that have case files, and the types of file their harness runs. A file of another
/// type under `tests/passes/` of the crate is never run, so it is no case.
const HARNESSES: &[(&str, &[&str])] = &[
    ("sc-synth", &["sw", "sb", "sn"]),
    ("sc-opt", &["sw", "sb", "sn"]),
    ("sc-cmd-synth", &["sn"]),
    ("sc-cmd-timing", &["sn"]),
];

/// A fault enum of a pass: its name, the file that declares it, the group of the `MUTATE:` name,
/// the prefix of a variant in that name and the pass.
struct FaultEnum {
    name: &'static str,
    file: &'static str,
    group: &'static str,
    prefix: &'static str,
    pass: &'static str,
}

const FAULT_ENUMS: &[FaultEnum] = &[
    FaultEnum {
        name: "PinFault",
        file: "crates/sc-synth/src/inline.rs",
        group: "inline",
        prefix: "",
        pass: "inline",
    },
    FaultEnum {
        name: "FactFault",
        file: "crates/sc-synth/src/port_constants.rs",
        group: "port_constants",
        prefix: "",
        pass: "port_constants",
    },
    FaultEnum {
        name: "EditFault",
        file: "crates/sc-opt/src/hooks.rs",
        group: "repair_design",
        prefix: "",
        pass: "repair_design",
    },
    FaultEnum {
        name: "DrvFault",
        file: "crates/sc-opt/src/hooks.rs",
        group: "drv",
        prefix: "",
        pass: "repair_design",
    },
    FaultEnum {
        name: "EngineFault",
        file: "crates/sc-opt/src/hooks.rs",
        group: "engine",
        prefix: "",
        pass: "repair_setup",
    },
    FaultEnum {
        name: "RemapFault",
        file: "crates/sc-opt/src/hooks.rs",
        group: "remap",
        prefix: "",
        pass: "remap_timing",
    },
    FaultEnum {
        name: "RestructureFault",
        file: "crates/sc-opt/src/hooks.rs",
        group: "restructure",
        prefix: "",
        pass: "restructure_timing",
    },
    FaultEnum {
        name: "RecoverFault",
        file: "crates/sc-opt/src/hooks.rs",
        group: "recover",
        prefix: "",
        pass: "recover_area",
    },
    FaultEnum {
        name: "RecoverBuffersFault",
        file: "crates/sc-opt/src/hooks.rs",
        group: "recover_buffers",
        prefix: "",
        pass: "recover_buffers",
    },
    FaultEnum {
        name: "SizeFault",
        file: "crates/sc-opt/src/hooks.rs",
        group: "size",
        prefix: "",
        pass: "size_setup",
    },
    FaultEnum {
        name: "BandFault",
        file: "crates/sc-opt/src/hooks.rs",
        group: "band",
        prefix: "",
        pass: "size_band",
    },
    FaultEnum {
        name: "JointFault",
        file: "crates/sc-opt/src/hooks.rs",
        group: "joint",
        prefix: "",
        pass: "size_joint",
    },
    FaultEnum {
        name: "TreesFault",
        file: "crates/sc-opt/src/hooks.rs",
        group: "trees",
        prefix: "",
        pass: "buffer_trees",
    },
    FaultEnum {
        name: "RemapUnitFault",
        file: "crates/sc-opt/src/hooks.rs",
        group: "remap",
        prefix: "unit_",
        pass: "remap_timing",
    },
    FaultEnum {
        name: "DatapathFault",
        file: "crates/sc-opt/src/hooks.rs",
        group: "datapath",
        prefix: "",
        pass: "datapath",
    },
    FaultEnum {
        name: "TreeFault",
        file: "crates/sc-opt/src/hooks.rs",
        group: "tree_arrival",
        prefix: "",
        pass: "tree_arrival",
    },
    FaultEnum {
        name: "LateCofactorFault",
        file: "crates/sc-opt/src/hooks.rs",
        group: "late_cofactor",
        prefix: "",
        pass: "late_cofactor",
    },
    FaultEnum {
        name: "RelaxFault",
        file: "crates/sc-opt/src/hooks.rs",
        group: "relax_area",
        prefix: "",
        pass: "relax_area",
    },
    FaultEnum {
        name: "LogicalFault",
        file: "crates/sc-opt/src/hooks.rs",
        group: "logical",
        prefix: "",
        pass: "logical_trees",
    },
    FaultEnum {
        name: "TrialFault",
        file: "crates/sc-opt/src/hooks.rs",
        group: "trial",
        prefix: "",
        pass: "buffer_trial",
    },
    FaultEnum {
        name: "RemoveFault",
        file: "crates/sc-opt/src/hooks.rs",
        group: "remove",
        prefix: "",
        pass: "remove_buffers",
    },
    FaultEnum {
        name: "RebufferFault",
        file: "crates/sc-opt/src/hooks.rs",
        group: "rebuffer",
        prefix: "",
        pass: "rebuffer",
    },
    FaultEnum {
        name: "HoldFault",
        file: "crates/sc-opt/src/hooks.rs",
        group: "hold",
        prefix: "",
        pass: "repair_hold",
    },
    FaultEnum {
        name: "ControlFault",
        file: "crates/sc-synth/src/ff_extract.rs",
        group: "ff_extract",
        prefix: "",
        pass: "ff_extract",
    },
    FaultEnum {
        name: "CastFault",
        file: "crates/sc-synth/src/lower/casts.rs",
        group: "lower",
        prefix: "",
        pass: "lower",
    },
    FaultEnum {
        name: "DceFault",
        file: "crates/sc-synth/src/dce.rs",
        group: "dce",
        prefix: "",
        pass: "dce",
    },
    FaultEnum {
        name: "DffFault",
        file: "crates/sc-synth/src/legalize_dff/mod.rs",
        group: "legalize_dff",
        prefix: "",
        pass: "legalize_dff",
    },
    FaultEnum {
        name: "ClockGateFault",
        file: "crates/sc-synth/src/clock_gating/mod.rs",
        group: "clock_gating",
        prefix: "",
        pass: "clock_gating",
    },
    FaultEnum {
        name: "TieFault",
        file: "crates/sc-synth/src/insert_ties.rs",
        group: "insert_ties",
        prefix: "",
        pass: "insert_ties",
    },
    FaultEnum {
        name: "UniquifyFault",
        file: "crates/sc-synth/src/uniquify.rs",
        group: "uniquify",
        prefix: "",
        pass: "uniquify",
    },
    FaultEnum {
        name: "StrashFault",
        file: "crates/sc-synth/src/strash.rs",
        group: "strash",
        prefix: "",
        pass: "strash",
    },
    FaultEnum {
        name: "TechmapFault",
        file: "crates/sc-synth/src/techmap.rs",
        group: "techmap",
        prefix: "",
        pass: "techmap",
    },
    FaultEnum {
        name: "ExpandXorFault",
        file: "crates/sc-synth/src/expand_xor.rs",
        group: "expand_xor",
        prefix: "",
        pass: "expand_xor",
    },
    FaultEnum {
        name: "DissolveFault",
        file: "crates/sc-synth/src/dissolve_adders.rs",
        group: "dissolve_adders",
        prefix: "",
        pass: "dissolve_adders",
    },
    FaultEnum {
        name: "BalanceFault",
        file: "crates/sc-synth/src/logic_opt/command.rs",
        group: "balance",
        prefix: "",
        pass: "balance",
    },
    FaultEnum {
        name: "RewriteFault",
        file: "crates/sc-synth/src/logic_opt/command.rs",
        group: "rewrite",
        prefix: "",
        pass: "rewrite",
    },
    FaultEnum {
        name: "RefactorFault",
        file: "crates/sc-synth/src/logic_opt/command.rs",
        group: "refactor",
        prefix: "",
        pass: "refactor",
    },
    FaultEnum {
        name: "ResubFault",
        file: "crates/sc-synth/src/logic_opt/command.rs",
        group: "resub",
        prefix: "",
        pass: "resub",
    },
    FaultEnum {
        name: "FraigFault",
        file: "crates/sc-synth/src/logic_opt/command.rs",
        group: "fraig",
        prefix: "",
        pass: "fraig",
    },
    FaultEnum {
        name: "Dc2Fault",
        file: "crates/sc-synth/src/logic_opt/command.rs",
        group: "dc2",
        prefix: "",
        pass: "dc2",
    },
    FaultEnum {
        name: "FxFault",
        file: "crates/sc-synth/src/logic_opt/command.rs",
        group: "fx",
        prefix: "",
        pass: "fx",
    },
    FaultEnum {
        name: "NumberFault",
        file: "crates/craft-word/src/numbering.rs",
        group: "gvn",
        prefix: "",
        pass: "gvn",
    },
    FaultEnum {
        name: "MemoryShareFault",
        file: "crates/sc-synth/src/memory_share.rs",
        group: "memory_share",
        prefix: "",
        pass: "memory_share",
    },
    FaultEnum {
        name: "MemoryMapFault",
        file: "crates/sc-synth/src/memory_map.rs",
        group: "memory_map",
        prefix: "",
        pass: "memory_map",
    },
    FaultEnum {
        name: "RetypeFault",
        file: "crates/sc-synth/src/retype_array_reg.rs",
        group: "retype_array_reg",
        prefix: "",
        pass: "retype_array_reg",
    },
    FaultEnum {
        name: "SplitFault",
        file: "crates/sc-synth/src/ff_extract/split.rs",
        group: "split_hold_runs",
        prefix: "",
        pass: "split_hold_runs",
    },
    FaultEnum {
        name: "FlattenFault",
        file: "crates/sc-synth/src/flatten_array_reg.rs",
        group: "flatten_array_reg",
        prefix: "",
        pass: "flatten_array_reg",
    },
    FaultEnum {
        name: "SroaFault",
        file: "crates/sc-synth/src/sroa.rs",
        group: "sroa",
        prefix: "",
        pass: "sroa",
    },
    FaultEnum {
        name: "ExpandFault",
        file: "crates/sc-synth/src/expand_array_get.rs",
        group: "expand_array_get",
        prefix: "",
        pass: "expand_array_get",
    },
    FaultEnum {
        name: "ShiftxFault",
        file: "crates/sc-synth/src/expand_shiftx.rs",
        group: "expand_shiftx",
        prefix: "",
        pass: "expand_shiftx",
    },
    FaultEnum {
        name: "MulFault",
        file: "crates/sc-synth/src/expand_mul.rs",
        group: "expand_mul",
        prefix: "",
        pass: "expand_mul",
    },
    FaultEnum {
        name: "BoothFault",
        file: "crates/sc-synth/src/legalize_booth.rs",
        group: "legalize_booth",
        prefix: "",
        pass: "legalize_booth",
    },
    FaultEnum {
        name: "PredecodeFault",
        file: "crates/sc-synth/src/predecode.rs",
        group: "predecode",
        prefix: "",
        pass: "predecode",
    },
    FaultEnum {
        name: "MarkFault",
        file: "crates/sc-synth/src/mark_array_reads.rs",
        group: "mark_array_reads",
        prefix: "",
        pass: "mark_array_reads",
    },
    FaultEnum {
        name: "RefineFault",
        file: "crates/sc-synth/src/refine_undef.rs",
        group: "refine_undef",
        prefix: "",
        pass: "refine_undef",
    },
    FaultEnum {
        name: "CsaFault",
        file: "crates/sc-synth/src/csa_merge.rs",
        group: "csa_merge",
        prefix: "",
        pass: "csa_merge",
    },
    FaultEnum {
        name: "ShareFault",
        file: "crates/sc-synth/src/resource_share/mod.rs",
        group: "resource_share",
        prefix: "",
        pass: "resource_share",
    },
    FaultEnum {
        name: "FoldMutation",
        file: "crates/craft-word/src/fold/compare.rs",
        group: "fold",
        prefix: "",
        pass: "canonicalize",
    },
];

/// The enums named `*Fault` or `*Mutation` that are no fault hook of a pass: `Mutation` of the
/// host names the hooks above by string, and `Fault` of `sc-opt` is the union of the fault enums of its passes and `PhaseFault` the
/// order of the phases of `optimize`, a command that is no pass. `TdmFault` is the
/// fault of the arrival-driven counter tree, library code that no pass calls yet: its tests call
/// `plan` and `apply` (`tree_row::tests`), and the row of `FAULT_ENUMS` and the `MUTATE:` case
/// come with the pass that rebuilds a sum region. `ProfileFault` is the fault of the builder of the final adder
/// from an arrival profile (`prefix_profile`; its tests are `tests/it/prefix_profile.rs`); the
/// hook of the pass that calls the builder is `datapath.profile_ignores_arrivals`.
/// `ScorrFault` is the fault of the register correspondence, which has no IR-text cases (it needs
/// a golden side); its mutation test is `tests/it/scorr.rs` of `sc-synth`. `TreeRecordFault` is a
/// fault of the record `tree_arrival` as the golden side of `synth.check` reads it, no pass; its
/// tests are `tests/it/tree_replay.rs` of `sc-synth`.
const NOT_HOOKS: &[&str] = &[
    "Mutation",
    "Fault",
    "PhaseFault",
    "TdmFault",
    "ProfileFault",
    "ScorrFault",
    "TreeRecordFault",
];

/// The crates whose source is read for fault enums.
const PASS_CRATES: &[&str] = &["sc-synth", "craft-word", "sc-opt", "sc-cmd-synth"];

/// A fault hook of a pass.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Hook {
    pass: String,
    /// The name of a `MUTATE:` line.
    name: String,
    reachable: bool,
}

/// A file under `tests/passes/` of a crate.
#[derive(Clone, Debug)]
struct CaseFile {
    krate: String,
    ext: String,
    text: String,
}

/// What the check reads of the tree.
#[derive(Debug, Default)]
struct Tree {
    /// The ids of the registered passes.
    passes: BTreeSet<String>,
    /// The case files, all of them (the check keeps those that run).
    files: Vec<CaseFile>,
    hooks: Vec<Hook>,
    /// Fault enums of the source that the table does not know.
    unknown_enums: Vec<String>,
}

// ---- the cases that run -----------------------------------------------------------------------

/// The pass ids of a pipeline text such as `word(canonicalize{decoders=false}, width_reduce)`:
/// the words that are neither an anchor, a nest nor inside an option block.
fn pass_ids(pipeline: &str) -> Vec<String> {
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

/// The case files that run: a type that the harness of the crate runs, and a `RUN:` line.
/// Each gives the passes of its pipeline and its `MUTATE:` names.
fn running(files: &[CaseFile]) -> Vec<(BTreeSet<String>, Vec<String>)> {
    let mut out = Vec::new();
    for f in files {
        let runs = HARNESSES
            .iter()
            .any(|(c, exts)| *c == f.krate && exts.contains(&f.ext.as_str()));
        if !runs {
            continue;
        }
        let Some(run) = f
            .text
            .lines()
            .find_map(|l| l.strip_prefix("# RUN:"))
            .map(str::trim)
        else {
            continue;
        };
        let mutates = f
            .text
            .lines()
            .filter_map(|l| l.strip_prefix("# MUTATE:"))
            .map(|m| m.trim().to_owned())
            .collect();
        out.push((pass_ids(run).into_iter().collect(), mutates));
    }
    out
}

// ---- the verdict ------------------------------------------------------------------------------

/// The failures of `tree`, without the known gaps taken out, as gaps.
fn failures(tree: &Tree) -> BTreeSet<Gap> {
    // A gap holds `'static` names, so the check leaks the few it needs (a test process).
    fn leak(s: &str) -> &'static str {
        Box::leak(s.to_owned().into_boxed_str())
    }
    let cases = running(&tree.files);
    let named: BTreeSet<&str> = cases
        .iter()
        .flat_map(|(_, m)| m.iter().map(String::as_str))
        .collect();
    let mut out = BTreeSet::new();
    for pass in &tree.passes {
        if !cases.iter().any(|(p, _)| p.contains(pass)) {
            out.insert(Gap::NoCases(leak(pass)));
        }
        if !tree.hooks.iter().any(|h| &h.pass == pass) {
            out.insert(Gap::NoHooks(leak(pass)));
        }
    }
    for h in &tree.hooks {
        if !h.reachable {
            out.insert(Gap::Unreachable(leak(&h.name)));
        } else if !named.contains(h.name.as_str()) {
            out.insert(Gap::Unnamed(leak(&h.name)));
        }
    }
    out
}

/// The messages of the check: the failures that no gap allows, the gaps that no longer match a
/// failure, and the fault enums the table does not know.
fn verdict(tree: &Tree, gaps: &[Gap]) -> Vec<String> {
    let found = failures(tree);
    let allowed: BTreeSet<Gap> = gaps.iter().copied().collect();
    let mut msgs = Vec::new();
    for e in &tree.unknown_enums {
        msgs.push(format!(
            "the fault enum `{e}` is in no row of FAULT_ENUMS (and not in NOT_HOOKS): add its pass"
        ));
    }
    for g in found.difference(&allowed) {
        msgs.push(match g {
            Gap::NoCases(p) => format!("pass `{p}` has no IR-text case that runs"),
            Gap::NoHooks(p) => format!("pass `{p}` has no fault hook for a `MUTATE:` line to name"),
            Gap::Unnamed(h) => format!("the fault hook `{h}` is named by no `MUTATE:` line"),
            Gap::Unreachable(h) => {
                format!(
                    "the fault hook `{h}` is unreachable: `Mutation::all()` has no such mutation"
                )
            }
        });
    }
    for g in allowed.difference(&found) {
        msgs.push(format!(
            "the allow-list entry {g:?} is no longer needed: remove it from GAPS"
        ));
    }
    msgs
}

// ---- reading the tree -------------------------------------------------------------------------

fn root() -> PathBuf {
    let manifest = std::env::var("CARGO_MANIFEST_DIR").unwrap_or_default();
    Path::new(&manifest).join("../..")
}

/// The files under `dir` (recursive), sorted.
fn files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<PathBuf> = rd.filter_map(|e| e.ok().map(|e| e.path())).collect();
    entries.sort();
    for p in entries {
        if p.is_dir() {
            files(&p, out);
        } else {
            out.push(p);
        }
    }
}

/// The variants of `pub enum <name>` in `text`: the identifiers at the start of a line of its
/// body that are not attributes or comments.
fn variants_of(text: &str, name: &str) -> Vec<String> {
    let head = format!("pub enum {name} ");
    let Some(i) = text.find(&head) else {
        return Vec::new();
    };
    let body = &text[i + head.len()..];
    let Some(end) = body.find("\n}") else {
        return Vec::new();
    };
    body[..end]
        .lines()
        .map(str::trim)
        .filter(|l| l.starts_with(|c: char| c.is_ascii_uppercase()))
        .filter_map(|l| {
            let id: String = l
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                .collect();
            (!id.is_empty()).then_some(id)
        })
        .collect()
}

fn snake(camel: &str) -> String {
    let mut s = String::new();
    for (i, c) in camel.chars().enumerate() {
        if c.is_ascii_uppercase() {
            if i > 0 {
                s.push('_');
            }
            s.push(c.to_ascii_lowercase());
        } else {
            s.push(c);
        }
    }
    s
}

/// The names of `pub enum *Fault` and `pub enum *Mutation` in `text`.
fn fault_enums_in(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for line in text.lines() {
        let Some(rest) = line.trim_start().strip_prefix("pub enum ") else {
            continue;
        };
        let name: String = rest
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
            .collect();
        if name.ends_with("Fault") || name.ends_with("Mutation") {
            out.push(name);
        }
    }
    out
}

/// The registered passes: the passes of the typed lists, by id.
fn registered() -> BTreeSet<String> {
    let mut lists: Vec<&[PassMeta]> = vec![
        WORD_PASSES,
        BIT_PASSES,
        NETLIST_PASSES,
        TECHMAP_PASSES,
        sc_cmd_synth::host::NETLIST_PASSES,
        sc_opt::host::NETLIST_PASSES,
    ];
    lists.extend(PIPELINES.iter().map(|p| p.passes));
    lists
        .into_iter()
        .flat_map(|l| l.iter().map(|m| m.name.to_owned()))
        .collect()
}

fn read_tree() -> Tree {
    let root = root();
    let mut tree = Tree {
        passes: registered(),
        ..Tree::default()
    };
    for name in PASS_CRATES {
        let mut src = Vec::new();
        files(&root.join("crates").join(name).join("src"), &mut src);
        for f in src
            .iter()
            .filter(|f| f.extension().is_some_and(|e| e == "rs"))
        {
            let text = std::fs::read_to_string(f).unwrap_or_default();
            for e in fault_enums_in(&text) {
                let listed =
                    FAULT_ENUMS.iter().any(|row| row.name == e) || NOT_HOOKS.contains(&e.as_str());
                if !listed {
                    tree.unknown_enums.push(e);
                }
            }
        }
    }
    let mut dirs: Vec<PathBuf> = std::fs::read_dir(root.join("crates"))
        .into_iter()
        .flatten()
        .filter_map(|e| e.ok().map(|e| e.path()))
        .collect();
    dirs.sort();
    for c in dirs {
        let Some(krate) = c.file_name().and_then(|n| n.to_str()).map(str::to_owned) else {
            continue;
        };
        let mut cases = Vec::new();
        files(&c.join("tests/passes"), &mut cases);
        for f in cases {
            let ext = f
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("")
                .to_owned();
            let text = std::fs::read_to_string(&f).unwrap_or_default();
            tree.files.push(CaseFile {
                krate: krate.clone(),
                ext,
                text,
            });
        }
    }
    let mut reachable: BTreeSet<String> = Mutation::all().iter().map(Mutation::name).collect();
    reachable.extend(
        sc_opt::hooks::MUTATION_NAMES
            .iter()
            .map(|n| (*n).to_owned()),
    );
    for row in FAULT_ENUMS {
        let text = std::fs::read_to_string(root.join(row.file)).unwrap_or_default();
        for v in variants_of(&text, row.name) {
            if v == "None" {
                continue;
            }
            let name = format!("{}.{}{}", row.group, row.prefix, snake(&v));
            tree.hooks.push(Hook {
                pass: row.pass.to_owned(),
                reachable: reachable.contains(&name),
                name,
            });
        }
    }
    for r in NarrowRule::ALL {
        let name = format!("width_reduce.{}", r.name());
        tree.hooks.push(Hook {
            pass: "width_reduce".to_owned(),
            reachable: reachable.contains(&name),
            name,
        });
    }
    for r in FactRule::ALL {
        let name = format!("facts.{}", r.name());
        tree.hooks.push(Hook {
            pass: "width_reduce".to_owned(),
            reachable: reachable.contains(&name),
            name,
        });
    }
    tree.hooks.sort();
    tree
}

// ---- the check on the tree --------------------------------------------------------------------

#[test]
fn every_registered_pass_has_cases_and_every_fault_hook_is_named() {
    let msgs = verdict(&read_tree(), GAPS);
    assert!(msgs.is_empty(), "{}", msgs.join("\n"));
}

#[test]
fn the_registered_passes_are_in_the_table_of_pass_names() {
    for p in registered() {
        assert!(craft_pass::names::is_pass_name(&p), "`{p}` is no pass name");
    }
}

#[test]
fn every_row_of_the_table_of_fault_enums_reads_its_file_and_gives_a_hook() {
    let root = root();
    for row in FAULT_ENUMS {
        let text = std::fs::read_to_string(root.join(row.file))
            .unwrap_or_else(|e| panic!("{}: {e}", row.file));
        let hooks: Vec<String> = variants_of(&text, row.name)
            .into_iter()
            .filter(|v| v != "None")
            .collect();
        assert!(
            !hooks.is_empty(),
            "`{}` has no variant in {}",
            row.name,
            row.file
        );
        assert!(
            craft_pass::names::is_pass_name(row.pass),
            "`{}` names `{}`, which is no pass",
            row.name,
            row.pass
        );
    }
}

#[test]
fn the_mutations_are_named_once_and_parse_back_to_themselves() {
    let all = Mutation::all();
    let mut seen = BTreeSet::new();
    for m in &all {
        let n = m.name();
        assert!(seen.insert(n.clone()), "`{n}` twice");
        assert_eq!(Mutation::parse(&n).ok().as_ref(), Some(m), "`{n}`");
    }
}

#[test]
fn every_mutation_is_a_hook_of_the_tables() {
    let tree = read_tree();
    let hooks: BTreeSet<&str> = tree.hooks.iter().map(|h| h.name.as_str()).collect();
    for m in Mutation::all() {
        let n = m.name();
        assert!(
            hooks.contains(n.as_str()),
            "the mutation `{n}` is no variant of a fault enum of FAULT_ENUMS"
        );
    }
}

#[test]
fn the_gaps_are_in_order_and_without_repeats() {
    for w in GAPS.windows(2) {
        assert!(w[0] < w[1], "{:?} does not come before {:?}", w[0], w[1]);
    }
}

// ---- the check on fixtures --------------------------------------------------------------------

fn hook(pass: &str, name: &str, reachable: bool) -> Hook {
    Hook {
        pass: pass.to_owned(),
        name: name.to_owned(),
        reachable,
    }
}

fn file(krate: &str, ext: &str, run: &str, mutates: &[&str]) -> CaseFile {
    let mut text = format!("# RUN: {run}\n");
    for m in mutates {
        let _ = writeln!(text, "# MUTATE: {m}");
    }
    CaseFile {
        krate: krate.to_owned(),
        ext: ext.to_owned(),
        text,
    }
}

/// A tree where pass `dce` is fine: a case that runs, a reachable hook, a `MUTATE:` line.
fn good() -> Tree {
    let mut t = Tree::default();
    t.passes.insert("dce".to_owned());
    t.files.push(file("sc-synth", "sb", "bit(dce)", &["g.f"]));
    t.hooks.push(hook("dce", "g.f", true));
    t
}

#[test]
fn a_pass_with_a_case_a_hook_and_a_mutate_line_passes() {
    assert_eq!(verdict(&good(), &[]), Vec::<String>::new());
}

#[test]
fn a_pass_without_a_case_is_rejected() {
    let mut t = good();
    t.files.clear();
    t.hooks.clear();
    t.hooks.push(hook("dce", "g.f", true));
    let m = verdict(&t, &[]);
    assert!(
        m.iter()
            .any(|x| x.contains("pass `dce` has no IR-text case that runs")),
        "{m:?}"
    );
}

#[test]
fn a_case_of_a_type_that_the_harness_of_its_crate_does_not_run_is_no_case() {
    // `sc-cmd-synth` runs `.sn` files only.
    let mut t = good();
    t.files = vec![file("sc-cmd-synth", "sb", "bit(dce)", &["g.f"])];
    let m = verdict(&t, &[]);
    assert!(
        m.iter()
            .any(|x| x.contains("pass `dce` has no IR-text case that runs")),
        "{m:?}"
    );
    assert!(
        m.iter().any(|x| x.contains("`g.f` is named by no")),
        "a MUTATE line of a file that never runs names nothing: {m:?}"
    );
}

#[test]
fn a_case_counts_for_the_passes_its_pipeline_names_only() {
    // A file under `passes/scorr/` that runs `bit(dce)` is a case of `dce`, not of `scorr`.
    let mut t = good();
    t.passes.insert("scorr".to_owned());
    t.hooks.push(hook("scorr", "s.f", true));
    t.files = vec![file("sc-synth", "sb", "bit(dce)", &["g.f", "s.f"])];
    let m = verdict(&t, &[]);
    assert!(
        m.iter()
            .any(|x| x.contains("pass `scorr` has no IR-text case that runs")),
        "{m:?}"
    );
    assert!(!m.iter().any(|x| x.contains("pass `dce`")), "{m:?}");
}

#[test]
fn a_pipeline_names_a_pass_through_its_options_and_segments() {
    assert_eq!(
        pass_ids("word(canonicalize{decoders=false}, width_reduce)"),
        ["canonicalize", "width_reduce"]
    );
    assert_eq!(pass_ids("word(lower),bit(dce)"), ["lower", "dce"]);
}

#[test]
fn a_hook_that_no_mutate_line_names_is_rejected() {
    let mut t = good();
    t.files = vec![file("sc-synth", "sb", "bit(dce)", &[])];
    let m = verdict(&t, &[]);
    assert_eq!(m.len(), 1, "{m:?}");
    assert!(
        m[0].contains("fault hook `g.f` is named by no `MUTATE:` line"),
        "{m:?}"
    );
}

#[test]
fn a_hook_that_has_no_mutation_is_rejected_once() {
    // It is also named by no line (no line can name what the parser refuses), but the cause is
    // the missing mutation.
    let mut t = good();
    t.hooks.push(hook("dce", "g.hidden", false));
    let m = verdict(&t, &[]);
    assert_eq!(m.len(), 1, "{m:?}");
    assert!(
        m[0].contains("fault hook `g.hidden` is unreachable"),
        "{m:?}"
    );
}

#[test]
fn a_pass_without_a_hook_is_rejected() {
    let mut t = good();
    t.hooks.clear();
    let m = verdict(&t, &[]);
    assert_eq!(m.len(), 1, "{m:?}");
    assert!(m[0].contains("pass `dce` has no fault hook"), "{m:?}");
}

#[test]
fn a_fault_enum_that_the_table_does_not_know_is_rejected() {
    let mut t = good();
    t.unknown_enums.push("NewFault".to_owned());
    let m = verdict(&t, &[]);
    assert_eq!(m.len(), 1, "{m:?}");
    assert!(m[0].contains("fault enum `NewFault`"), "{m:?}");
}

#[test]
fn a_gap_allows_its_failure() {
    let mut t = good();
    t.files.clear();
    t.hooks.clear();
    assert_eq!(
        verdict(&t, &[Gap::NoCases("dce"), Gap::NoHooks("dce")]),
        Vec::<String>::new()
    );
}

#[test]
fn a_gap_that_is_no_longer_needed_is_rejected() {
    let m = verdict(&good(), &[Gap::NoCases("dce")]);
    assert_eq!(m.len(), 1, "{m:?}");
    assert!(m[0].contains("NoCases(\"dce\")"), "{m:?}");
    assert!(m[0].contains("no longer needed"), "{m:?}");
}

#[test]
fn a_gap_does_not_allow_another_failure() {
    let mut t = good();
    t.files = vec![file("sc-synth", "sb", "bit(dce)", &[])];
    let m = verdict(&t, &[Gap::NoCases("dce")]);
    assert!(
        m.iter().any(|x| x.contains("`g.f` is named by no")),
        "{m:?}"
    );
    assert!(m.iter().any(|x| x.contains("no longer needed")), "{m:?}");
}

// ---- the readers ------------------------------------------------------------------------------

#[test]
fn the_variants_of_an_enum_are_read_from_its_body() {
    let text = "/// doc\n#[derive(Clone)]\npub enum XFault {\n    /// none\n    #[default]\n    None,\n    /// a\n    OnehotTotal,\n    WrongXor, // c\n}\n";
    assert_eq!(
        variants_of(text, "XFault"),
        ["None", "OnehotTotal", "WrongXor"]
    );
    assert_eq!(snake("OnehotTotal"), "onehot_total");
    assert_eq!(fault_enums_in(text), ["XFault"]);
}

#[test]
fn the_registered_passes_come_from_the_typed_lists() {
    let p = registered();
    for id in [
        "ff_extract",
        "width_reduce",
        "gvn",
        "canonicalize",
        "resource_share",
        "lower",
        "seq_constprop",
        "legalize_dff",
        "scorr",
        "dce",
        "clock_gating",
        "datapath",
        "techmap",
        "uniquify",
        "scan",
        "insert_ties",
        "strash",
    ] {
        assert!(p.contains(id), "`{id}` is not registered: {p:?}");
    }
}
