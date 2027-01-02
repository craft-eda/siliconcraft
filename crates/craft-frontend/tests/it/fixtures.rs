//! The fixtures of the slang worker: RTL cases, the exchanges that the pinned worker wrote for
//! them, and the table that classifies every kind of slang. Hermetic: the worker does not run
//! here; `cargo xtask frontend check` runs it.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test code")]

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use craft_api::coverage::Support;
use craft_frontend::exchange::model::{Expr, Stmt};
use craft_frontend::exchange::read;
use craft_frontend::lookup;

/// The cases, one per group of the schema.
const CASES: [&str; 246] = [
    "array_names_2d",
    "array_names_asc",
    "array_names_desc",
    "array_names_offset",
    "array_names_packed",
    "array_reg_2d",
    "array_reg_async",
    "array_reg_case",
    "array_reg_file",
    "array_reg_flat_read",
    "array_reg_part",
    "array_reg_ports",
    "array_reg_sync",
    "arrays",
    "case_full_four_state",
    "case_hold_field",
    "case_hold_field_unique",
    "case_inside_value_range",
    "case_xz_selector",
    "case_xz_wild",
    "casez_casex_inside",
    "cg_async",
    "cg_join",
    "cg_sync",
    "clog2_runtime",
    "comb_if_case",
    "comb_read_order",
    "comb_unassigned",
    "concat_repl",
    "cond_const_arms",
    "cond_dead_arm",
    "cond_defined_if",
    "cond_struct_param",
    "cond_unknown_compound",
    "cond_unknown_if",
    "cond_unknown_reach",
    "cond_unknown_ternary",
    "cond_unpacked",
    "const_xz",
    "cycle_array_get_inst",
    "cycle_array_inject_inst",
    "cycle_array_inject_local",
    "dpi",
    "enum_default_pattern",
    "ff_async_reset",
    "ff_reset_break_signal",
    "ff_reset_flow",
    "ff_reset_for_array",
    "ff_reset_high_partial",
    "ff_reset_if_param",
    "ff_reset_if_same",
    "ff_reset_if_signal",
    "ff_reset_nested",
    "ff_reset_net_op",
    "ff_reset_partial_hold",
    "ff_reset_partial_signal",
    "ff_reset_read_nba",
    "ff_reset_sync_forms",
    "ff_reset_unique_equal",
    "ff_reset_var_const",
    "ff_reset_var_signal",
    "ff_sync_reset",
    "functions",
    "gen_instances",
    "gen_names",
    "hier_ref_block",
    "hier_ref_down",
    "hier_ref_ignored",
    "hier_ref_interface",
    "hier_ref_local",
    "hier_ref_up",
    "hier_ref_write",
    "hier_uniquify",
    "iface_alias",
    "iface_alias_pattern",
    "iface_array",
    "iface_array2d",
    "iface_array_size",
    "iface_basic",
    "iface_desc",
    "iface_escape",
    "iface_func",
    "iface_func_unused",
    "iface_generic",
    "iface_in_iface",
    "iface_mismatch",
    "iface_nomodport",
    "iface_of_iface",
    "iface_pass",
    "iface_ports",
    "iface_static",
    "ignored_blocks",
    "include_abs",
    "include_abs_here",
    "include_abs_nope",
    "include_chain_deep",
    "include_cwd_bundle",
    "include_cwd_cargo",
    "include_define",
    "include_dev_zero",
    "include_dotdot",
    "include_escape",
    "include_loop_dot",
    "include_loop_dotdot",
    "include_macro_abs",
    "include_missing",
    "increment_stmt",
    "increment_value",
    "inout_padring",
    "inside_tolerance",
    "instance_array",
    "invalid_node",
    "invalid_not_sent",
    "invalid_without_error",
    "keep_attribute",
    "latch",
    "latch_unread",
    "library_cell",
    "library_params",
    "loop_dynamic_bound",
    "loop_struct_bound",
    "loop_struct_fields",
    "loop_unbounded",
    "loops",
    "mem_bit_write",
    "mem_byte_loop",
    "mem_case",
    "mem_chain",
    "mem_ineligible",
    "mem_own_address",
    "mem_priority",
    "mem_ranges",
    "mem_twin",
    "mem_two_edges",
    "mem_unique",
    "mem_write_forms",
    "open_input",
    "ops_arith",
    "ops_compare",
    "ops_logic",
    "ops_shift",
    "opt_enum_conv",
    "opt_enum_conv_vcs",
    "opt_synthesis_define_off",
    "opt_timescale",
    "opt_translate_off_ifdef_nosyn",
    "opt_translate_off_off",
    "opt_use_before_decl",
    "opt_use_before_decl_allowed",
    "opt_use_before_decl_outer",
    "packages_structs",
    "params_generate",
    "positional_cell",
    "pow_loop",
    "recursive_instance",
    "redefinition",
    "reversed_select_assign",
    "reversed_select_comb",
    "reversed_select_dead",
    "reversed_select_dead_nested",
    "reversed_select_unpacked",
    "reversed_select_vcs",
    "rom_param",
    "rom_param_big",
    "rom_param_shapes",
    "sel_nested_hand_read",
    "sel_nested_hand_write",
    "sel_nested_member",
    "sel_nested_read",
    "sel_nested_write",
    "selects",
    "seq_names",
    "seq_sweep_reset_data",
    "seq_sweep_sync",
    "seq_sweep_two_resets",
    "seq_sweep_two_state",
    "sign_ext_expr",
    "sign_ext_hier",
    "sign_ext_power",
    "sign_ext_proc",
    "static_case_decoder",
    "static_case_xz",
    "static_generate",
    "static_init",
    "static_local",
    "static_output_path",
    "static_read_first",
    "static_result_path",
    "static_subroutines",
    "static_three_contexts",
    "static_two_calls",
    "stream_narrow",
    "stream_nested",
    "stream_operands",
    "stream_oracle",
    "stream_oracle_b",
    "stream_oracle_c",
    "stream_pack",
    "stream_ports",
    "stream_select",
    "stream_select_asc",
    "stream_select_wide",
    "stream_stream",
    "stream_unpack",
    "stream_unpacked",
    "stream_widen",
    "stream_with",
    "string_assign_expr",
    "string_call",
    "string_format_packed",
    "string_incr",
    "string_nonblocking",
    "string_only",
    "string_port",
    "string_random",
    "string_read",
    "string_timing",
    "struct_init",
    "struct_init_unsupported",
    "struct_member_init",
    "synthesis_define",
    "time_values",
    "too_many_errors",
    "translate_off_ifdef",
    "translate_off_ifdef_col0",
    "translate_off_modules",
    "translate_off_nested",
    "translate_off_regions",
    "translate_off_unclosed",
    "tristate",
    "tristate_var_output",
    "tristate_var_plain",
    "two_state_concat",
    "two_state_x",
    "type_param_nested",
    "type_param_structs",
    "type_param_widths",
    "unique_case_default",
    "unique_case_no_match",
    "unique_if_overlap",
    "unpacked_array_slice",
    "unsupported_mix",
    "unsupported_ports",
    "unsupported_range",
    "unsupported_rows",
    "zero_repl",
];

/// The cases whose exchange holds an error diagnostic.
const ERROR_CASES: [&str; 38] = [
    "enum_default_pattern",
    "hier_ref_down",
    "hier_ref_up",
    "hier_ref_write",
    "iface_generic",
    "iface_in_iface",
    "iface_mismatch",
    "iface_nomodport",
    "iface_of_iface",
    "include_abs",
    "include_abs_here",
    "include_abs_nope",
    "include_chain_deep",
    "include_cwd_bundle",
    "include_cwd_cargo",
    "include_dev_zero",
    "include_escape",
    "include_loop_dot",
    "include_loop_dotdot",
    "include_macro_abs",
    "include_missing",
    "invalid_node",
    "invalid_without_error",
    "library_params",
    "opt_enum_conv",
    "opt_use_before_decl",
    "positional_cell",
    "recursive_instance",
    "redefinition",
    "reversed_select_assign",
    "reversed_select_comb",
    "reversed_select_unpacked",
    "reversed_select_vcs",
    "rom_param_big",
    "struct_init_unsupported",
    "too_many_errors",
    "translate_off_modules",
    "translate_off_unclosed",
];

fn crate_dir() -> PathBuf {
    PathBuf::from(crate::manifest_dir())
}

fn worker_dir() -> PathBuf {
    crate_dir().join("../../workers/slang")
}

/// The sorted file stems in `dir` with the extension `ext`, without the stems that hold a
/// dot (sidecar sources of a case).
fn stems(dir: &Path, ext: &str) -> Vec<String> {
    let mut v: Vec<String> = fs::read_dir(dir)
        .unwrap_or_else(|e| panic!("{}: {e}", dir.display()))
        .filter_map(|e| {
            let p = e.ok()?.path();
            if p.extension()? != ext {
                return None;
            }
            let stem = p.file_stem()?.to_str()?.to_owned();
            (!stem.contains('.')).then_some(stem)
        })
        .collect();
    v.sort();
    v
}

/// The data rows of `kinds.tsv` as `(enum, kind, context, name, schema)`.
fn kinds_rows() -> Vec<[String; 5]> {
    let text = fs::read_to_string(worker_dir().join("kinds.tsv")).expect("kinds.tsv");
    let mut lines = text.lines();
    assert_eq!(
        lines.next(),
        Some("enum\tkind\tcontext\tname\tschema"),
        "header"
    );
    lines
        .map(|l| {
            let f: Vec<String> = l.split('\t').map(str::to_owned).collect();
            let n = f.len();
            f.try_into()
                .unwrap_or_else(|_| panic!("kinds.tsv row has {n} fields: {l}"))
        })
        .collect()
}

#[test]
fn every_case_has_a_fixture() {
    let rtl = stems(&crate_dir().join("tests/rtl"), "sv");
    let fixtures = stems(&crate_dir().join("tests/exchange"), "json");
    assert_eq!(rtl, fixtures);
    let want: Vec<String> = CASES.iter().map(|s| (*s).to_owned()).collect();
    assert_eq!(rtl, want);
}

