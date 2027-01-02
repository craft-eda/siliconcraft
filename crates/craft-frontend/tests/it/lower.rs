//! Lowering of whole exchanges to goldens of the Word IR text.
//!
//! The built cases are exchanges made with the builder; their goldens are in
//! `tests/word/built/<case>.word`. The recorded cases are the exchanges in
//! `tests/exchange/<case>.json` that the real worker wrote; their goldens are in
//! `tests/word/<case>.word`.

#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    reason = "test code; operands a, b and q"
)]

use std::path::{Path, PathBuf};

use craft_api::diag::Severity;
use craft_db::Design;
use craft_frontend::exchange::build::{ExBuilder, span};
use craft_frontend::exchange::model::{BinOp, Edge, Exchange, ProcKind, UnaryOp};
use craft_frontend::exchange::read;
use craft_frontend::lower::{LowerOptions, lower};
use craft_word::{VerifyOptions, print, verify};

/// The recorded cases: the files of `tests/exchange`, which `cargo xtask frontend record` writes.
const RECORDED: [&str; 234] = [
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

/// The recorded cases without a golden, with the first error code of their lowering, or
/// `exchange:<name>` for a case whose exchange holds an error diagnostic, which the commands
/// refuse before lowering; `<name>` is the slang name of the first one.
const NO_GOLDEN: [(&str, &str); 78] = [
    ("clog2_runtime", "RTL0302"),
    ("const_xz", "RTL0201"),
    ("dpi", "RTL0302"),
    ("enum_default_pattern", "exchange:NoImplicitConversion"),
    ("ff_reset_break_signal", "RTL0262"),
    ("ff_reset_high_partial", "RTL0262"),
    ("ff_reset_if_signal", "RTL0206"),
    ("ff_reset_partial_signal", "RTL0262"),
    ("ff_reset_read_nba", "RTL0206"),
    ("ff_reset_var_signal", "RTL0206"),
    ("hier_ref_down", "exchange:HierarchicalReference"),
    ("hier_ref_up", "exchange:HierarchicalReference"),
    ("hier_ref_write", "exchange:HierarchicalReference"),
    ("iface_alias_pattern", "RTL0202"),
    ("iface_func", "RTL0302"),
    ("iface_generic", "exchange:GenericInterfacePort"),
    ("iface_in_iface", "exchange:InterfaceInInterface"),
    ("iface_mismatch", "exchange:PortConnDimensionsMismatch"),
    ("iface_nomodport", "exchange:InterfacePortNoModport"),
    ("iface_of_iface", "exchange:InterfaceOfInterface"),
    ("include_abs", "exchange:IncludeOutsideBundle"),
    ("include_abs_here", "exchange:IncludeOutsideBundle"),
    ("include_abs_nope", "exchange:IncludeOutsideBundle"),
    ("include_chain_deep", "exchange:IncludeChainTooDeep"),
    ("include_cwd_bundle", "exchange:CouldNotOpenIncludeFile"),
    ("include_cwd_cargo", "exchange:CouldNotOpenIncludeFile"),
    ("include_dev_zero", "exchange:IncludeOutsideBundle"),
    ("include_escape", "exchange:IncludeOutsideBundle"),
    ("include_loop_dot", "exchange:ExceededMaxIncludeDepth"),
    ("include_loop_dotdot", "exchange:ExceededMaxIncludeDepth"),
    ("include_macro_abs", "exchange:IncludeOutsideBundle"),
    ("include_missing", "exchange:CouldNotOpenIncludeFile"),
    ("increment_value", "RTL0302"),
    ("inside_tolerance", "RTL0302"),
    ("invalid_node", "exchange:UndeclaredIdentifier"),
    ("invalid_without_error", "exchange:InvalidWithoutError"),
    ("library_cell", "RTL0226"),
    ("library_params", "exchange:ParameterOnLibraryCell"),
    ("opt_enum_conv", "exchange:NoImplicitConversion"),
    ("loop_unbounded", "RTL0210"),
    ("opt_translate_off_off", "RTL0302"),
    ("opt_use_before_decl", "exchange:UsedBeforeDeclared"),
    (
        "positional_cell",
        "exchange:PositionalConnectionToUndefinedModule",
    ),
    ("recursive_instance", "exchange:MaxInstanceDepthExceeded"),
    ("redefinition", "exchange:Redefinition"),
    ("reversed_select_assign", "exchange:RangeSelectReversed"),
    ("reversed_select_comb", "exchange:RangeSelectReversed"),
    ("reversed_select_unpacked", "exchange:RangeSelectReversed"),
    ("reversed_select_vcs", "exchange:RangeSelectReversed"),
    ("rom_param_big", "exchange:ConstEvalExceededMaxSize"),
    ("static_init", "RTL0302"),
    ("static_output_path", "RTL0258"),
    ("static_read_first", "RTL0258"),
    ("static_result_path", "RTL0258"),
    ("static_two_calls", "RTL0258"),
    ("stream_narrow", "RTL0302"),
    ("stream_select_asc", "RTL0302"),
    ("stream_select_wide", "RTL0302"),
    ("stream_unpacked", "RTL0302"),
    ("stream_with", "RTL0302"),
    ("string_assign_expr", "RTL0302"),
    ("string_call", "RTL0302"),
    ("string_format_packed", "RTL0302"),
    ("string_incr", "RTL0302"),
    ("string_port", "RTL0302"),
    ("string_random", "RTL0302"),
    ("string_read", "RTL0302"),
    ("string_timing", "RTL0302"),
    (
        "struct_init_unsupported",
        "exchange:ConstEvalNonConstVariable",
    ),
    ("time_values", "RTL0302"),
    ("too_many_errors", "exchange:UndeclaredIdentifier"),
    ("translate_off_modules", "exchange:UndeclaredIdentifier"),
    ("translate_off_unclosed", "exchange:ExpectedToken"),
    ("tristate_var_output", "RTL0261"),
    ("unsupported_mix", "RTL0302"),
    ("unsupported_ports", "RTL0302"),
    ("unsupported_range", "RTL0302"),
    ("unsupported_rows", "RTL0302"),
];

pub(crate) fn dir() -> PathBuf {
    Path::new(crate::manifest_dir()).join("tests")
}

/// `assign y = a + b;` on 8 bits.
fn assign_add() -> Exchange {
    let mut b = ExBuilder::new();
    let t8 = b.bits(8, false, false);
    let mut m = b.module("add");
    let (a, bb) = (m.input("a", t8), m.input("b", t8));
    let y = m.output("y", t8);
    let (ra, rb) = (m.refv(a), m.refv(bb));
    let sum = m.binary(BinOp::Add, ra, rb);
    let ly = m.refv(y);
    m.assign(ly, sum);
    m.done();
    b.finish(&[0])
}

/// `assign y = s ? a : b;` on 4 bits.
fn cond_mux() -> Exchange {
    let mut b = ExBuilder::new();
    let (t1, t4) = (b.bits(1, false, false), b.bits(4, false, false));
    let mut m = b.module("mux");
    let s = m.input("s", t1);
    let (a, bb) = (m.input("a", t4), m.input("b", t4));
    let y = m.output("y", t4);
    let (rs, ra, rb) = (m.refv(s), m.refv(a), m.refv(bb));
    let c = m.cond(rs, ra, rb);
    let ly = m.refv(y);
    m.assign(ly, c);
    m.done();
    b.finish(&[0])
}

/// `always_ff @(posedge clk or negedge rst_n) if (!rst_n) q <= 0; else q <= d;`
fn ff_async_reset() -> Exchange {
    let mut b = ExBuilder::new();
    let (t1, t4) = (b.bits(1, false, false), b.bits(4, false, false));
    let mut m = b.module("ff");
    let clk = m.input("clk", t1);
    let rst_n = m.input("rst_n", t1);
    let d = m.input("d", t4);
    let q = m.output("q", t4);
    let r = m.refv(rst_n);
    let not = m.unary(UnaryOp::Lnot, r);
    let zero = m.konst(t4, "0");
    let lq = m.refv(q);
    let reset = m.stmt_assign(lq, zero, true);
    let rd = m.refv(d);
    let lq = m.refv(q);
    let next = m.stmt_assign(lq, rd, true);
    let body = m.stmt_if(not, reset, Some(next));
    let (ck, rs) = (m.refv(clk), m.refv(rst_n));
    m.proc_events(
        ProcKind::AlwaysFf,
        &[(Edge::Pos, ck), (Edge::Neg, rs)],
        body,
    );
    m.done();
    b.finish(&[0])
}

/// `always_ff @(posedge clk) q <= d;` on 4 bits, with `(* keep *)` on `q` when `keep` is set.
fn ff_keep(keep: bool) -> Exchange {
    ff_keep_on(keep, false)
}

/// As [`ff_keep`], with `(* keep *)` on the input `d` too when `keep_input` is set: a signal
/// that no register holds.
fn ff_keep_on(keep: bool, keep_input: bool) -> Exchange {
    let mut b = ExBuilder::new();
    let (t1, t4) = (b.bits(1, false, false), b.bits(4, false, false));
    let mut m = b.module("ff");
    let clk = m.input("clk", t1);
    let d = m.input("d", t4);
    let q = m.output("q", t4);
    if keep {
        m.set_keep(q);
    }
    if keep_input {
        m.set_keep(d);
    }
    let rd = m.refv(d);
    let lq = m.refv(q);
    let body = m.stmt_assign(lq, rd, true);
    let ck = m.refv(clk);
    m.proc_events(ProcKind::AlwaysFf, &[(Edge::Pos, ck)], body);
    m.done();
    b.finish(&[0])
}

#[test]
fn keep_on_a_variable_is_the_keep_flag_of_its_register() {
    let kept = lowered_text(&ff_keep(true), &[]);
    let plain = lowered_text(&ff_keep(false), &[]);
    let reg = |t: &str| {
        t.lines()
            .find(|l| l.contains("= reg "))
            .unwrap_or_else(|| panic!("no register in {t}"))
            .to_owned()
    };
    assert!(reg(&kept).contains(" keep"), "{kept}");
    assert!(!reg(&plain).contains("keep"), "{plain}");
    assert_eq!(reg(&kept).replace(" keep", ""), reg(&plain));
}

/// `keep` on a signal that no register holds has no effect: the note `RTL0276` names the signal;
/// the register that is kept raises nothing.
#[test]
fn keep_on_a_signal_that_no_register_holds_is_a_note() {
    let note = |ex: &Exchange| -> Vec<String> {
        let l = lower(ex, &LowerOptions::defaults(), None).unwrap_or_else(|d| panic!("{d:#?}"));
        l.diags
            .iter()
            .filter(|d| d.code().as_str() == "RTL0276")
            .map(|d| d.message.clone())
            .collect()
    };
    assert_eq!(note(&ff_keep(true)), Vec::<String>::new());
    assert_eq!(note(&ff_keep(false)), Vec::<String>::new());
    let got = note(&ff_keep_on(true, true));
    assert_eq!(got.len(), 1, "{got:?}");
    assert!(
        got[0].starts_with("`d` is declared with `keep`"),
        "{}",
        got[0]
    );
}

/// The recorded cases whose Word IR makes the verifier raise a diagnostic, with its code: the
/// select of a `unique` that no decode proves one-hot is assumed (`WRD0110`). Every other golden
/// case verifies with no diagnostic at all.
const VERIFIER_DIAGS: &[(&str, &str)] = &[
    ("unique_case_no_match", "WRD0110"),
    ("unique_if_overlap", "WRD0110"),
];

/// The Word IR text of a lowering that must verify clean, except for the verifier diagnostics
/// with the codes in `allowed`.
fn lowered_text(ex: &Exchange, allowed: &[&str]) -> String {
    let l = lower(ex, &LowerOptions::defaults(), None).unwrap_or_else(|d| panic!("{d:#?}"));
    assert!(
        l.diags.iter().all(|d| d.severity() != Severity::Error),
        "{:?}",
        l.diags
    );
    let report = verify(
        &l.ir,
        &Design::new().dp_regions,
        &VerifyOptions::structural(0),
    );
    let mut codes: Vec<&str> = report.diags.iter().map(|d| d.code().as_str()).collect();
    codes.sort_unstable();
    codes.dedup();
    assert_eq!(codes, allowed, "{:?}", report.diags);
    print(&l.ir, &Design::new())
}

fn golden(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_else(|e| panic!("no golden {}: {e}", path.display()))
}

#[test]
fn built_cases_lower_to_golden() {
    let cases: [(&str, Exchange); 3] = [
        ("assign_add", assign_add()),
        ("cond_mux", cond_mux()),
        ("ff_async_reset", ff_async_reset()),
    ];
    for (name, ex) in cases {
        let path = dir().join(format!("word/built/{name}.word"));
        assert_eq!(lowered_text(&ex, &[]), golden(&path), "{name}");
    }
}

/// The recorded exchange of `name`.
pub(crate) fn recorded(name: &str) -> Exchange {
    let bytes = std::fs::read(dir().join(format!("exchange/{name}.json"))).unwrap();
    read(&bytes).unwrap_or_else(|d| panic!("{name}: {d:?}"))
}

/// The sorted file stems of `sub` below `tests` with the extension `ext`.
fn stems(sub: &str, ext: &str) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(dir().join(sub))
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == ext))
        .map(|p| p.file_stem().unwrap().to_str().unwrap().to_owned())
        .collect();
    v.sort();
    v
}

#[test]
fn recorded_cases_lower_to_golden() {
    assert_eq!(
        stems("exchange", "json"),
        RECORDED,
        "the recorded cases changed: run `cargo xtask frontend record` and update RECORDED"
    );
    let with_golden: Vec<&str> = RECORDED
        .iter()
        .copied()
        .filter(|n| !NO_GOLDEN.iter().any(|(c, _)| c == n))
        .collect();
    // No golden without an exchange, and none for a case that does not lower.
    assert_eq!(
        stems("word", "word"),
        with_golden,
        "orphan or missing goldens"
    );
    for name in with_golden {
        let path = dir().join(format!("word/{name}.word"));
        let allowed: Vec<&str> = VERIFIER_DIAGS
            .iter()
            .filter(|(c, _)| *c == name)
            .map(|(_, code)| *code)
            .collect();
        let text = lowered_text(&recorded(name), &allowed);
        if std::env::var_os("SC_BLESS").is_some() {
            std::fs::write(&path, &text).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
            continue;
        }
        assert_eq!(text, golden(&path), "{name}");
    }
}

/// The lines of the text that define a register: `(id, op text, type)`.
fn regs_of(text: &str) -> Vec<(String, String, String)> {
    text.lines()
        .filter_map(|l| {
            let (id, rest) = l.trim().split_once(" = ")?;
            let (op, tail) = rest.split_once(" : ")?;
            op.starts_with("reg ").then(|| {
                let ty = tail.split(" loc ").next().unwrap_or("");
                (id.to_owned(), op.to_owned(), ty.to_owned())
            })
        })
        .collect()
}