#[test]
fn fixtures_read_and_match_version() {
    let version = fs::read_to_string(worker_dir().join("VERSION")).expect("VERSION");
    let version = version.trim();
    for case in CASES {
        let path = crate_dir().join(format!("tests/exchange/{case}.json"));
        let bytes = fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        let ex =
            read(&bytes).unwrap_or_else(|d| panic!("{case}: {}: {}", d.code().as_str(), d.message));
        assert_eq!(ex.slang, version, "{case}");
        assert!(!ex.modules.is_empty(), "{case} has no module");
        assert!(!ex.top.is_empty(), "{case} has no top");
    }
}

#[test]
fn kinds_cover_the_list() {
    let list = fs::read_to_string(worker_dir().join("kinds-list.txt")).expect("kinds-list.txt");
    let listed: Vec<String> = list.lines().map(str::to_owned).collect();
    let mut sorted = listed.clone();
    sorted.sort();
    assert_eq!(listed, sorted, "kinds-list.txt is sorted bytewise");
    let rows: Vec<String> = kinds_rows()
        .iter()
        .map(|r| format!("{}\t{}", r[0], r[1]))
        .collect();
    let set: BTreeSet<&String> = rows.iter().collect();
    assert_eq!(set.len(), rows.len(), "each kind appears once");
    let mut rows_sorted = rows.clone();
    rows_sorted.sort();
    assert_eq!(rows_sorted, listed);
}