/// The one register of a case, its id, the id of its data and its type; the register is of the
/// array type `ty` and the text has no cast of an array to its flat form that feeds a register.
fn the_array_register(case: &str, ty: &str) -> (String, String, String) {
    let text = lowered_text(&recorded(case), &[]);
    let regs = regs_of(&text);
    assert_eq!(regs.len(), 1, "{case}: {regs:#?}\n{text}");
    let (q, op, rty) = &regs[0];
    assert_eq!(rty, ty, "{case}: the register is not of array type\n{text}");
    // `reg "name" %clk, %data [rst async %sig, %value]`
    let data = op
        .split_once(", ")
        .and_then(|(_, r)| r.split(' ').next())
        .unwrap_or_else(|| panic!("{op}"))
        .to_owned();
    (text, q.clone(), data)
}

/// The operands of `mux %c, %t, %f` as `(c, t, f)`.
fn mux_of(text: &str, id: &str) -> (String, String, String) {
    let d = defn(text, id);
    let args = d
        .strip_prefix("mux ")
        .unwrap_or_else(|| panic!("{id} is `{d}`, not a mux"));
    let v: Vec<&str> = args.split(", ").collect();
    assert_eq!(v.len(), 3, "{d}");
    (v[0].to_owned(), v[1].to_owned(), v[2].to_owned())
}

/// Every `array_inject` of the text writes into the array `q` itself, and the hold of the
/// register is `q`: `mux(we, inject, q)`.
fn assert_hold_of_a_write(text: &str, q: &str, data: &str) -> String {
    let (_, written, held) = mux_of(text, data);
    assert_eq!(held, *q, "the hold is not the register\n{text}");
    assert!(
        defn(text, &written).starts_with(&format!("array_inject {q}, ")),
        "{}\n{text}",
        defn(text, &written)
    );
    written
}

/// No cast of an array to its flat form and back: the reads go to the register itself.
fn assert_no_casts(text: &str) {
    assert!(
        !text.lines().any(|l| l.contains(" = bitcast ")),
        "a cast is left:\n{text}"
    );
}

/// An unpacked array that a clocked block writes by a computed index is one register of array
/// type that holds through its own output (`mux(we, array_inject(q, i, d), q)`), and the read
/// is `array_get` of the register.
#[test]
fn a_register_file_is_one_register_of_array_type_that_holds_as_itself() {
    let (text, q, data) = the_array_register("array_reg_file", "!array<4 x i8>");
    assert!(text.contains("reg \"mem[0:3][7:0]\" "), "{text}");
    assert_hold_of_a_write(&text, &q, &data);
    assert!(
        text.lines()
            .any(|l| l.contains(&format!("= array_get {q}, "))),
        "the read does not go to the register\n{text}"
    );
    assert_no_casts(&text);
}

/// Two `always` procedures that write one memory at the same edge: the second reads the memory
/// from before the edge, not the nonblocking write of the first, and its write is the outer one,
/// so it wins where both write one element.
#[test]
fn merged_memory_procedures_read_the_register_and_the_later_one_wins() {
    let (text, q, data) = the_array_register("array_reg_ports", "!array<4 x i8>");
    let inject = |id: &str| -> Vec<String> {
        let d = defn(&text, id);
        let args = d
            .strip_prefix("array_inject ")
            .unwrap_or_else(|| panic!("{id} is `{d}`, not an array_inject\n{text}"));
        args.split(", ").map(str::to_owned).collect()
    };
    let later = inject(&data);
    let read = defn(&text, &later[2]);
    assert!(
        read.starts_with(&format!("array_get {q}, ")),
        "the second procedure reads `{read}`, not the register\n{text}"
    );
    let first = inject(&later[0]);
    assert_eq!(first[0], q, "{text}");
    assert!(
        text.contains(&format!("{} = input \"x\" ", first[2])),
        "the inner write is not the one of the first procedure\n{text}"
    );
}

/// An asynchronous reset of the whole array is an array constant, and the hold is the register.
#[test]
fn an_async_reset_of_an_array_is_a_constant_of_array_type() {
    let (text, q, data) = the_array_register("array_reg_async", "!array<4 x i8>");
    let op = regs_of(&text).remove(0).1;
    let Some((_, value)) = op
        .split_once(" rst async ")
        .and_then(|(_, r)| r.split_once(", "))
    else {
        panic!("no async reset in `{op}`");
    };
    let value = value.to_owned();
    let line = text
        .lines()
        .find(|l| l.trim().starts_with(&format!("{value} = const ")))
        .unwrap_or_else(|| panic!("the reset value {value} is not a constant\n{text}"));
    assert!(line.contains(" : !array<4 x i8>"), "{line}");
    assert_hold_of_a_write(&text, &q, &data);
    assert_no_casts(&text);
}

/// A synchronous reset is a branch of the data; the register still holds as itself.
#[test]
fn a_sync_reset_of_an_array_register_keeps_the_array_type_and_the_hold() {
    let (text, q, data) = the_array_register("array_reg_sync", "!array<4 x i8>");
    assert!(!text.contains(" rst "), "{text}");
    let (_, inner, held) = mux_of(&text, &data);
    assert_eq!(held, q, "{text}");
    // The branch of the reset and the write are one `mux` of arrays.
    let (_, reset, write) = mux_of(&text, &inner);
    for v in [&reset, &write] {
        let line = text
            .lines()
            .find(|l| l.trim().starts_with(&format!("{v} = ")))
            .unwrap_or_else(|| panic!("{v}"));
        assert!(line.contains(" : !array<4 x i8>"), "{line}");
    }
    assert!(
        defn(&text, &write).starts_with(&format!("array_inject {q}, ")),
        "{text}"
    );
}

/// A `case` with two write arms and a default that holds: both writes are injects into the
/// register, and the paths of no arm keep the register.
#[test]
fn a_case_with_two_writes_and_a_default_hold_writes_into_the_register() {
    let (text, q, data) = the_array_register("array_reg_case", "!array<4 x i8>");
    let (_, picked, held) = mux_of(&text, &data);
    assert_eq!(held, q, "{text}");
    // The arms are merged in one `onehot_mux` of the integer forms of the arrays.
    let merged = defn(&text, &picked);
    let src = merged
        .strip_prefix("bitcast ")
        .unwrap_or_else(|| panic!("{merged}"));
    assert!(defn(&text, src).starts_with("onehot_mux "), "{text}");
    let injects = text
        .lines()
        .filter(|l| l.contains(&format!("= array_inject {q}, ")))
        .count();
    assert_eq!(injects, 2, "{text}");
}

/// An array that is also read as one flat vector stays an array register: the flat reader reads
/// a cast of the register, and the hold is still the register.
#[test]
fn an_array_that_is_also_read_flat_is_still_an_array_register() {
    let (text, q, data) = the_array_register("array_reg_flat_read", "!array<4 x i8>");
    assert_hold_of_a_write(&text, &q, &data);
    assert!(
        text.lines()
            .any(|l| l.contains(&format!("= bitcast {q} : i32"))),
        "the flat reader does not read the cast of the register\n{text}"
    );
    assert!(
        text.lines()
            .any(|l| l.contains(&format!("= array_get {q}, "))),
        "{text}"
    );
}

/// A two-dimensional array is one register of the rows; a write reads the row, replaces the
/// element and injects the row.
#[test]
fn a_two_dimensional_array_is_one_register_of_rows() {
    let (text, q, data) = the_array_register("array_reg_2d", "!array<2 x i12>");
    assert!(text.contains("reg \"grid[0:1][2:0][3:0]\" "), "{text}");
    assert_hold_of_a_write(&text, &q, &data);
    assert!(
        text.lines()
            .any(|l| l.contains(&format!("= array_get {q}, "))),
        "the row is not read from the register\n{text}"
    );
}

/// A write of some bits of one element reads the element, replaces the bits and injects the
/// element; the hold is the register.
#[test]
fn a_write_of_some_bits_of_an_element_is_an_inject_of_the_element() {
    let (text, q, data) = the_array_register("array_reg_part", "!array<4 x i8>");
    let written = assert_hold_of_a_write(&text, &q, &data);
    assert!(
        text.lines()
            .any(|l| l.contains(&format!("= array_get {q}, "))),
        "the old element is not read from the register\n{text}"
    );
    // The new element is the written bits and the old upper bits.
    let inject = defn(&text, &written);
    let v = inject.rsplit(", ").next().unwrap_or("");
    assert!(defn(&text, v).starts_with("concat "), "{inject}\n{text}");
}

#[test]
fn recorded_cases_without_golden_fail_as_listed() {
    for (name, why) in NO_GOLDEN {
        let ex = recorded(name);
        if let Some(want) = why.strip_prefix("exchange:") {
            let first = ex
                .diags
                .iter()
                .find(|d| d.severity == craft_frontend::exchange::model::DiagSeverity::Error)
                .unwrap_or_else(|| panic!("{name}: the exchange holds no error diagnostic"));
            assert_eq!(first.name, want, "{name}: {}", first.msg);
            continue;
        }
        let errs = lower(&ex, &LowerOptions::defaults(), None).unwrap_err();
        let first = errs
            .iter()
            .find(|d| d.severity() == Severity::Error)
            .unwrap_or_else(|| panic!("{name}: no error in {errs:?}"));
        assert_eq!(first.code().as_str(), why, "{name}: {}", first.message);
    }
}

/// The id (`%n`) of input `inp` in the Word text.
fn input_id(text: &str, inp: &str) -> String {
    let pat = format!(" = input \"{inp}\"");
    text.lines()
        .find_map(|l| l.trim().split_once(&pat).map(|(id, _)| id.to_owned()))
        .unwrap_or_else(|| panic!("no input {inp}"))
}

/// The id of the value that output `out` drives.
fn driver(text: &str, out: &str) -> String {
    let pat = format!("output \"{out}\" ");
    text.lines()
        .find_map(|l| {
            let rest = l.trim().strip_prefix(&pat)?;
            rest.split(' ').next().map(str::to_owned)
        })
        .unwrap_or_else(|| panic!("no output {out}"))
}

/// The op of value `id` without its type and place: `mux %7, %1, %2`.
fn defn(text: &str, id: &str) -> String {
    let pat = format!("{id} = ");
    text.lines()
        .find_map(|l| {
            let rest = l.trim().strip_prefix(&pat)?;
            rest.split(" : ").next().map(str::to_owned)
        })
        .unwrap_or_else(|| panic!("no value {id}"))
}

/// Whether output `out` of the lowered recorded case is driven by the input `inp` itself.
fn output_is_input(case: &str, out: &str, inp: &str) -> bool {
    let text = lowered_text(&recorded(case), &[]);
    driver(&text, out) == input_id(&text, inp)
}