#[test]
fn kinds_name_known_constructs() {
    let mut problems = Vec::new();
    for [en, kind, context, name, schema] in kinds_rows() {
        let Some(row) = lookup(&context, &name) else {
            problems.push(format!("{en} {kind}: no construct `{name}` in `{context}`"));
            continue;
        };
        match schema.as_str() {
            "yes" => {}
            "no" => {
                if row.support == Support::Supported {
                    problems.push(format!(
                        "{en} {kind}: `{name}` is supported, so the schema must carry it"
                    ));
                }
            }
            other => problems.push(format!("{en} {kind}: schema is `{other}`")),
        }
        // A supported construct that the table names has `schema = yes` on each row.
        if row.support == Support::Supported && schema != "yes" {
            problems.push(format!(
                "{en} {kind}: `{name}` is supported but not carried"
            ));
        }
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

#[test]
fn unsupported_mix_records() {
    let bytes = fs::read(crate_dir().join("tests/exchange/unsupported_mix.json")).expect("fixture");
    let ex = read(&bytes).expect("fixture reads");
    let has = |ctx: &str, name: &str| {
        ex.constructs
            .iter()
            .position(|c| c.context == ctx && c.name == name)
    };
    assert!(has("class", "class").is_some(), "class declaration record");
    let wait = has("statement", "wait").expect("wait record");
    let display = has("system", "$display").expect("$display record");
    let wand = has("type", "wand").expect("wand record");
    let real = has("type", "real").expect("real record");
    let pointed = |use_: usize| {
        ex.modules.iter().any(|m| {
            m.exprs
                .iter()
                .any(|e| matches!(e, Expr::Unsupported { use_: u, .. } if *u as usize == use_))
                || m.stmts
                    .iter()
                    .any(|s| matches!(s, Stmt::Unsupported { use_: u, .. } if *u as usize == use_))
        })
    };
    for (what, i) in [
        ("wait", wait),
        ("$display", display),
        ("wand", wand),
        ("real", real),
    ] {
        assert!(
            pointed(i),
            "no placeholder node points at the {what} record"
        );
    }
}

#[test]
fn unsupported_range_has_its_own_records() {
    let bytes =
        fs::read(crate_dir().join("tests/exchange/unsupported_range.json")).expect("fixture");
    let ex = read(&bytes).expect("fixture reads");
    let find = |ctx: &str, name: &str| {
        let i = ex
            .constructs
            .iter()
            .position(|c| c.context == ctx && c.name == name)
            .unwrap_or_else(|| panic!("no record `{name}`"));
        // The record is a construct of the table, classified as an error.
        assert_eq!(lookup(ctx, name).expect("row").support, Support::Error);
        i
    };
    let range = find("expression", "tolerance range in inside");
    let slice = find("expression", "unpacked array indexed slice");
    // Neither is sent as a record named after the supported construct it resembles.
    for (ctx, name) in [
        ("statement", "case inside"),
        ("expression", "part select"),
        ("expression", "unpacked array slice"),
    ] {
        assert!(
            !ex.constructs
                .iter()
                .any(|c| c.context == ctx && c.name == name)
        );
    }
    let m = &ex.modules[0];
    assert!(
        m.stmts
            .iter()
            .any(|s| matches!(s, Stmt::Unsupported { use_, .. } if *use_ as usize == range))
    );
    assert!(
        m.exprs
            .iter()
            .any(|e| matches!(e, Expr::Unsupported { use_, .. } if *use_ as usize == slice))
    );
}

/// A name declared twice in one scope is slang's `Redefinition`, an error of the exchange
/// (`RTL0401`), and the second declaration has a name of its own, so the exchange reads
/// without the worker error `RTL0131`.
#[test]
fn redefinition_is_an_error_and_names_stay_unique() {
    use craft_frontend::exchange::model::DiagSeverity;
    let bytes = fs::read(crate_dir().join("tests/exchange/redefinition.json")).expect("fixture");
    let ex = read(&bytes).expect("the exchange reads");
    let d: Vec<_> = own_diags(&ex)
        .into_iter()
        .map(|d| (d.severity, d.name.as_str()))
        .collect();
    assert_eq!(d, [(DiagSeverity::Error, "Redefinition")]);
    let names: Vec<&str> = ex.modules[0].vars.iter().map(|v| v.name.as_str()).collect();
    assert_eq!(names, ["a", "y", "v", "v$redefined1"]);
}

/// A select written against the declared direction is slang's `RangeSelectReversed`, which the
/// worker sends as an error in every compat mode: by itself slang only warns and the statement
/// with the select is missing from the exchange.
#[test]
fn a_reversed_select_is_an_error() {
    use craft_frontend::exchange::model::DiagSeverity;
    let found = |case: &str| {
        let bytes =
            fs::read(crate_dir().join(format!("tests/exchange/{case}.json"))).expect("fixture");
        let ex = read(&bytes).expect("the exchange reads");
        own_diags(&ex)
            .into_iter()
            .filter(|d| d.name != "CompatModeApplied")
            .map(|d| (d.severity, d.name.clone(), d.msg.clone()))
            .collect::<Vec<_>>()
    };
    let error = |msg: &str| {
        vec![(
            DiagSeverity::Error,
            "RangeSelectReversed".to_owned(),
            msg.to_owned(),
        )]
    };
    let packed = error("range of selection [0:3] from 'logic[3:0]' is reversed");
    assert_eq!(found("reversed_select_assign"), packed);
    assert_eq!(found("reversed_select_comb"), packed);
    assert_eq!(found("reversed_select_vcs"), packed);
    assert_eq!(
        found("reversed_select_unpacked"),
        error("range of selection [2:1] from 'logic[7:0]$[4]' is reversed")
    );
}

/// slang does not raise `RangeSelectReversed` in a branch that is never evaluated, so a design
/// that guards such a select with a parameter has no error. Every statement is in the exchange:
/// slang does not mark the `?:`, the `if` or the block around the select invalid.
#[test]
fn a_reversed_select_in_a_dead_branch_is_legal() {
    use craft_frontend::exchange::model::DiagSeverity;
    for (case, assigns, procs) in [
        ("reversed_select_dead", 2, 1),
        ("reversed_select_dead_nested", 8, 4),
    ] {
        let bytes =
            fs::read(crate_dir().join(format!("tests/exchange/{case}.json"))).expect("fixture");
        let ex = read(&bytes).expect("the exchange reads");
        let errors: Vec<&str> = own_diags(&ex)
            .iter()
            .filter(|d| d.severity == DiagSeverity::Error)
            .map(|d| d.name.as_str())
            .collect();
        assert_eq!(errors, Vec::<&str>::new(), "{case}");
        assert_eq!(ex.modules[0].assigns.len(), assigns, "{case}");
        assert_eq!(ex.modules[0].procs.len(), procs, "{case}");
    }
}

/// A part of the design that slang marks invalid with no error is the error
/// `InvalidWithoutError` at the innermost invalid statement. The same statements where they hold
/// no logic of the design (a generate branch that is not taken, a task that nothing calls, a
/// module that nothing instantiates, an `initial` procedure, the action of an assertion) are none.
#[test]
fn an_invalid_node_without_an_error_is_an_error() {
    use craft_frontend::exchange::model::DiagSeverity;
    let load = |case: &str| {
        let bytes =
            fs::read(crate_dir().join(format!("tests/exchange/{case}.json"))).expect("fixture");
        read(&bytes).expect("the exchange reads")
    };
    let source =
        fs::read_to_string(crate_dir().join("tests/rtl/invalid_without_error.sv")).expect("source");
    let errors: Vec<(String, String)> = load("invalid_without_error")
        .diags
        .iter()
        .filter(|d| d.severity == DiagSeverity::Error)
        .map(|d| {
            let at = d.span.expect("a place");
            let (start, end) = (at.start as usize, at.end as usize);
            (d.name.clone(), source[start..end].to_owned())
        })
        .collect();
    let error = |text: &str| ("InvalidWithoutError".to_owned(), text.to_owned());
    assert_eq!(
        errors,
        [error("force {>>{y}} = 4'd0;"), error("force {<<{z}} = a;")]
    );

    let legal = load("invalid_not_sent");
    let names: Vec<&str> = legal
        .diags
        .iter()
        .filter(|d| d.severity != DiagSeverity::Note)
        .map(|d| d.name.as_str())
        .collect();
    assert!(
        names.iter().all(|n| *n == "BadProceduralForce"),
        "{names:?}"
    );
    assert!(
        !names.is_empty(),
        "the statements are not the ones slang marks"
    );
}

/// Placeholders stand for invalid nodes only when slang reports an error, so a consumer
/// that fails on any error diagnostic never lowers one. Every other fixture has none.
#[test]
fn invalid_nodes_come_with_an_error_diagnostic() {
    use craft_frontend::exchange::model::DiagSeverity;
    let has_error = |case: &str| {
        let bytes =
            fs::read(crate_dir().join(format!("tests/exchange/{case}.json"))).expect("fixture");
        let ex = read(&bytes).expect("fixture reads");
        ex.diags.iter().any(|d| d.severity == DiagSeverity::Error)
    };
    for case in ERROR_CASES {
        assert!(has_error(case), "{case} has no error diagnostic");
    }
    for case in CASES.iter().filter(|c| !ERROR_CASES.contains(c)) {
        assert!(!has_error(case), "{case} has an error diagnostic");
    }
}

/// `elaborate` returns `Err` for an exchange that holds an error diagnostic, so the
/// placeholders of the invalid design are never lowered; the exchange of a valid design is
/// returned.
#[test]
fn elaborate_refuses_the_invalid_design() {
    use craft_api::diag::Severity;
    use craft_frontend::exchange::bundle::CompilationUnit;
    use craft_frontend::exchange::bundle::SlangOptions;
    use craft_frontend::rtl::{Rtl, RtlInput};
    use craft_frontend::slang::elaborate;
    use craft_kernel::Job;
    use craft_worker::{Limits, WorkerEnv, Workers};
    use std::time::Duration;

    const BIN: &str = env!("CARGO_BIN_EXE_sc-fake-slang");
    let run = |case: &str| {
        let bytes = String::from_utf8(
            fs::read(crate_dir().join(format!("tests/exchange/{case}.json"))).unwrap(),
        )
        .unwrap();
        let rtl = Rtl::new(RtlInput {
            sources: vec![("a.sv".to_owned(), "module m; endmodule\n".to_owned())],
            headers: [("sc-fake/exchange.json".to_owned(), bytes)].into(),
            include_dirs: Vec::new(),
            defines: Vec::new(),
            unit: CompilationUnit::Single,
        })
        .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let digest = blake3::hash(&fs::read(BIN).unwrap()).to_hex().to_string();
        let manifest = dir.path().join("workers.json");
        fs::write(
            &manifest,
            serde_json::json!({"format": 1, "workers": {"slang": {
                "path": BIN, "version": "fake", "blake3": digest}}})
            .to_string(),
        )
        .unwrap();
        let workers = Workers::from_manifest(&manifest).unwrap();
        let scratch = dir.path().join("scratch");
        fs::create_dir(&scratch).unwrap();
        let job = Job::default();
        let env = WorkerEnv {
            workers: &workers,
            job: &job,
            scratch: &scratch,
            limits: Limits {
                hang_guard: Duration::from_secs(20),
            },
        };
        elaborate(&env, &rtl, &["m".to_owned()], &[], &SlangOptions::default())
    };
    let errs = run("invalid_node").unwrap_err();
    let errors: Vec<_> = errs
        .iter()
        .filter(|d| d.severity() == Severity::Error)
        .collect();
    assert!(errors.len() >= 2, "{errs:?}");
    assert!(errors.iter().all(|d| d.code().as_str() == "RTL0401"));
    // The cut list ends with the code of the cut; the other errors are slang's.
    let cut = run("too_many_errors").unwrap_err();
    assert_eq!(cut.last().map(|d| d.code().as_str()), Some("RTL0404"));
    assert!(
        cut[..cut.len() - 1]
            .iter()
            .filter(|d| d.severity() == Severity::Error)
            .all(|d| d.code().as_str() == "RTL0401")
    );
    let stopped = run("recursive_instance").unwrap_err();
    assert_eq!(stopped.last().map(|d| d.code().as_str()), Some("RTL0404"));
    let pos = run("positional_cell").unwrap_err();
    assert!(
        pos.iter().any(|d| d.code().as_str() == "RTL0406"),
        "{pos:?}"
    );
    let params = run("library_params").unwrap_err();
    assert!(
        params.iter().any(|d| d.code().as_str() == "RTL0407"),
        "{params:?}"
    );
    for case in ["include_abs", "include_abs_here", "include_escape"] {
        let inc = run(case).unwrap_err();
        let inc: Vec<_> = inc
            .iter()
            .filter(|d| d.severity() == Severity::Error)
            .collect();
        assert_eq!(inc.len(), 1, "{case}");
        assert_eq!(inc[0].code().as_str(), "RTL0405", "{case}");
    }
    let deep = run("include_chain_deep").unwrap_err();
    assert!(
        deep.iter().any(|d| d.code().as_str() == "RTL0410"),
        "{deep:?}"
    );
    assert!(run("library_cell").is_ok());
}

fn fixture(case: &str) -> craft_frontend::exchange::model::Exchange {
    let bytes = fs::read(crate_dir().join(format!("tests/exchange/{case}.json"))).expect("fixture");
    read(&bytes).unwrap_or_else(|d| panic!("{case}: {}", d.message))
}

/// The diagnostics of an exchange without the notes of the two options that are on by default
/// (`TranslateOffApplied`, `SynthesisDefineApplied`), which every case has.
fn own_diags(
    ex: &craft_frontend::exchange::model::Exchange,
) -> Vec<&craft_frontend::exchange::model::SlangDiag> {
    ex.diags
        .iter()
        .filter(|d| {
            !matches!(
                d.name.as_str(),
                "TranslateOffApplied" | "SynthesisDefineApplied"
            )
        })
        .collect()
}

/// A record names a construct that the exchange cannot hold: a row of the table that is not
/// supported. The rows that the worker names in its source are checked too, so a path that
/// no fixture reaches cannot name a supported row either.
#[test]
fn no_record_names_a_supported_row() {
    for case in CASES {
        for c in &fixture(case).constructs {
            let row = lookup(&c.context, &c.name)
                .unwrap_or_else(|| panic!("{case}: no row `{}` in `{}`", c.name, c.context));
            assert_ne!(
                row.support,
                Support::Supported,
                "{case}: {} {}",
                c.context,
                c.name
            );
        }
    }
    let src = fs::read_to_string(worker_dir().join("src/emit.cpp")).expect("emit.cpp");
    let mut seen = 0;
    for call in src.split("addConstruct(\"").skip(1) {
        // Only a call with two literals is a record by name; the others take the name from a
        // table row.
        let Some((context, rest)) = call.split_once('"') else {
            continue;
        };
        let Some(rest) = rest.strip_prefix(", \"") else {
            continue;
        };
        // The name is a C++ string literal: read to the first quote that is not escaped.
        let mut name = String::new();
        let mut chars = rest.chars();
        while let Some(c) = chars.next() {
            match c {
                '"' => break,
                '\\' => name.extend(chars.next()),
                c => name.push(c),
            }
        }
        let row = lookup(context, &name).unwrap_or_else(|| panic!("emit.cpp: no row `{name}`"));
        assert_ne!(
            row.support,
            Support::Supported,
            "emit.cpp: {context} {name}"
        );
        seen += 1;
    }
    assert!(seen >= 8, "the scan of emit.cpp found {seen} records");
}

/// The names of the diagnostics of a case, in the order of the exchange.
fn diag_names(case: &str) -> Vec<String> {
    let ex = fixture(case);
    own_diags(&ex).into_iter().map(|d| d.name.clone()).collect()
}

/// The worker cannot open a file once it has the request, whatever the spelling of the include
/// is: the working directory holds `Cargo.toml` and `bundle.json` when the fixtures are
/// recorded, and neither is read.
#[test]
fn includes_never_leave_the_bundle() {
    // An absolute path, by writing, by a macro or a device: only the worker's error stays, and
    // slang's, whose text tells whether the host has the file, is dropped.
    for case in [
        "include_abs",
        "include_abs_here",
        "include_abs_nope",
        "include_macro_abs",
        "include_dev_zero",
    ] {
        assert_eq!(diag_names(case), ["IncludeOutsideBundle"], "{case}");
        let ex = fixture(case);
        let own = own_diags(&ex);
        assert!(own[0].msg.contains("an absolute path"), "{}", own[0].msg);
        assert!(!own[0].msg.contains("/etc"), "{}", own[0].msg);
        assert!(own[0].span.is_some());
    }
    // A file of the host that exists and one that does not look the same.
    let (here, nope) = (fixture("include_abs_here"), fixture("include_abs_nope"));
    assert_eq!(
        serde_json::to_string(&own_diags(&here)).unwrap(),
        serde_json::to_string(&own_diags(&nope)).unwrap()
    );
    let ex = fixture("include_escape");
    assert_eq!(diag_names("include_escape"), ["IncludeOutsideBundle"]);
    let own = own_diags(&ex);
    assert!(
        own[0].msg.contains("a path that leaves the bundle"),
        "{}",
        own[0].msg
    );
    // A name that the bundle does not hold is slang's own error, and nothing was read: the file
    // next to the worker would have been read without error.
    for case in ["include_missing", "include_cwd_cargo", "include_cwd_bundle"] {
        assert_eq!(diag_names(case), ["CouldNotOpenIncludeFile"], "{case}");
        assert_eq!(fixture(case).modules[0].vars.len(), 2, "{case}");
    }
    // A chain longer than the re-parse cap: the includes beyond it are named, none is lost
    // silently, and the worker did not parse once per level.
    let names = diag_names("include_chain_deep");
    assert!(
        names.contains(&"IncludeChainTooDeep".to_owned()),
        "{names:?}"
    );
    assert!(
        names
            .iter()
            .all(|n| n == "IncludeChainTooDeep" || n == "CouldNotOpenIncludeFile"),
        "{names:?}"
    );
    // A chain of includes that spells itself longer at each step ends at the depth limit.
    for case in ["include_loop_dot", "include_loop_dotdot"] {
        assert_eq!(diag_names(case), ["ExceededMaxIncludeDepth"], "{case}");
    }
    // `../` that stays inside the bundle works, also when a define spells it: the headers gave
    // the widths.
    for (case, want) in [("include_dotdot", 6), ("include_define", 5)] {
        let ex = fixture(case);
        assert_eq!(own_diags(&ex).len(), 0, "{case}");
        let m = &ex.modules[0];
        match &ex.types[m.vars[0].ty as usize] {
            craft_frontend::exchange::model::Type::Bits { width, .. } => assert_eq!(*width, want),
            t => panic!("{t:?}"),
        }
    }
}

#[test]
fn the_error_limit_cuts_the_list_and_says_so() {
    let ex = fixture("too_many_errors");
    let own = own_diags(&ex);
    let last = own.last().expect("diagnostics");
    assert_eq!(last.name, "ErrorLimitReached");
    assert!(last.msg.contains("error limit of 64"), "{}", last.msg);
    assert!(last.span.is_none());
    let errors = own
        .iter()
        .filter(|d| d.name == "UndeclaredIdentifier")
        .count();
    assert_eq!(errors, 65);
    assert_eq!(own.len(), errors + 1);
}

#[test]
fn increments_are_statements_only() {
    let record = |case: &str| {
        fixture(case)
            .constructs
            .iter()
            .filter(|c| c.name == "increment or assignment used as a value")
            .count()
    };
    assert_eq!(record("increment_stmt"), 0);
    // `y = x++;` and `z = (w = a) + 1;`.
    assert_eq!(record("increment_value"), 2);
    let ex = fixture("increment_value");
    assert!(
        ex.modules[0]
            .exprs
            .iter()
            .any(|e| matches!(e, Expr::Unsupported { .. }))
    );
}

#[test]
fn only_called_subroutines_are_sent() {
    let ex = fixture("functions");
    assert!(!ex.constructs.iter().any(|c| c.name == "$clog2"));
    assert_eq!(ex.modules[0].subs.len(), 3);
}

#[test]
fn the_rom_idiom_is_a_constant_pattern() {
    let ex = fixture("rom_param");
    let rows: Vec<_> = ex
        .constructs
        .iter()
        .map(|c| (c.context.as_str(), c.name.as_str()))
        .collect();
    // A supported row has no record; the table is a `pattern` of constants.
    assert!(rows.is_empty(), "{rows:?}");
    let m = &ex.modules[0];
    let pat = m.exprs.iter().find_map(|e| match e {
        craft_frontend::exchange::model::Expr::Pattern { items, .. } => Some(items.len()),
        _ => None,
    });
    assert_eq!(pat, Some(16));
}

#[test]
fn an_oversized_table_gives_only_the_error_of_slang() {
    // No second error `UnsupportedByWorker` for the read of the table that slang refused.
    let ex = fixture("rom_param_big");
    let names: Vec<_> = own_diags(&ex).iter().map(|d| d.name.as_str()).collect();
    assert_eq!(names, ["ConstEvalExceededMaxSize"]);
}

#[test]
fn the_new_rows_have_records() {
    let has = |case: &str, ctx: &str, name: &str| {
        fixture(case)
            .constructs
            .iter()
            .any(|c| c.context == ctx && c.name == name)
    };
    for (case, ctx, name) in [
        ("unsupported_rows", "type", "real type in an aggregate"),
        ("unsupported_rows", "expression", "unpacked concatenation"),
        (
            "unsupported_rows",
            "expression",
            "cast of an unpacked value",
        ),
        (
            "unsupported_rows",
            "statement",
            "event control inside an always body",
        ),
        (
            "inside_tolerance",
            "expression",
            "tolerance range in inside",
        ),
        (
            "unsupported_ports",
            "hierarchy",
            "port with several internal ports",
        ),
        (
            "unsupported_ports",
            "hierarchy",
            "port without an internal symbol",
        ),
    ] {
        assert!(has(case, ctx, name), "{case}: {ctx} {name}");
    }
    // The ports that remain are the same on both sides: a and b.
    let ex = fixture("unsupported_ports");
    let names: Vec<_> = ex.modules[0]
        .ports
        .iter()
        .map(|p| p.name.as_str())
        .collect();
    assert_eq!(names, ["a", "b"]);
}

/// A block variable of an `always_ff` is static, so it is a variable of the module and the
/// procedure lowers to a register for it. An automatic one stays local.
#[test]
fn a_static_block_variable_is_a_register() {
    use craft_frontend::exchange::model::VarKind;
    use craft_frontend::lower::{LowerOptions, lower};
    use craft_word::OpKind;

    let ex = fixture("static_local");
    let m = &ex.modules[0];
    let var = |suffix: &str| {
        m.vars
            .iter()
            .find(|v| v.name.ends_with(suffix))
            .unwrap_or_else(|| panic!("no variable {suffix}"))
    };
    assert_eq!(var(".c").kind, VarKind::Variable);
    assert!(var(".c").name.starts_with("$b"), "{}", var(".c").name);
    assert_eq!(var("named.d").kind, VarKind::Variable);
    assert!(var("named.d").init.is_some());
    assert_eq!(var("t").kind, VarKind::Local);
    let opts = LowerOptions {
        array_warn_bits: 4096,
        unroll_limit: 65536,
    };
    let l = lower(&ex, &opts, None).unwrap_or_else(|d| panic!("{d:?}"));
    let regs =
        l.ir.ops_of(l.tops[0])
            .into_iter()
            .filter(|o| l.ir.op_kind(*o) == OpKind::Reg)
            .count();
    // q, r, the unnamed block's c and named.d.
    assert_eq!(regs, 4);
}

#[test]
fn a_parameter_on_a_library_cell_is_an_error() {
    let ex = fixture("library_params");
    let own = own_diags(&ex);
    assert_eq!(own.len(), 1);
    assert_eq!(own[0].name, "ParameterOnLibraryCell");
    assert!(own[0].msg.contains("BUF_X1"), "{}", own[0].msg);
    assert_eq!(ex.modules[0].insts.len(), 0);
}

#[test]
fn the_instance_depth_limit_stops_the_list() {
    let names = diag_names("recursive_instance");
    assert_eq!(
        names.first().map(String::as_str),
        Some("MaxInstanceDepthExceeded")
    );
    assert_eq!(names.last().map(String::as_str), Some("ElaborationStopped"));
    // The instance that slang left uninstantiated is not a library cell.
    assert!(!names.iter().any(|n| n == "ParameterOnLibraryCell"));
}

#[test]
fn a_static_variable_in_a_loop_generate_is_one_register_per_iteration() {
    use craft_frontend::exchange::model::VarKind;
    use craft_frontend::lower::{LowerOptions, lower};
    use craft_word::OpKind;

    let ex = fixture("static_generate");
    let m = &ex.modules[0];
    for n in ["g[0].cnt.c", "g[1].cnt.c"] {
        let v = m
            .vars
            .iter()
            .find(|v| v.name == n)
            .unwrap_or_else(|| panic!("no {n}"));
        assert_eq!(v.kind, VarKind::Variable);
    }
    let opts = LowerOptions {
        array_warn_bits: 4096,
        unroll_limit: 65536,
    };
    let l = lower(&ex, &opts, None).unwrap_or_else(|d| panic!("{d:?}"));
    let regs =
        l.ir.ops_of(l.tops[0])
            .into_iter()
            .filter(|o| l.ir.op_kind(*o) == OpKind::Reg)
            .count();
    // The output o and the counter c of each of the two iterations.
    assert_eq!(regs, 4);
}

#[test]
fn a_zero_replication_is_ignored_in_a_concatenation() {
    use craft_frontend::exchange::model::Expr;
    let ex = fixture("zero_repl");
    assert_eq!(own_diags(&ex).len(), 0);
    assert_eq!(ex.constructs.len(), 0);
    // `{{0{1'b0}}, a}` is `a`: no `concat` of one and no replication node.
    let m = &ex.modules[0];
    assert!(!m.exprs.iter().any(|e| matches!(e, Expr::Repl { .. })));
}

#[test]
fn non_constant_array_queries_arrive_as_records() {
    let ex = fixture("clog2_runtime");
    let rows: Vec<_> = ex
        .constructs
        .iter()
        .map(|c| (c.context.as_str(), c.name.as_str()))
        .collect();
    assert_eq!(rows, [("system", "$clog2")]);
    assert_eq!(
        ex.diags
            .iter()
            .filter(|d| d.name == "UnsupportedByWorker")
            .count(),
        0
    );
}

#[test]
fn dpi_imports_and_exports_have_a_record_each() {
    let ex = fixture("dpi");
    let mut rows: Vec<_> = ex
        .constructs
        .iter()
        .map(|c| (c.context.as_str(), c.name.as_str()))
        .collect();
    rows.sort_unstable();
    assert_eq!(
        rows,
        [
            ("dpi", "export \"DPI-C\" function"),
            ("dpi", "import \"DPI-C\" function"),
            ("dpi", "import \"DPI-C\" function"),
            ("dpi", "import \"DPI-C\" task"),
        ]
    );
}

#[test]
fn a_struct_field_initial_value_that_slang_cannot_evaluate_has_its_record() {
    // A non-constant initial value is slang's error and keeps the type out of the schema; a
    // static variable of a subroutine with a type that has initial values is the record `static`.
    let ex = fixture("struct_init_unsupported");
    let rows: Vec<_> = ex
        .constructs
        .iter()
        .map(|c| (c.context.as_str(), c.name.as_str()))
        .collect();
    assert_eq!(
        rows,
        [
            ("type", "struct field initial value"),
            ("declaration", "static"),
            ("type", "struct field initial value"),
        ]
    );
}

#[test]
fn struct_member_initial_values_are_carried() {
    use craft_frontend::exchange::model::{FieldInit, Type};
    let init = |v: &str, x: &str| {
        Some(FieldInit {
            value: v.to_owned(),
            x: x.to_owned(),
            z: "0".to_owned(),
        })
    };
    // `struct_init`: `f = 4'd5` and a member with none.
    let ex = fixture("struct_init");
    assert!(ex.constructs.is_empty(), "{:?}", ex.constructs);
    let got: Vec<_> = ex
        .types
        .iter()
        .filter_map(|t| match t {
            Type::Struct { fields } => {
                Some(fields.iter().map(|f| f.init.clone()).collect::<Vec<_>>())
            }
            _ => None,
        })
        .collect();
    assert_eq!(got, [vec![init("5", "0"), None]]);
    // `struct_member_init`: 8'h5a and 8'hc3 for the members `a` and `b`, none for `c` and `d`.
    let ex = fixture("struct_member_init");
    assert!(ex.constructs.is_empty(), "{:?}", ex.constructs);
    let got: Vec<_> = ex
        .types
        .iter()
        .filter_map(|t| match t {
            Type::Struct { fields } => {
                Some(fields.iter().map(|f| f.init.clone()).collect::<Vec<_>>())
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        got,
        [vec![
            init("5a", "0"),
            init("c3", "0"),
            None,
            None,
            init("2211", "0")
        ]]
    );
}

/// Variable names in generate blocks are unique and say which iteration they belong to; an
/// escaped identifier with a dot does not collide with a block. A plain named block before the
/// unnamed constructs counts in their `genblk` numbers (`genblk3`, `genblk4`).
#[test]
fn generate_names_are_unique() {
    let ex = fixture("gen_names");
    let names: Vec<&str> = ex.modules[0].vars.iter().map(|v| v.name.as_str()).collect();
    for want in [
        "first.d",
        "g[0].c",
        "g[1].c",
        "genblk3[0].c",
        "genblk3[1].c",
        "genblk4.c",
        "blk.c",
        "blk\\.c",
    ] {
        assert!(names.contains(&want), "{want} in {names:?}");
    }
    let mut sorted = names.clone();
    sorted.sort_unstable();
    sorted.dedup();
    assert_eq!(sorted.len(), names.len());
}

/// Instance names in generate blocks lead with the path of the blocks, so they are unique in
/// the module like the names of variables.
#[test]
fn generate_instance_names_are_unique() {
    let ex = fixture("gen_instances");
    let top = ex.modules.last().expect("modules");
    let names: Vec<&str> = top.insts.iter().map(|i| i.name.as_str()).collect();
    for want in [
        "g[0].u",
        "g[1].u",
        "genblk2[0].u",
        "genblk2[1].u",
        "cond.u",
        "genblk4.u",
        "outer.a\\.b",
        "outer.a.b",
        "outer.a.deep.u",
        "top",
    ] {
        assert!(names.contains(&want), "{want} in {names:?}");
    }
    let mut sorted = names.clone();
    sorted.sort_unstable();
    sorted.dedup();
    assert_eq!(sorted.len(), names.len());
}

/// The (severity, name) of the diagnostics of a case.
fn diag_kinds(case: &str) -> Vec<(&'static str, String)> {
    use craft_frontend::exchange::model::DiagSeverity;
    let ex = fixture(case);
    own_diags(&ex)
        .into_iter()
        .map(|d| {
            let sev = match d.severity {
                DiagSeverity::Error => "error",
                DiagSeverity::Warning => "warning",
                DiagSeverity::Note => "note",
            };
            (sev, d.name.clone())
        })
        .collect()
}

/// The slang options: each case that slang rejects by default has a twin that is read with
/// the option, with no error and one note that names the option.
#[test]
fn slang_options_change_what_is_read_and_say_so() {
    let one = |sev: &'static str, name: &str| vec![(sev, name.to_owned())];
    assert_eq!(
        diag_kinds("opt_enum_conv"),
        one("error", "NoImplicitConversion")
    );
    assert_eq!(
        diag_kinds("opt_enum_conv_vcs"),
        one("note", "CompatModeApplied")
    );
    assert_eq!(
        diag_kinds("opt_use_before_decl"),
        one("error", "UsedBeforeDeclared")
    );
    assert_eq!(
        diag_kinds("opt_use_before_decl_allowed"),
        one("note", "UseBeforeDeclareAllowed")
    );
    assert_eq!(
        diag_kinds("opt_use_before_decl_outer"),
        one("note", "UseBeforeDeclareAllowed")
    );
    // Files with and without a `timescale` read together: no error and no note, because the
    // request always gives a default time scale (`SLANG_SETTINGS`).
    assert_eq!(diag_kinds("opt_timescale"), Vec::new());
}

/// The note of compat mode names every flag that slang sets for `--compat=vcs`, so a change of
/// the pin that adds a flag shows here.
#[test]
fn compat_note_lists_the_flags() {
    let ex = fixture("opt_enum_conv_vcs");
    let msg = &ex.diags[0].msg;
    for flag in [
        "--allow-hierarchical-const",
        "--relax-enum-conversions",
        "--allow-use-before-declare",
        "--relax-string-conversions",
        "--allow-recursive-implicit-call",
        "--allow-bare-value-param-assigment",
        "--allow-self-determined-stream-concat",
        "--allow-merging-ansi-ports",
        "--allow-array-concat-assign-pattern",
        "--allow-lib-module-redef",
        "--allow-cross-auto-bin-max",
        "--infer-input-ports-as-vars",
    ] {
        assert!(msg.contains(flag), "{flag} in {msg}");
    }
    assert!(
        !msg.contains("a flag that this worker does not name"),
        "{msg}"
    );
}

/// `--infer-input-ports-as-vars` is part of compat mode vcs and changes the kind of an input
/// port from a net to a variable; the default mode keeps the net.
#[test]
fn compat_vcs_makes_input_ports_variables() {
    use craft_frontend::exchange::model::VarKind;
    let kind = |case: &str| {
        fixture(case).modules[0]
            .vars
            .iter()
            .find(|v| v.name == "a")
            .unwrap_or_else(|| panic!("{case} has no variable a"))
            .kind
    };
    assert_eq!(kind("opt_enum_conv"), VarKind::Wire);
    assert_eq!(kind("opt_enum_conv_vcs"), VarKind::Variable);
}

/// A use before the declaration binds to the later declaration of the module, not to the one
/// of the outer scope that the standard would pick: `y` is 0 where the outer `P` is 1.
#[test]
fn use_before_declare_binds_to_the_later_declaration() {
    let ex = fixture("opt_use_before_decl_outer");
    let m = &ex.modules[0];
    match &m.exprs[m.assigns[0].rhs as usize] {
        Expr::Const { value, x, z, .. } => {
            assert_eq!((value.as_str(), x.as_str(), z.as_str()), ("0", "0", "0"));
        }
        other => panic!("{other:?}"),
    }
}

/// The diagnostic of a case by slang name, with its severity.
fn diag(case: &str, name: &str) -> Option<(craft_frontend::exchange::model::DiagSeverity, String)> {
    fixture(case)
        .diags
        .into_iter()
        .find(|d| d.name == name)
        .map(|d| (d.severity, d.msg))
}

/// The worker warns for each `if` and generate `if` whose condition is unknown (IEEE 1800-2023
/// 12.4, 27.5), naming the parameter and its value at the condition. A condition with a known 1
/// bit, a defined condition and a conditional expression raise nothing.
#[test]
fn an_unknown_if_condition_is_warned_at_the_condition() {
    use craft_frontend::exchange::model::DiagSeverity;
    let src = fs::read_to_string(crate_dir().join("tests/rtl/cond_unknown_if.sv")).unwrap();
    let warns: Vec<_> = fixture("cond_unknown_if")
        .diags
        .into_iter()
        .filter(|d| d.name == "UnknownCondition")
        .collect();
    assert_eq!(warns.len(), 2, "{warns:?}");
    let want = [
        (
            "the parameter `Cfg` of this `if` is 1'bx, an unknown value, so the condition is \
             false and the else branch is taken (IEEE 1800-2023 12.4)",
            src.find("if (Cfg) y_proc").unwrap() + 4,
        ),
        (
            "the parameter `Cfg` of this generate `if` is 1'bx, an unknown value, so the \
             condition is false and the else branch is taken (IEEE 1800-2023 27.5)",
            src.find("if (Cfg) begin").unwrap() + 4,
        ),
    ];
    for (w, (msg, at)) in warns.iter().zip(want) {
        assert_eq!(w.severity, DiagSeverity::Warning);
        assert_eq!(w.msg, msg);
        let s = w.span.as_ref().expect("span");
        assert_eq!((s.start as usize, s.end as usize), (at, at + 3), "{msg}");
    }
    for case in ["cond_unknown_ternary", "cond_defined_if"] {
        assert!(diag(case, "UnknownCondition").is_none(), "{case}");
    }
}

/// The messages of the warnings that the worker raises under `name`, with their spans, in order.
fn warnings(case: &str, name: &str) -> Vec<(String, (u32, u32))> {
    fixture(case)
        .diags
        .into_iter()
        .filter(|d| d.name == name)
        .map(|d| {
            let s = d.span.expect("span");
            (d.msg, (s.start, s.end))
        })
        .collect()
}

/// A condition that reads an unknown parameter is warned (`en && Cfg`); `&&&` joins its
/// conditions (a known 0 decides, an x operand makes the condition false); an else-if generate
/// condition that is never evaluated raises nothing, and one after an uninstantiated branch is
/// evaluated and warned; a generate condition that is not a plain
/// constant tree is warned; a parameter that reaches a condition through a variable is not.
#[test]
fn conditions_that_read_an_unknown_parameter_are_warned_where_they_can_be_seen() {
    let src = fs::read_to_string(crate_dir().join("tests/rtl/cond_unknown_compound.sv")).unwrap();
    let at = |needle: &str, skip: usize, len: usize| {
        let p = u32::try_from(src.find(needle).unwrap() + skip).unwrap();
        (p, p + u32::try_from(len).unwrap())
    };
    let w = warnings("cond_unknown_compound", "UnknownCondition");
    let want = [
        (
            "the condition `en && Cfg` of this `if` reads the parameter `Cfg` = 1'bx, an unknown \
             value; an unknown condition is false (IEEE 1800-2023 12.4), so the branch is taken \
             only where the condition is a known 1",
            at("if (en && Cfg)", 4, 9),
        ),
        (
            "the parameter `Cfg` of this `if` is 1'bx, an unknown value, so the condition is \
             false and the else branch is taken (IEEE 1800-2023 12.4)",
            at("if (Cfg &&& 1'b1)", 4, 3),
        ),
        (
            "the parameter `Cfg` of this generate `if` is 1'bx, an unknown value, so the \
             condition is false and the else branch is taken (IEEE 1800-2023 27.5)",
            at("else if (Cfg) begin : g_cfg2", 9, 3),
        ),
        (
            "the condition `Cfg inside {1'b1}` of this generate `if` is 1'bx, an unknown value, \
             so the condition is false and the else branch is taken (IEEE 1800-2023 27.5)",
            at("if (Cfg inside", 4, 17),
        ),
    ];
    assert_eq!(w.len(), want.len(), "{w:?}");
    for (got, (msg, span)) in w.iter().zip(want) {
        assert_eq!((got.0.as_str(), got.1), (msg, span));
    }
}

/// Which unknown constants reach a condition that is not a constant: the unknown part of `==`,
/// a select of an unknown bit and `&&&` with an unknown parameter are warned, with the part that
/// reaches the condition named; wildcards (`==?`, `!=?`, `inside`), a known select of an unknown
/// parameter, `===`, a conjunction that a known 0 decides and a value with a known 1 bit as an
/// operand of `&&` are quiet.
#[test]
fn only_the_unknown_bits_that_reach_a_condition_are_warned() {
    let src = fs::read_to_string(crate_dir().join("tests/rtl/cond_unknown_reach.sv")).unwrap();
    let at = |needle: &str, skip: usize, len: usize| {
        let p = u32::try_from(src.find(needle).unwrap() + skip).unwrap();
        (p, p + u32::try_from(len).unwrap())
    };
    let tail = ", an unknown value; an unknown condition is false (IEEE 1800-2023 12.4), so \
                the branch is taken only where the condition is a known 1";
    let want = [
        (
            format!(
                "the condition `en && (a == Pat)` of this `if` reads the parameter `Pat` = 4'b1x0x{tail}"
            ),
            at("if (en && (a == Pat))", 4, 16),
        ),
        (
            format!(
                "the condition `en && Pat[0]` of this `if` reads the value `Pat[0]` = 1'bx{tail}"
            ),
            at("if (en && Pat[0])", 4, 12),
        ),
        (
            format!("the condition `Cfg` of this `if` reads the parameter `Cfg` = 1'bx{tail}"),
            at("if (Cfg &&& en)", 4, 3),
        ),
        (
            format!(
                "the condition `en || (a == Pat)` of this `if` reads the parameter `Pat` = 4'b1x0x{tail}"
            ),
            at("if (en || (a == Pat))", 4, 16),
        ),
        (
            format!(
                "the condition `en && (a != Pat)` of this `if` reads the parameter `Pat` = 4'b1x0x{tail}"
            ),
            at("if (en && (a != Pat))", 4, 16),
        ),
        (
            format!(
                "the condition `en && !(a == Pat)` of this `if` reads the parameter `Pat` = 4'b1x0x{tail}"
            ),
            at("if (en && !(a == Pat))", 4, 17),
        ),
        (
            format!(
                "the condition `!(en && Cfg)` of this `if` reads the parameter `Cfg` = 1'bx{tail}"
            ),
            at("if (!(en && Cfg))", 4, 12),
        ),
        (
            format!(
                "the condition `(en && Cfg) || (!en && Cfg)` of this `if` reads the parameter `Cfg` = 1'bx{tail}"
            ),
            at("if ((en && Cfg) ||", 4, 27),
        ),
        (
            format!(
                "the condition `en && (a < Pat)` of this `if` reads the parameter `Pat` = 4'b1x0x{tail}"
            ),
            at("if (en && (a < Pat))", 4, 15),
        ),
        (
            format!(
                "the condition `(en && Cfg) || (a < Pat)` of this `if` reads the parameter `Cfg` = 1'bx{tail}"
            ),
            at("if ((en && Cfg) || (a < Pat))", 4, 24),
        ),
        (
            format!(
                "the condition `(en && Cfg) || (a < Pat)` of this `if` reads the parameter `Pat` = 4'b1x0x{tail}"
            ),
            at("if ((en && Cfg) || (a < Pat))", 4, 24),
        ),
        (
            format!(
                "the condition `(a != Pat) || (a < Pat)` of this `if` reads the parameter `Pat` = 4'b1x0x{tail}"
            ),
            at("if ((a != Pat) || (a < Pat))", 4, 23),
        ),
    ];
    let w = warnings("cond_unknown_reach", "UnknownCondition");
    assert_eq!(w.len(), want.len(), "{w:?}");
    for (got, (msg, span)) in w.iter().zip(want) {
        assert_eq!((got.0.as_str(), got.1), (msg.as_str(), span));
    }
    // Quiet: no warning covers these conditions.
    for quiet in [
        "a ==? Pat",
        "a !=? Pat",
        "a inside {Pat}",
        "en && Pat[3]",
        "Cfg === 1'bx",
        "1'b0 && Cfg",
        "if (en && Pat)",
    ] {
        let p = u32::try_from(src.find(quiet).unwrap()).unwrap();
        assert!(!w.iter().any(|(_, (s, e))| *s <= p && p < *e), "{quiet}");
    }
}

/// A plain `case` on a constant selector with x or z bits is warned at the selector (IEEE
/// 1800-2023 12.5), with its value.
#[test]
fn a_case_on_an_unknown_selector_is_warned_at_the_selector() {
    let src = fs::read_to_string(crate_dir().join("tests/rtl/case_xz_selector.sv")).unwrap();
    let tail = ", a value with x or z bits; the case equality of IEEE 1800-2023 12.5 matches \
                only an item with the same bits, otherwise the default is taken";
    let mut want = Vec::new();
    for (p, _) in src.match_indices("case (") {
        let sel: String = src[p + 6..].chars().take_while(|c| *c != ')').collect();
        let text = if sel == "SelZ" { "4'b1z00" } else { "4'b1x0x" };
        let at = u32::try_from(p + 6).unwrap();
        want.push((
            format!("the selector `{sel}` of this `case` is {text}{tail}"),
            (at, at + u32::try_from(sel.len()).unwrap()),
        ));
    }
    assert_eq!(want.len(), 4);
    assert_eq!(warnings("case_xz_selector", "UnknownCaseSelector"), want);
    // casez, casex and the other cases raise none.
    for case in [
        "case_xz_wild",
        "cond_unknown_if",
        "cond_unknown_compound",
        "static_case_xz",
    ] {
        assert!(warnings(case, "UnknownCaseSelector").is_empty(), "{case}");
    }
}

/// A value with x or z bits that becomes a two-state object is warned with the object, the
/// value and the place of the value: a parameter of a package, a local parameter, a variable
/// with an initial value, an assignment and a parameter that an instance overrides. A
/// four-state parameter or variable raises nothing.
#[test]
fn an_unknown_value_converted_to_a_two_state_object_is_warned() {
    let src = fs::read_to_string(crate_dir().join("tests/rtl/two_state_x.sv")).unwrap();
    let at = |needle: &str, skip: usize| {
        let p = u32::try_from(src.find(needle).unwrap() + skip).unwrap();
        (p, p + 4)
    };
    let at2 = |needle: &str, skip: usize| {
        let p = u32::try_from(src.find(needle).unwrap() + skip).unwrap();
        (p, p + 2)
    };
    let tail = "takes the unknown value 1'bx; its unknown bits become 0 (IEEE 1800-2023 6.11.2)";
    let want = [
        ("the two-state parameter `K`", at("K = 1'bX", 4)),
        ("the two-state parameter `L`", at("L = 1'bX", 4)),
        ("the two-state variable `v`", at("v = 1'bx", 4)),
        ("the assignment to the two-state `q`", at("q = 1'bx", 4)),
        ("the two-state overridden parameter `P`", at(".P(1'bx)", 3)),
        // One warning for each assignment, procedural, nonblocking or continuous.
        ("the assignment to the two-state `q2`", at("q2 = 1'bx", 5)),
        ("the assignment to the two-state `qn`", at2("qn <= 'x", 6)),
    ];
    let conv = |kind: &str, text: &str, ty: &str, val: &str| {
        format!(
            "the {kind} conversion of `{text}` to the two-state type `{ty}` takes the unknown \
             value {val}; its unknown bits become 0 (IEEE 1800-2023 6.11.2)"
        )
    };
    // Conversions that no declaration or assignment target reports: the returned value of a
    // function, a port connection, an explicit cast and the argument of a call.
    let conversions = [
        (
            conv("implicit", "1'bx", "bit", "1'bx"),
            at("return 1'bx", 7),
        ),
        (conv("implicit", "1'bx", "bit", "1'bx"), at(".c(1'bx)", 3)),
        (
            conv("explicit", "(4'bx)", "int", "4'bxxxx"),
            at("int'(4'bx)", 5),
        ),
        (
            conv("implicit", "1'bx", "bit", "1'bx"),
            at("two_state_arg(1'bx", 14),
        ),
        // The initial value of a variable that a procedure declares.
        (
            conv("implicit", "1'bx", "bit", "1'bx"),
            at("bit b = 1'bx", 8),
        ),
    ];
    let w = warnings("two_state_x", "UnknownToTwoState");
    assert_eq!(w.len(), want.len() + conversions.len(), "{w:?}");
    let mut all: Vec<(String, (u32, u32))> = want
        .into_iter()
        .map(|(subject, span)| (format!("{subject} {tail}"), span))
        .collect();
    all.extend(conversions);
    all.sort_by_key(|(_, span)| *span);
    for (got, (msg, span)) in w.iter().zip(all) {
        assert_eq!(got.0, msg);
        assert_eq!(got.1, span);
    }
    // Nothing else reads x into a two-state object: the cases of the conditions raise none.
    for case in [
        "cond_unknown_if",
        "cond_unknown_compound",
        "cond_defined_if",
    ] {
        assert!(warnings(case, "UnknownToTwoState").is_empty(), "{case}");
    }
}

/// A hierarchical name into another instance, down or up, in logic that is synthesised is an
/// error of the worker with the path in the message (`RTL0416`), not a construct record.
#[test]
fn a_hierarchical_reference_into_an_instance_names_its_path() {
    use craft_frontend::exchange::model::DiagSeverity;
    let (sev, msg) = diag("hier_ref_down", "HierarchicalReference").expect("the error");
    assert_eq!(sev, DiagSeverity::Error);
    assert!(msg.contains("`u.q`"), "{msg}");
    let (sev, msg) = diag("hier_ref_up", "HierarchicalReference").expect("the error");
    assert_eq!(sev, DiagSeverity::Error);
    assert!(msg.contains("`^.hier_ref_up.s`"), "{msg}");
    for case in ["hier_ref_down", "hier_ref_up"] {
        assert!(
            !fixture(case)
                .constructs
                .iter()
                .any(|c| c.name == "hierarchical name"),
            "{case}"
        );
    }
}

/// The same name in an assertion, an `initial` or `final` procedure or the arguments of a system
/// task raises nothing: those are ignored, with their records, and not read.
#[test]
fn a_hierarchical_reference_in_ignored_code_raises_nothing() {
    assert!(diag("hier_ref_ignored", "HierarchicalReference").is_none());
    let names: Vec<_> = fixture("hier_ref_ignored")
        .constructs
        .into_iter()
        .map(|c| c.name)
        .collect();
    for want in [
        "assert property",
        "immediate assert",
        "initial",
        "final",
        "$display",
    ] {
        assert!(
            names.iter().any(|n| n == want),
            "no record `{want}`: {names:?}"
        );
    }
    assert!(!names.iter().any(|n| n == "hierarchical name"), "{names:?}");
}

/// A member of an interface instance of the module is a variable of the module: no error for a
/// read into another instance, no construct record, and the variable is named after the
/// instance.
#[test]
fn an_interface_member_is_a_variable_of_the_module() {
    assert!(diag("hier_ref_interface", "HierarchicalReference").is_none());
    let ex = fixture("hier_ref_interface");
    assert!(ex.constructs.is_empty(), "{:?}", ex.constructs);
    let top = ex.modules.last().expect("the top");
    let names: Vec<&str> = top.vars.iter().map(|v| v.name.as_str()).collect();
    assert!(names.contains(&"i.v"), "{names:?}");
}

/// The signals of a modport are the ports of the module, in the order of the modport, with the
/// direction of the modport; an instance connects each of them, and the interface instance of
/// the top is a set of variables named after it.
#[test]
fn interface_ports_are_flattened_to_the_signals_of_the_modport() {
    let ex = fixture("iface_basic");
    assert!(ex.constructs.is_empty(), "{:?}", ex.constructs);
    let ports = |def: &str| -> Vec<(String, String)> {
        let m = ex.modules.iter().find(|m| m.def == def).expect(def);
        m.ports
            .iter()
            .map(|p| (p.name.clone(), format!("{:?}", p.dir)))
            .collect()
    };
    let pair = |n: &str, d: &str| (n.to_owned(), d.to_owned());
    assert_eq!(
        ports("iface_basic_src"),
        [
            pair("clk", "In"),
            pair("d", "In"),
            pair("v", "In"),
            pair("bus.valid", "Out"),
            pair("bus.data", "Out"),
            pair("bus.ready", "In"),
        ]
    );
    assert_eq!(
        ports("iface_basic_snk"),
        [
            pair("bus.valid", "In"),
            pair("bus.data", "In"),
            pair("bus.ready", "Out"),
            pair("q", "Out"),
            pair("got", "Out"),
        ]
    );
    let top = ex.modules.last().expect("the top");
    let names: Vec<&str> = top.vars.iter().map(|v| v.name.as_str()).collect();
    for want in ["b.clk", "b.valid", "b.ready", "b.data"] {
        assert!(names.contains(&want), "{want} not in {names:?}");
    }
    // One connection for each port of the callee, an interface signal for each signal.
    for (inst, callee) in top.insts.iter().zip(["iface_basic_src", "iface_basic_snk"]) {
        let m = &ex.modules[inst.module.expect("module") as usize];
        assert_eq!(m.def, callee);
        assert_eq!(inst.conns.len(), m.ports.len(), "{callee}");
        assert!(inst.conns.iter().all(Option::is_some), "{callee}");
    }
}

/// The elements of an interface array port are `ch[0].v`, `ch[1].v` and so on, in the order of
/// the elements, each with the signals of the modport.
#[test]
fn interface_array_ports_have_one_port_per_element_and_signal() {
    let ex = fixture("iface_array");
    assert!(ex.constructs.is_empty(), "{:?}", ex.constructs);
    let rx = ex
        .modules
        .iter()
        .find(|m| m.def == "iface_array_rx")
        .expect("rx");
    let names: Vec<&str> = rx.ports.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(names, ["ch[0].v", "ch[0].d", "ch[1].v", "ch[1].d", "sum"]);
    let top = ex.modules.last().expect("the top");
    let vars: Vec<&str> = top.vars.iter().map(|v| v.name.as_str()).collect();
    for want in ["bus[0].v", "bus[0].d", "bus[1].v", "bus[1].d"] {
        assert!(vars.contains(&want), "{want} not in {vars:?}");
    }
}

/// Two instances of an interface with different parameters give two modules of each module
/// that has a port of it, and a parameter read through the port is a constant.
#[test]
fn interface_parameters_split_the_modules_and_fold() {
    let ex = fixture("iface_pass");
    assert!(ex.constructs.is_empty(), "{:?}", ex.constructs);
    for def in ["iface_pass_leaf", "iface_pass_mid", "iface_pass_mon"] {
        let n = ex.modules.iter().filter(|m| m.def == def).count();
        assert_eq!(n, 2, "{def}");
    }
    // The interface has its own register and assignment: they run in the top.
    let top = ex.modules.last().expect("the top");
    let vars: Vec<&str> = top.vars.iter().map(|v| v.name.as_str()).collect();
    for want in ["a.r", "b.r"] {
        assert!(vars.contains(&want), "{want} not in {vars:?}");
    }
    assert_eq!(top.procs.len(), 2);
}

/// An interface port with no modport has signals with no direction, and a generic interface
/// port has no signals in its declaration: each is an error of the worker with its own name and
/// the port in the message.
#[test]
fn unsupported_interface_ports_are_errors_with_their_own_names() {
    use craft_frontend::exchange::model::DiagSeverity;
    let (sev, msg) = diag("iface_nomodport", "InterfacePortNoModport").expect("the error");
    assert_eq!(sev, DiagSeverity::Error);
    assert!(msg.contains("interface port `p` has no modport"), "{msg}");
    assert!(diag("iface_nomodport", "GenericInterfacePort").is_none());
    let (sev, msg) = diag("iface_generic", "GenericInterfacePort").expect("the error");
    assert_eq!(sev, DiagSeverity::Error);
    assert!(msg.contains("interface port `p` is generic"), "{msg}");
    assert!(diag("iface_generic", "InterfacePortNoModport").is_none());
    assert!(diag("iface_alias", "InterfacePortAlias").is_none());
    let (sev, msg) = diag("iface_of_iface", "InterfaceOfInterface").expect("the error");
    assert_eq!(sev, DiagSeverity::Error);
    assert!(
        msg.contains("interface `iface_of_iface_out` has an interface port `x`"),
        "{msg}"
    );
    // slang itself refuses an array port connected to an array of another size.
    let (sev, _) = diag("iface_mismatch", "PortConnDimensionsMismatch").expect("slang's error");
    assert_eq!(sev, DiagSeverity::Error);
}

/// The elements of an interface array and of a module instance array are named by their declared
/// index, whatever the direction of the range, and the elements of a connection go to the
/// elements of an array port by position, left to left (IEEE 1800-2023 23.3.3.5, page 748).
#[test]
fn array_elements_are_named_by_their_declared_index() {
    use craft_frontend::exchange::model::Expr;
    let ex = fixture("iface_desc");
    assert!(ex.constructs.is_empty(), "{:?}", ex.constructs);
    let top = ex.modules.last().expect("the top");
    let name_of = |e: u32| match &top.exprs[e as usize] {
        Expr::Ref { var, .. } => top.vars[*var as usize].name.clone(),
        other => format!("{other:?}"),
    };
    let conns = |inst: &str| -> Vec<(String, String)> {
        let i = top.insts.iter().find(|i| i.name == inst).expect(inst);
        let callee = &ex.modules[i.module.expect("module") as usize];
        callee
            .ports
            .iter()
            .zip(&i.conns)
            .map(|(p, c)| (p.name.clone(), name_of(c.expect("connected"))))
            .collect()
    };
    let pair = |a: &str, b: &str| (a.to_owned(), b.to_owned());
    // `a[0:1]` goes to `p[1:0]`: the left element to the left element.
    assert_eq!(
        conns("l"),
        [
            pair("p[1].v", "a[0].v"),
            pair("p[0].v", "a[1].v"),
            pair("x", "x")
        ]
    );
    // The descending array `e[1:0]` goes to the descending port `p[1:0]` element by element;
    // reading the stored elements the other way round would swap them.
    assert_eq!(
        conns("m"),
        [
            pair("p[1].v", "e[1].v"),
            pair("p[0].v", "e[0].v"),
            pair("x", "x")
        ]
    );
    // The slice `c[1:2]` goes to `p[3:2]`.
    assert_eq!(
        conns("k"),
        [
            pair("p[3].v", "c[1].v"),
            pair("p[2].v", "c[2].v"),
            pair("x", "x")
        ]
    );
    // The elements of `d[1:0]` are `d[0]` and `d[1]`, and `d[1].v` is the one that is driven
    // by `x[1]`.
    let driver = |var: &str| {
        top.assigns
            .iter()
            .find(|a| name_of(a.lhs) == var)
            .map(|a| &top.exprs[a.rhs as usize])
            .expect(var)
    };
    assert!(matches!(driver("d[1].v"), Expr::Index { .. }));
    assert!(matches!(driver("d[0].v"), Expr::Const { .. }));
    // A module instance array: `u[1:0]` stores `u[0]` first.
    let names: Vec<&str> = top.insts.iter().map(|i| i.name.as_str()).collect();
    assert_eq!(names, ["m", "l", "k", "u[0]", "u[1]"]);
}

/// The flattened ports are escaped like variables, so a port named `p.v` and the signal `v` of
/// the interface port `p` are two ports.
#[test]
fn flattened_port_names_are_escaped() {
    let ex = fixture("iface_escape");
    let leaf = ex
        .modules
        .iter()
        .find(|m| m.def == "iface_escape_leaf")
        .expect("leaf");
    let names: Vec<&str> = leaf.ports.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(names, ["p.v", "p.x\\.y", "p\\.v", "p\\.x\\.y"]);
}

/// Two distinct interface ports of one module may connect to the same interface instance: both
/// `l0(.s(i), .m(j))` and `l1(.s(i), .m(i))` share one 5-port module shape.
#[test]
fn aliased_interface_ports_share_one_shape() {
    let ex = fixture("iface_alias_pattern");
    let leaves: Vec<usize> = ex
        .modules
        .iter()
        .filter(|m| m.def == "iface_alias_pattern_leaf")
        .map(|m| m.ports.len())
        .collect();
    assert_eq!(leaves, [5]);
    assert!(diag("iface_alias_pattern", "InterfacePortAlias").is_none());
}

/// A static variable of a procedure in an interface is named after the instance.
#[test]
fn interface_static_variables_have_the_instance_name() {
    let ex = fixture("iface_static");
    let top = ex.modules.last().expect("the top");
    let vars: Vec<&str> = top.vars.iter().map(|v| v.name.as_str()).collect();
    for want in ["a.blk.t", "b.blk.t", "a.w", "b.w"] {
        assert!(vars.contains(&want), "{want} not in {vars:?}");
    }
    assert!(!vars.iter().any(|v| v.contains("$redefined")), "{vars:?}");
}

/// A port of the interface listed in a modport, an output port of the interface and a
/// two-dimensional array of interfaces.
#[test]
fn interface_ports_and_two_dimensional_arrays_flatten() {
    let ex = fixture("iface_ports");
    assert!(ex.constructs.is_empty(), "{:?}", ex.constructs);
    let leaf = ex
        .modules
        .iter()
        .find(|m| m.def == "iface_ports_leaf")
        .expect("leaf");
    let names: Vec<&str> = leaf.ports.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(names, ["p.clk", "p.q", "d", "y"]);
    let ex = fixture("iface_array2d");
    assert!(ex.constructs.is_empty(), "{:?}", ex.constructs);
    let tx = ex
        .modules
        .iter()
        .find(|m| m.def == "iface_array2d_tx")
        .expect("tx");
    let names: Vec<&str> = tx.ports.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(
        names,
        [
            "p[0][0].v",
            "p[0][1].v",
            "p[0][2].v",
            "p[1][0].v",
            "p[1][1].v",
            "p[1][2].v",
            "x"
        ]
    );
}

/// A function of an interface is an error when a call reaches it, with a record on the call; a
/// function that nothing calls raises nothing. An interface in an interface is an error of its
/// own, and a name through a port that is an error adds no record.
#[test]
fn interface_functions_are_errors_only_when_called() {
    let ex = fixture("iface_func");
    let names: Vec<&str> = ex.constructs.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(names, ["interface task or function"]);
    let ex = fixture("iface_func_unused");
    assert!(ex.constructs.is_empty(), "{:?}", ex.constructs);
    // One error for each nested instance and definition, the array once, with its name; the
    // two instances of the interface and the names through the nested instances add nothing.
    let msgs: Vec<String> = fixture("iface_in_iface")
        .diags
        .into_iter()
        .filter(|d| d.name == "InterfaceInInterface")
        .map(|d| d.msg)
        .collect();
    assert_eq!(msgs.len(), 2, "{msgs:?}");
    assert!(msgs[0].contains("interface instance `inner`"), "{msgs:?}");
    assert!(msgs[1].contains("interface instance `pair`"), "{msgs:?}");
    let constructs = fixture("iface_in_iface").constructs;
    assert!(constructs.is_empty(), "{constructs:?}");
    for case in ["iface_nomodport", "iface_generic"] {
        assert!(fixture(case).constructs.is_empty(), "{case}");
    }
}

/// The regions between translate-off comments are not read and are counted in a note; with the
/// option off they are read, and their constructs are records.
#[test]
fn translate_off_regions_are_skipped_and_counted() {
    let on = fixture("translate_off_regions");
    assert!(on.constructs.is_empty(), "{:?}", on.constructs);
    let (_, msg) = diag("translate_off_regions", "TranslateOffApplied").expect("the note");
    assert!(msg.contains("6 regions skipped"), "{msg}");
    let off = fixture("opt_translate_off_off");
    let names: Vec<_> = off.constructs.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(names, ["string variable", "real", "$fopen"]);
    assert!(diag("opt_translate_off_off", "TranslateOffApplied").is_none());
}

/// `SYNTHESIS` is defined by default and the note lists the defines in effect; with the option
/// off the `else` branch is read.
#[test]
fn the_synthesis_define_selects_the_ifdef_branch() {
    use craft_frontend::exchange::model::{BinOp, Expr};
    let op = |case: &str| {
        fixture(case)
            .modules
            .iter()
            .flat_map(|m| m.exprs.iter())
            .find_map(|e| match e {
                Expr::Binary { op, .. } => Some(*op),
                _ => None,
            })
            .expect("a binary op")
    };
    assert_eq!(op("synthesis_define"), BinOp::And);
    assert_eq!(op("opt_synthesis_define_off"), BinOp::Or);
    let (_, msg) = diag("synthesis_define", "SynthesisDefineApplied").expect("the note");
    assert!(msg.ends_with("defines in effect: SYNTHESIS=1"), "{msg}");
    assert!(diag("opt_synthesis_define_off", "SynthesisDefineApplied").is_none());
}

/// The count of regions skipped counts the regions that were read and skipped, not the text of
/// an inactive `ifdef` branch: a region inside the inactive branch is not counted, the one in
/// the active branch is, whichever branch that is.
#[test]
fn an_inactive_branch_adds_no_skipped_region() {
    for case in [
        "translate_off_ifdef",
        "opt_translate_off_ifdef_nosyn",
        "translate_off_ifdef_col0",
    ] {
        let (_, msg) = diag(case, "TranslateOffApplied").expect("the note");
        assert!(msg.contains(": 1 region skipped"), "{case}: {msg}");
        assert!(diag(case, "UnclosedTranslateOff").is_none(), "{case}");
    }
}

/// A start comment with no end comment is slang's error `UnclosedTranslateOff`; a start comment
/// inside a region is skipped text, so the region ends at the first end comment; a region that
/// spans a module boundary leaves text that is not two modules.
#[test]
fn unclosed_nested_and_crossing_regions() {
    use craft_frontend::exchange::model::DiagSeverity;
    let (sev, msg) = diag("translate_off_unclosed", "UnclosedTranslateOff").expect("the error");
    assert_eq!(sev, DiagSeverity::Error);
    assert!(msg.contains("'translate_on'"), "{msg}");
    let nested = fixture("translate_off_nested");
    assert!(
        own_diags(&nested)
            .iter()
            .all(|d| d.severity != DiagSeverity::Error)
    );
    let (_, msg) = diag("translate_off_nested", "TranslateOffApplied").expect("the note");
    assert!(msg.contains(": 1 region skipped"), "{msg}");
    let vars: Vec<_> = nested.modules[0]
        .vars
        .iter()
        .map(|v| v.name.as_str())
        .collect();
    assert_eq!(vars, ["a", "y", "alive"]);
    let (sev, msg) = diag("translate_off_modules", "UndeclaredIdentifier").expect("the error");
    assert_eq!(sev, DiagSeverity::Error);
    assert!(msg.contains("'b'"), "{msg}");
}

/// A path that stays inside the module (a generate block label, a loop generate element, the
/// name of the module itself) is a local name: no error, and the module lowers.
#[test]
fn paths_inside_the_module_are_local_names() {
    use craft_frontend::exchange::model::DiagSeverity;
    assert!(diag("hier_ref_local", "HierarchicalReference").is_none());
    assert!(
        own_diags(&fixture("hier_ref_local"))
            .iter()
            .all(|d| d.severity != DiagSeverity::Error)
    );
}

/// A write through a hierarchical name into another instance is the same error as a read.
#[test]
fn a_hierarchical_write_is_the_same_error() {
    use craft_frontend::exchange::model::DiagSeverity;
    let (sev, msg) = diag("hier_ref_write", "HierarchicalReference").expect("the error");
    assert_eq!(sev, DiagSeverity::Error);
    assert!(msg.contains("`u.x`"), "{msg}");
}

/// A path into a named block of a procedure of the same module is a local name.
#[test]
fn a_path_into_a_named_block_is_a_local_name() {
    assert!(diag("hier_ref_block", "HierarchicalReference").is_none());
    let vars: Vec<_> = fixture("hier_ref_block").modules[0]
        .vars
        .iter()
        .map(|v| v.name.clone())
        .collect();
    assert_eq!(vars, ["a", "y", "blk.v"]);
}

#[test]
fn string_only_logic_is_records_and_literals_are_constants() {
    let count = |case: &str, ctx: &str, name: &str| {
        fixture(case)
            .constructs
            .iter()
            .filter(|c| c.context == ctx && c.name == name)
            .count()
    };
    // Two declarations, three assignments and one formatting call; `$display` stays its own row.
    assert_eq!(count("string_only", "type", "string variable"), 2);
    assert_eq!(count("string_only", "statement", "string assignment"), 3);
    assert_eq!(count("string_only", "system", "string formatting"), 1);
    assert_eq!(count("string_only", "system", "$sformat"), 0);
    assert_eq!(count("string_only", "expression", "string literal"), 0);
    // A formatting call into a packed variable is the row of the call, and a string port is
    // the row of the type.
    assert_eq!(count("string_format_packed", "system", "$sformat"), 1);
    assert_eq!(
        count("string_format_packed", "system", "string formatting"),
        0
    );
    assert_eq!(count("string_port", "type", "string"), 1);
    assert_eq!(count("string_port", "type", "string variable"), 0);
    // A read of the variable is a record at the read: the declaration and the read.
    assert_eq!(count("string_read", "type", "string variable"), 2);
}