/// A condition that reads a constant with x or z bits is false where it is unknown (IEEE
/// 1800-2023 12.4): the branch is taken only where the condition is a known 1, with no
/// don't-care in the logic. `&&&` with a known 0 is the else value.
#[test]
fn an_unknown_constant_in_a_condition_is_three_valued_and_never_a_dont_care() {
    // The else value `b` is the output.
    for (case, out) in [
        ("cond_unknown_if", "y_proc"),
        ("cond_unknown_if", "y_gen"),
        ("cond_unknown_if", "y_dec"),
        ("cond_unknown_reach", "y_eq"),
        ("cond_unknown_reach", "y_lo"),
        ("cond_unknown_reach", "y_zero"),
        ("cond_unknown_reach", "y_land"),
        ("cond_unknown_reach", "y_split"),
        ("case_xz_selector", "y_def"),
        ("case_xz_selector", "y_sig"),
    ] {
        assert!(output_is_input(case, out, "b"), "{case} {out}");
    }
    // The then value `a` is the output of a known 1 bit among the x bits, and of the item of a
    // case on an unknown selector that has the same bits (and not of an item that differs in the
    // z bit only).
    assert!(output_is_input("cond_unknown_if", "y_mix", "a"));
    assert!(output_is_input("case_xz_selector", "y_hit", "a"));
    assert!(output_is_input("case_xz_selector", "y_z", "a"));
    let text = lowered_text(&recorded("cond_unknown_reach"), &[]);
    let (en, a, b) = (
        input_id(&text, "en"),
        input_id(&text, "a"),
        input_id(&text, "b"),
    );
    // `en || x` is `en`.
    assert_eq!(
        defn(&text, &driver(&text, "y_or")),
        format!("mux {en}, {a}, {b}")
    );
    // `!(en && x)` is `!en`.
    let nand = defn(&text, &driver(&text, "y_nand"));
    let (sel, rest) = nand
        .strip_prefix("mux ")
        .and_then(|r| r.split_once(", "))
        .unwrap_or_else(|| panic!("{nand}"));
    assert_eq!(rest, format!("{a}, {b}"));
    assert_eq!(defn(&text, sel), format!("not {en}"));
    // `en && (a != x bits)` is `en` and a difference of the known bits.
    let ne = defn(&text, &driver(&text, "y_ne"));
    let sel = ne
        .strip_prefix("mux ")
        .and_then(|r| r.split(',').next())
        .unwrap_or_else(|| panic!("{ne}"));
    let and = defn(&text, sel);
    let diff = and
        .strip_prefix(&format!("and {en}, "))
        .unwrap_or_else(|| panic!("{and}"));
    assert!(defn(&text, diff).starts_with("or_r "), "{and}");
    // `<` against x bits is a don't care: one in `y_opq`; in `y_opmix` and `y_dead` the whole
    // condition is lowered as it is, so each unknown part is one (the golden holds no op that a
    // three-valued part built before the walk gave up).
    assert_eq!(text.matches("undef").count(), 5, "{text}");
}

/// A field of a struct-typed parameter in an `if` condition or a `case` selector is a constant
/// (the worker sends the folded value): a variable that only a dead branch or item writes is
/// not driven by the procedure, so it is no latch and raises no `RTL0204`.
#[test]
fn a_write_in_a_dead_branch_of_a_constant_condition_drives_nothing() {
    let ex = recorded("cond_struct_param");
    let l = lower(&ex, &LowerOptions::defaults(), None).unwrap_or_else(|d| panic!("{d:#?}"));
    let latch: Vec<String> = l
        .diags
        .iter()
        .filter(|d| d.code().as_str() == "RTL0204")
        .map(|d| d.message.clone())
        .collect();
    assert_eq!(latch, Vec::<String>::new());
    let text = lowered_text(&ex, &[]);
    assert!(!text.contains("latch"), "{text}");
    assert!(output_is_input("cond_struct_param", "y", "a"), "{text}");
    // `live` is `sel` on the one live item, so `z` is a mux on `sel`.
    let (sel, a) = (input_id(&text, "sel"), input_id(&text, "a"));
    let z = defn(&text, &driver(&text, "z"));
    assert!(
        z.starts_with(&format!("mux {sel}, ")) && z.ends_with(&format!(", {a}")),
        "{z}"
    );
    // `w` takes the then branch, the default of the first case and the sure item of the second.
    let w = defn(&text, &driver(&text, "w"));
    assert!(
        w.starts_with("or ") && w.ends_with(&format!(", {a}")),
        "{w}"
    );
    // `sel && !Cfg.RVC` and `!(Cfg.RVC || sel)` are decided by the parameter (the RTL0204 check
    // above fails for `dead_and` and `dead_or` otherwise, as `seen` reads them); `v` is `a`.
    assert!(output_is_input("cond_struct_param", "v", "a"), "{text}");
}

/// The latches of the lowered text of a recorded case, and its `RTL0204` messages.
fn latches(case: &str) -> (Vec<String>, Vec<String>) {
    let ex = recorded(case);
    let l = lower(&ex, &LowerOptions::defaults(), None).unwrap_or_else(|d| panic!("{d:#?}"));
    let warned = l
        .diags
        .iter()
        .filter(|d| d.code().as_str() == "RTL0204")
        .map(|d| d.message.clone())
        .collect();
    let text = lowered_text(&ex, &[]);
    let ops = text
        .lines()
        .filter(|l| l.contains("= latch "))
        .map(str::to_owned)
        .collect();
    (ops, warned)
}

/// A case whose constant items cover every two-state value of a four-state selector, with no
/// default, assigns on every path: the lowering carries no x or z, so the selector always
/// matches an item (IEEE 1800-2023 12.5). Only `u`, whose items leave `2'b11` out, latches.
#[test]
fn a_case_that_covers_a_four_state_selector_has_no_latch() {
    let (ops, warned) = latches("case_full_four_state");
    assert_eq!(
        warned,
        [
            "this combinational procedure does not assign bits [3:0] of `u` on every path, so they become a latch"
        ]
    );
    assert_eq!(ops.len(), 1, "{ops:#?}");
}

/// A static result that a decoder `case` on a four-state selector writes in every item is
/// written on every path of the call, so the function lowers (no `RTL0258`).
#[test]
fn a_static_result_that_a_covering_case_writes_is_assigned() {
    let ex = recorded("static_case_xz");
    let l = lower(&ex, &LowerOptions::defaults(), None).unwrap_or_else(|d| panic!("{d:#?}"));
    assert!(
        l.diags.iter().all(|d| d.severity() != Severity::Error),
        "{:#?}",
        l.diags
    );
    lowered_text(&ex, &[]);
}

/// Bits that a combinational procedure leaves unassigned on some path are a latch only when
/// something reads them: `mask` and the block variable `t` are read only after they are
/// written, `ft_n` only under a dead branch, so only `held`, which `q` reads, and `part`, which
/// the procedure reads on a path that does not write it, are latches.
#[test]
fn bits_that_nothing_reads_are_no_latch() {
    let (ops, warned) = latches("latch_unread");
    assert_eq!(
        warned,
        [
            "this combinational procedure does not assign bits [3:0] of `held` on every path, so they become a latch",
            "this combinational procedure does not assign bits [3:0] of `part` on every path, so they become a latch"
        ]
    );
    assert_eq!(ops.len(), 2, "{ops:#?}");
    assert!(ops[0].contains("held"), "{ops:#?}");
    assert!(ops[1].contains("part"), "{ops:#?}");
}

/// Bits that a combinational procedure owns and assigns on no path are undriven (IEEE 1800-2023
/// 6.8): x for a four-state type, 0 for a two-state type, the initial value where the variable has
/// one. Only `hold`, which a path assigns, is a latch. The other bits of `mix` keep their drivers.
#[test]
fn bits_that_a_combinational_procedure_never_assigns_are_undriven() {
    let case = "comb_unassigned";
    let (ops, warned) = latches(case);
    assert_eq!(
        warned,
        [
            "this combinational procedure does not assign bits [0:0], [2:2] of `h` on every path, so they become a latch"
        ]
    );
    assert_eq!(ops.len(), 2, "{ops:#?}");
    assert!(ops[0].contains("= latch \"h[0]\" "), "{ops:#?}");
    assert!(ops[1].contains("= latch \"h[2]\" "), "{ops:#?}");

    // Nothing reads `unread`. A write with a computed index reads the old value of its element, with
    // `idle` (bits 1 and 4 of `resps`) and `none` (bits 1 and 3 of `h`).
    let ex = recorded(case);
    let l = lower(&ex, &LowerOptions::defaults(), None).unwrap_or_else(|d| panic!("{d:#?}"));
    let mut undriven: Vec<String> = l
        .diags
        .iter()
        .filter(|d| d.code().as_str() == "RTL0203")
        .map(|d| d.message.clone())
        .collect();
    undriven.sort();
    assert_eq!(
        undriven,
        [
            "bits [1:1], [3:3] of `h` are read and never driven; they read as don't care, as x is (IEEE 1800-2023 6.8, Table 6-7)",
            "bits [1:1], [3:3] of `pairs` are read and never driven; they read as 0 (IEEE 1800-2023 6.8, Table 6-7)",
            "bits [2:1], [5:4] of `resps` are read and never driven; they read as don't care, as x is (IEEE 1800-2023 6.8, Table 6-7)",
            "bits [3:3] of `mix` are read and never driven; they read as don't care, as x is (IEEE 1800-2023 6.8, Table 6-7)",
            "bits [3:3] of `start` are read and never driven; they read as the initial value of the variable (IEEE 1800-2023 6.8)",
        ]
    );
}

#[test]
fn a_tristate_output_that_is_a_variable_carries_the_inputs_of_its_data() {
    // `output logic y; assign y = en ? d : 'z;` twice on one bus, `d` of u0 an undriven net.
    let errs = lower(
        &recorded("tristate_var_output"),
        &LowerOptions::defaults(),
        None,
    )
    .unwrap_err();
    let errs: Vec<_> = errs
        .iter()
        .filter(|d| d.severity() == Severity::Error)
        .collect();
    assert_eq!(errs.len(), 1, "{errs:#?}");
    assert_eq!(errs[0].code().as_str(), "RTL0261");
    assert_eq!(
        errs[0].message,
        "the data of the instance `u0` at tristate_var_output.sv:407..435, one of the tri-state drivers of `bus`, reads its input port `d`, whose connection reads `b`, which can be z"
    );
    // A plain output that is a variable is never z, whatever it reads: the drivers merge.
    let l = lower(
        &recorded("tristate_var_plain"),
        &LowerOptions::defaults(),
        None,
    )
    .unwrap();
    assert!(
        l.diags.iter().any(|d| d.code().as_str() == "RTL0247"
            && d.message
                .starts_with("bits [3:0] of `bus` have 2 tri-state drivers")),
        "{:#?}",
        l.diags
    );
}

#[test]
fn recorded_unsupported_mix_gives_rtl0302_and_rtl0301() {
    let d = lower(
        &recorded("unsupported_mix"),
        &LowerOptions::defaults(),
        None,
    )
    .unwrap_err();
    let got: Vec<(&str, Severity, &str)> = d
        .iter()
        .map(|d| (d.code().as_str(), d.severity(), d.message.as_str()))
        .collect();
    let has = |code: &str, sev: Severity, text: &str| {
        got.iter()
            .any(|(c, s, m)| *c == code && *s == sev && m.starts_with(text))
    };
    assert!(
        has(
            "RTL0302",
            Severity::Error,
            "`class` in `class` is not supported"
        ),
        "{got:?}"
    );
    assert!(
        has(
            "RTL0302",
            Severity::Error,
            "`wait` in `statement` is not supported"
        ),
        "{got:?}"
    );
    assert!(has("RTL0301", Severity::Note, "ignored `"), "{got:?}");
}

/// The messages of the errors of lowering `case`.
fn error_messages(case: &str) -> Vec<(String, String)> {
    lower(&recorded(case), &LowerOptions::defaults(), None)
        .unwrap_err()
        .iter()
        .filter(|d| d.severity() == Severity::Error)
        .map(|d| (d.code().as_str().to_owned(), d.message.clone()))
        .collect()
}

#[test]
fn a_stream_form_outside_the_exchange_is_an_error_with_its_own_construct() {
    // A `with` clause: the record is the clause, not the streaming concatenation.
    let got = error_messages("stream_with");
    assert_eq!(got.len(), 1, "{got:?}");
    assert_eq!(got[0].0, "RTL0302");
    assert!(
        got[0]
            .1
            .starts_with("`stream with clause` in `expression` is not supported (1 time)"),
        "{got:?}"
    );
    // An unpacked array and an unpacked structure as operands, and an unpacked array as the
    // target of a stream source: three uses of one record, not a record of the supported row.
    let got = error_messages("stream_unpacked");
    assert_eq!(got.len(), 1, "{got:?}");
    assert_eq!(got[0].0, "RTL0302");
    assert!(
        got[0].1.starts_with(
            "`stream of an unpacked value` in `expression` is not supported (3 times)"
        ),
        "{got:?}"
    );
    assert!(!got[0].1.contains("`streaming concatenation`"), "{got:?}");
}

#[test]
fn peaks_record_the_largest_unroll() {
    let l = lower(&recorded("loops"), &LowerOptions::defaults(), None).unwrap();
    assert!(l.peaks.iterations > 0, "{:?}", l.peaks);
    let none = lower(&recorded("ops_arith"), &LowerOptions::defaults(), None).unwrap();
    assert_eq!(none.peaks.iterations, 0);
    // A limit of exactly the peak still lowers; one below it is RTL0209.
    let at = LowerOptions {
        unroll_limit: l.peaks.iterations.max(l.peaks.calls),
        ..LowerOptions::defaults()
    };
    assert!(lower(&recorded("loops"), &at, None).is_ok());
    let below = LowerOptions {
        unroll_limit: l.peaks.iterations - 1,
        ..LowerOptions::defaults()
    };
    let errs = lower(&recorded("loops"), &below, None).unwrap_err();
    assert!(
        errs.iter().any(|d| d.code().as_str() == "RTL0209"),
        "{errs:?}"
    );
}

/// The package's `--ignore-initial`, `--ignore-assertions` and `--ignore-timing` need no option
/// here: initial and final procedures, assertions and delays are ignored, each with the note
/// `RTL0301`, and what an initial procedure holds is not read (the `$fopen` in it is no error).
#[test]
fn initial_assertions_and_delays_are_ignored_with_notes() {
    let l = lower(&recorded("ignored_blocks"), &LowerOptions::defaults(), None).unwrap();
    let notes: Vec<&str> = l
        .diags
        .iter()
        .filter(|d| d.code().as_str() == "RTL0301")
        .map(|d| d.message.as_str())
        .collect();
    assert_eq!(l.diags.len(), notes.len(), "{:?}", l.diags);
    for construct in [
        "ignored `initial` in `procedure`",
        "ignored `final` in `procedure`",
        "ignored `assert property` in `verification`",
        "ignored `immediate assert` in `verification`",
        "ignored `delay #` in `statement`",
    ] {
        assert!(
            notes.iter().any(|m| m.starts_with(construct)),
            "{construct} in {notes:?}"
        );
    }
    assert!(!notes.iter().any(|m| m.contains("$fopen")), "{notes:?}");
}

/// Simulation time can change a result, so it is refused: `$time` and a time literal are
/// unsupported constructs (`RTL0302`), whatever time scale the request gives slang. A plain
/// delay is not: it is ignored with a note (the test above).
#[test]
fn simulation_time_is_refused_and_a_plain_delay_is_not() {
    let errors = lower(&recorded("time_values"), &LowerOptions::defaults(), None).unwrap_err();
    assert!(
        errors.iter().all(|d| d.code().as_str() == "RTL0302"),
        "{errors:?}"
    );
    let text = errors
        .iter()
        .map(|d| d.message.clone())
        .collect::<Vec<_>>()
        .join("\n");
    for construct in ["`$time` in `system`", "`time literal` in `expression`"] {
        assert!(text.contains(construct), "{construct} in {text}");
    }
    // The delay of `ignored_blocks` lowers: notes only, no error.
    let ok = lower(&recorded("ignored_blocks"), &LowerOptions::defaults(), None).unwrap();
    assert!(ok.diags.iter().all(|d| d.code().as_str() == "RTL0301"));
}

/// An asynchronous reset value that an operator makes of a net that a constant drives is a
/// constant: the registers reset to `~v`, `v + 3` and `v` of `v = 4'h5`. A reset value that is
/// not constant is still `RTL0206` (`ff_reset_var_signal`, `ff_reset_if_signal`).
#[test]
fn a_reset_value_through_a_constant_net_and_an_operator_is_folded() {
    let l = lower(
        &recorded("ff_reset_net_op"),
        &LowerOptions::defaults(),
        None,
    )
    .unwrap();
    let text = craft_word::print(&l.ir, &craft_db::Design::new());
    for (reg, value) in [("inv_q", "0xa"), ("sum_q", "0x8"), ("net_q", "0x5")] {
        let line = text
            .lines()
            .find(|l| l.contains(&format!("reg \"{reg}[3:0]\"")))
            .unwrap_or_else(|| panic!("no register {reg} in {text}"));
        let reset = line
            .split("rst async ")
            .nth(1)
            .unwrap_or_else(|| panic!("{line}"));
        let konst = reset
            .split(", ")
            .nth(1)
            .and_then(|r| r.split(" :").next())
            .unwrap();
        let id = konst.trim();
        let def = text
            .lines()
            .find(|l| l.trim_start().starts_with(&format!("{id} = const ")))
            .unwrap_or_else(|| panic!("{id} is no constant in {text}"));
        assert!(def.contains(&format!("const {value} : i4")), "{reg}: {def}");
    }
}

#[test]
fn unsupported_mix_fails_with_codes_and_notes() {
    let mut b = ExBuilder::new();
    b.construct("class", "class", span());
    b.construct("statement", "wait", span());
    b.construct("system", "$display", span());
    b.module("top").done();
    let ex = b.finish(&[0]);
    let d = lower(&ex, &LowerOptions::defaults(), None).unwrap_err();
    let got: Vec<(&str, &str)> = d
        .iter()
        .map(|d| (d.code().as_str(), d.message.as_str()))
        .collect();
    assert_eq!(got.len(), 3, "{got:?}");
    let has = |code: &str, text: &str| got.iter().any(|(c, m)| *c == code && m.starts_with(text));
    assert!(
        has("RTL0302", "`class` in `class` is not supported"),
        "{got:?}"
    );
    assert!(
        has("RTL0302", "`wait` in `statement` is not supported"),
        "{got:?}"
    );
    assert!(has("RTL0301", "ignored `$display` in `system`"), "{got:?}");
    let sev: Vec<_> = d
        .iter()
        .filter(|d| d.code().as_str() == "RTL0301")
        .map(craft_api::diag::Diagnostic::severity)
        .collect();
    assert_eq!(sev, [Severity::Note]);
}

/// The source text of a fixture case.
fn source(case: &str) -> String {
    std::fs::read_to_string(dir().join(format!("rtl/{case}.sv"))).unwrap()
}

/// The start offset of the first span of `d`.
fn span_start(d: &craft_api::diag::Diagnostic) -> u64 {
    match &d.locations[0] {
        craft_api::diag::Location::Span { start, .. } => *start,
        other @ craft_api::diag::Location::Object { .. } => panic!("not a span: {other:?}"),
    }
}

#[test]
fn string_only_logic_is_dropped_with_one_note_per_construct() {
    let l = lower(&recorded("string_only"), &LowerOptions::defaults(), None).unwrap();
    let notes: Vec<&str> = l
        .diags
        .iter()
        .filter(|d| d.code().as_str() == "RTL0304")
        .map(|d| d.message.as_str())
        .collect();
    assert_eq!(notes.len(), 3, "{:?}", l.diags);
    for (what, count) in [
        ("`string variable` in `type`", "2 times"),
        ("`string assignment` in `statement`", "3 times"),
        ("`string formatting` in `system`", "1 time"),
    ] {
        assert!(
            notes.iter().any(|m| m.contains(what) && m.contains(count)),
            "{what} {count}: {notes:?}"
        );
    }
    // A dropped string is a note of its own code, never the note of an ignored construct, and
    // nothing else is reported for it.
    assert!(
        l.diags.iter().all(
            |d| d.severity() != Severity::Error && !d.message.contains("`string")
                || d.code().as_str() == "RTL0304"
        ),
        "{:?}",
        l.diags
    );
}

#[test]
fn a_string_that_reaches_logic_is_an_error_at_the_read() {
    // `if (s == "go")`: the read of the variable, not its declaration, is reported.
    let src = source("string_read");
    let read = u32::try_from(src.find("s == \"go\"").unwrap()).unwrap();
    let errs = lower(&recorded("string_read"), &LowerOptions::defaults(), None).unwrap_err();
    let e: Vec<_> = errs
        .iter()
        .filter(|d| d.severity() == Severity::Error)
        .collect();
    // The read of the variable, and the literal converted to a string for the compare.
    assert_eq!(e.len(), 2, "{errs:?}");
    assert!(e.iter().all(|d| d.code().as_str() == "RTL0302"), "{e:?}");
    let var = e
        .iter()
        .find(|d| d.message.starts_with("`string variable` in `type`"))
        .unwrap_or_else(|| panic!("{e:?}"));
    assert!(
        var.message.starts_with(
            "`string variable` in `type` is not supported where its value is needed (1 time)"
        ),
        "{}",
        var.message
    );
    assert_eq!(span_start(var), u64::from(read), "{:?}", var.locations);
    assert!(
        e.iter()
            .any(|d| d.message.starts_with("`string` in `type` is not supported")),
        "{e:?}"
    );
    // The writes before the read are still dropped with notes.
    assert!(
        errs.iter().any(|d| d.code().as_str() == "RTL0304"),
        "{errs:?}"
    );
}

#[test]
fn a_string_write_that_may_have_effects_or_a_packed_target_is_not_dropped() {
    // `$sformat` into a packed variable writes bits.
    let got = error_messages("string_format_packed");
    assert_eq!(got.len(), 1, "{got:?}");
    assert_eq!(got[0].0, "RTL0302");
    assert!(
        got[0]
            .1
            .starts_with("`$sformat` in `system` is not supported (1 time)"),
        "{got:?}"
    );
    // A call of a user function in the assigned value.
    let got = error_messages("string_call");
    assert_eq!(got.len(), 2, "{got:?}");
    assert!(got.iter().all(|g| g.0 == "RTL0302"), "{got:?}");
    assert!(
        got.iter()
            .any(|g| g.1.starts_with("`string` in `type` is not supported")),
        "{got:?}"
    );
    assert!(
        got.iter().any(|g| g
            .1
            .starts_with("`string variable` in `type` is not supported where its value is needed")),
        "{got:?}"
    );
    // A string port is the interface of the module.
    let got = error_messages("string_port");
    assert_eq!(got.len(), 1, "{got:?}");
    assert!(
        got[0].1.starts_with("`string` in `type` is not supported"),
        "{got:?}"
    );
}

#[test]
fn a_string_assignment_with_effects_or_timing_is_not_dropped() {
    let has = |case: &str, text: &str| {
        let got = error_messages(case);
        assert!(!got.is_empty(), "{case}: no error");
        assert!(got.iter().all(|g| g.0 == "RTL0302"), "{case}: {got:?}");
        assert!(
            got.iter().any(|g| g.1.starts_with(text)),
            "{case}: {text}: {got:?}"
        );
    };
    // An event control inside the assignment changes the timing of what follows it.
    has(
        "string_timing",
        "`intra-assignment event control` in `statement` is not supported (1 time)",
    );
    // `$random(seed)` writes its seed.
    has(
        "string_random",
        "`string variable` in `type` is not supported where its value is needed",
    );
    // An increment among the arguments of `$swrite`.
    has(
        "string_incr",
        "`$swrite` in `system` is not supported (1 time)",
    );
    // An assignment inside the value.
    has(
        "string_assign_expr",
        "`string variable` in `type` is not supported where its value is needed",
    );
}

#[test]
fn a_nonblocking_string_write_with_a_pure_value_is_dropped_and_the_register_stays() {
    let l = lower(
        &recorded("string_nonblocking"),
        &LowerOptions::defaults(),
        None,
    )
    .unwrap();
    let notes: Vec<&str> = l
        .diags
        .iter()
        .filter(|d| d.code().as_str() == "RTL0304")
        .map(|d| d.message.as_str())
        .collect();
    assert!(
        notes
            .iter()
            .any(|m| m.contains("`string assignment` in `statement` (1 time)")),
        "{notes:?}"
    );
    assert!(
        l.diags.iter().all(|d| d.severity() != Severity::Error),
        "{:?}",
        l.diags
    );
    // The register `q` is in the lowered IR, clocked by `clk` and fed by `d`.
    let text = print(&l.ir, &Design::new());
    assert!(
        text.lines()
            .any(|ln| ln.contains("= reg \"q[3:0]\" ") && ln.contains(": i4")),
        "{text}"
    );
}

#[test]
fn partial_comb_write_of_packed_array_with_dynamic_index_lowers() {
    use craft_frontend::exchange::model::Expr;

    let mut b = ExBuilder::new();
    let t1 = b.bits(1, false, true);
    let t_i = b.bits(32, true, false);
    let t_out = b.bits_declared(14, false, true, &[[1, 0]]);
    let t_elem = b.bits(7, false, true);
    let mut m = b.module("m");
    let id_b = m.input("id_b", t1);
    let id_r = m.input("id_r", t1);
    let bv = m.input("bv", t1);
    let rv = m.input("rv", t1);
    let out = m.output("out", t_out);

    let mut stmts = Vec::new();
    for idx in ["0", "1"] {
        for lo in [1, 2] {
            let base = m.refv(out);
            let k = m.konst(t_i, idx);
            let elem = m.expr(Expr::Index {
                base,
                index: k,
                left: 1,
                right: 0,
                elem: 7,
                ty: t_elem,
                span: span(),
            });
            let fld = m.expr(Expr::Member {
                base: elem,
                lo,
                width: 1,
                ty: t1,
                span: span(),
            });
            let z = m.konst(t1, "0");
            stmts.push(m.stmt_assign(fld, z, false));
        }
    }
    for (sel_var, lo, val_var) in [(id_b, 2, bv), (id_r, 1, rv)] {
        let base = m.refv(out);
        let idx = m.refv(sel_var);
        let elem = m.expr(Expr::Index {
            base,
            index: idx,
            left: 1,
            right: 0,
            elem: 7,
            ty: t_elem,
            span: span(),
        });
        let fld = m.expr(Expr::Member {
            base: elem,
            lo,
            width: 1,
            ty: t1,
            span: span(),
        });
        let val = m.refv(val_var);
        stmts.push(m.stmt_assign(fld, val, false));
    }
    let body = m.stmt_block(&stmts);
    m.proc_comb(body);
    m.done();

    let ex = b.finish(&[0]);
    let lowered = lower(&ex, &LowerOptions::defaults(), None)
        .unwrap_or_else(|e| panic!("unexpected lowering errors: {e:#?}"));
    let report = verify(
        &lowered.ir,
        &Design::new().dp_regions,
        &VerifyOptions::structural(0),
    );
    assert!(report.diags.is_empty(), "{:#?}", report.diags);
    // No write names the other bits of an element, so nothing drives them and they are no latch.
    let warned: Vec<_> = lowered
        .diags
        .iter()
        .filter(|d| matches!(d.code().as_str(), "RTL0203" | "RTL0204"))
        .map(|d| (d.code().as_str(), d.message.as_str()))
        .collect();
    assert_eq!(
        warned,
        [(
            "RTL0203",
            "bits [0:0], [7:3], [13:10] of `out` are read and never driven; they read as z, which is a don't care here (IEEE 1800-2023 6.6)"
        )]
    );
    let text = print(&lowered.ir, &Design::new());
    assert!(!text.contains("= latch "), "{text}");
}
