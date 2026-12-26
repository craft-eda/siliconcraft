//! The Word IR of `astli` against the Word IR of the slang worker, for the recorded cases of
//! `sc-frontend`: the same ports, the same state bits and instances by name, and the same values
//! wherever the Word IR of the worker defines one.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test code")]

use sc_astli::{Failure, Options, Severity, Top, elaborate};
use sc_frontend::exchange::{self, bundle::CompilationUnit};
use sc_frontend::lower::{LowerOptions, lower};
use sc_frontend::rtl::{Rtl, RtlInput};
use sc_word::{VerifyOptions, WordIr, verify};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::sim::compare;

/// The cases that are not equal, with what is found instead. A case that the lowering of the
/// exchange refuses is not in it: there is nothing to compare with.
const EXPECTED: &[(&str, &str)] = &[
    ("arrays", "looser: 8 bits from arrays: port init_sel [0]"),
    (
        "case_xz_selector",
        "unsupported-construct: astli does not lower a `z` to hardware",
    ),
    (
        "cond_unknown_compound",
        "looser: 8 bits from cond_unknown_compound: port y_and [0]",
    ),
    (
        "cond_unknown_if",
        "looser: 4 bits from cond_unknown_if: port y_proc [0]",
    ),
    (
        "cond_unknown_reach",
        "looser: 32 bits from cond_unknown_reach: port y_eq [0]",
    ),
    ("cycle_array_inject_local", "verifier: WRD0104"),
    (
        "ff_reset_net_op",
        "unsupported-construct: astli does not lower an asynchronous reset to a value that is no constant to hardware",
    ),
    (
        "ff_reset_unique_equal",
        "unsupported-construct: astli does not lower an asynchronous reset to a value that is no constant to hardware",
    ),
    (
        "ff_reset_var_const",
        "unsupported-construct: astli does not lower an asynchronous reset to a value that is no constant to hardware",
    ),
    (
        "hier_ref_block",
        "unsupported-construct: astli does not lower what astli gives no type to hardware",
    ),
    (
        "hier_ref_down",
        "unsupported-construct: astli does not lower a name from outside its module to hardware",
    ),
    (
        "hier_ref_local",
        "unsupported-construct: astli does not lower what astli gives no type to hardware",
    ),
    (
        "hier_ref_up",
        "unsupported-construct: astli does not lower what astli gives no type to hardware",
    ),
    (
        "iface_array2d",
        "unsupported-construct: astli does not lower a name from outside its module to hardware",
    ),
    (
        "iface_mismatch",
        "shape: 6 bits from iface_mismatch: l takes p[0].a [0]",
    ),
    ("iface_pass", "unsupported: the `inout` port `p.clk`"),
    ("iface_static", "shape: 8 bits from iface_static: a.blk.t"),
    (
        "include_abs",
        "include-not-found: cannot find `/etc/hostname`",
    ),
    (
        "include_abs_here",
        "include-not-found: cannot find `/etc/hostname`",
    ),
    (
        "include_abs_nope",
        "include-not-found: cannot find `/etc/hostnope`",
    ),
    (
        "include_cwd_bundle",
        "include-not-found: cannot find `bundle.json`",
    ),
    (
        "include_cwd_cargo",
        "include-not-found: cannot find `Cargo.toml`",
    ),
    (
        "include_dev_zero",
        "include-not-found: cannot find `/dev/zero`",
    ),
    (
        "include_escape",
        "include-not-found: cannot find `../outside.svh`",
    ),
    (
        "include_loop_dot",
        "include-cycle: `./include_loop_dot.a.svh` is already open above this point",
    ),
    (
        "include_loop_dotdot",
        "include-cycle: `../inc/include_loop_dotdot.a.svh` is already open above this point",
    ),
    (
        "include_macro_abs",
        "include-not-found: cannot find `/etc/hostname`",
    ),
    (
        "include_missing",
        "include-not-found: cannot find `not_there.svh`",
    ),
    ("inout_padring", "unsupported: the `inout` port `pad_io`"),
    (
        "invalid_node",
        "undeclared-name: `undeclared_name` is not declared",
    ),
    (
        "library_params",
        "unknown-definition: no module, interface or program is called `BUF_X1`",
    ),
    (
        "loop_dynamic_bound",
        "unsupported-construct: astli does not lower a loop that no constant ends within 65,536 turns to hardware",
    ),
    (
        "ops_arith",
        "unsupported-construct: astli does not lower this expression to hardware",
    ),
    (
        "opt_enum_conv",
        "incompatible-type: a `logic [1:0]` does not convert to `e_t`",
    ),
    (
        "opt_enum_conv_vcs",
        "incompatible-type: a `logic [1:0]` does not convert to `e_t`",
    ),
    (
        "opt_use_before_decl",
        "used-before-declaration: `w` is used before its declaration",
    ),
    (
        "opt_use_before_decl_allowed",
        "used-before-declaration: `w` is used before its declaration",
    ),
    (
        "opt_use_before_decl_outer",
        "differs: 1 bits from opt_use_before_decl_outer: port y [0]",
    ),
    (
        "positional_cell",
        "unknown-definition: no module, interface or program is called `UNKNOWN_CELL`",
    ),
    (
        "pow_loop",
        "unsupported-construct: astli does not lower this expression to hardware",
    ),
    (
        "recursive_instance",
        "endless-instance: `u` is built more than 128 levels down, so the tree may never end",
    ),
    (
        "redefinition",
        "declared-twice: `v` is declared twice in one scope",
    ),
    (
        "sign_ext_power",
        "unsupported-construct: astli does not lower this expression to hardware",
    ),
    (
        "static_generate",
        "unsupported-construct: astli does not lower a block's variable that is read before it is written to hardware",
    ),
    (
        "static_local",
        "unsupported-construct: astli does not lower a block's variable that is read before it is written to hardware",
    ),
    (
        "stream_oracle",
        "unsupported-construct: astli does not lower a name from outside its module to hardware",
    ),
    (
        "stream_oracle_b",
        "unsupported-construct: astli does not lower a name from outside its module to hardware",
    ),
    (
        "stream_oracle_c",
        "unsupported-construct: astli does not lower a name from outside its module to hardware",
    ),
    (
        "stream_ports",
        "unsupported-construct: astli does not lower a target that an index picks outside a process to hardware",
    ),
    (
        "stream_select",
        "unsupported-construct: astli does not lower this statement to hardware",
    ),
    (
        "stream_stream",
        "unsupported-construct: astli does not lower a target that an index picks outside a process to hardware",
    ),
    (
        "stream_unpack",
        "unsupported-construct: astli does not lower a target that an index picks outside a process to hardware",
    ),
    (
        "string_nonblocking",
        "not-synthesizable: a string is not synthesizable",
    ),
    (
        "string_only",
        "not-synthesizable: a string is not synthesizable",
    ),
    (
        "struct_member_init",
        "looser: 56 bits from struct_member_init: port a_out [0]",
    ),
    (
        "too_many_errors",
        "undeclared-name: `undeclared_0` is not declared",
    ),
    (
        "translate_off_modules",
        "undeclared-name: `b` is not declared",
    ),
    (
        "translate_off_unclosed",
        "unclosed-translate-off: no comment ends the region that this one starts",
    ),
    (
        "tristate",
        "unsupported-construct: astli does not lower a `z` to hardware",
    ),
    (
        "tristate_var_plain",
        "unsupported-construct: astli does not lower a `z` to hardware",
    ),
    (
        "two_state_concat",
        "unsupported-construct: astli does not lower a `z` to hardware",
    ),
    (
        "two_state_x",
        "unsupported-construct: astli does not lower a subroutine of a class or of another module to hardware",
    ),
];

fn tests_of_frontend() -> PathBuf {
    let dir = std::env::var_os("CARGO_MANIFEST_DIR").expect("the test runs under cargo");
    Path::new(&dir).join("../sc-frontend/tests")
}

fn text(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

/// The files of a folder with one of the extensions, as (name, text), sorted.
fn files(folder: &Path, extensions: &[&str]) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = std::fs::read_dir(folder)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| {
            path.extension()
                .is_some_and(|e| extensions.iter().any(|x| *x == e))
        })
        .map(|path| {
            let name = path.file_name().unwrap().to_str().unwrap().to_owned();
            (name, text(&path))
        })
        .collect();
    out.sort();
    out
}

/// Whether the case was recorded with the option `name` off.
fn is_off(case: &str, name: &str) -> bool {
    let path = tests_of_frontend().join(format!("rtl/{case}.options.json"));
    let options = std::fs::read_to_string(path);
    options.is_ok_and(|o| o.contains(&format!("\"{name}\":false")))
}

fn options(case: &str) -> Options {
    Options {
        translate_off: !is_off(case, "translate_off"),
    }
}

/// The sources of a case: `<case>.sv`, then each `<case>.*.sv`, and every header.
fn sources(case: &str) -> Rtl {
    let folder = tests_of_frontend().join("rtl");
    let main = format!("{case}.sv");
    let mut sources = vec![(main.clone(), text(&folder.join(&main)))];
    let more = files(&folder, &["sv"]).into_iter();
    sources.extend(more.filter(|(name, _)| *name != main && name.starts_with(&format!("{case}."))));
    let mut headers = files(&folder, &["svh"]);
    let inc = files(&folder.join("inc"), &["svh"]).into_iter();
    headers.extend(inc.map(|(name, text)| (format!("inc/{name}"), text)));
    let defines = if is_off(case, "synthesis_define") {
        vec![]
    } else {
        vec![("SYNTHESIS".to_owned(), None)]
    };
    Rtl::new(RtlInput {
        sources,
        headers,
        include_dirs: vec!["inc".to_owned()],
        defines,
        unit: CompilationUnit::PerFile,
    })
    .unwrap()
}

/// The first error of the verifier, which the command runs on every result.
fn refused(ir: &WordIr) -> Option<String> {
    let report = verify(
        ir,
        &sc_db::DpRegionTable::default(),
        &VerifyOptions::structural(100),
    );
    let mut errors = report
        .diags
        .iter()
        .filter(|d| d.severity() == sc_api::diag::Severity::Error);
    errors.next().map(|d| d.code().as_str().to_owned())
}

/// What the comparison of a case finds; `None` where there is nothing to compare with.
fn outcome(case: &str) -> Option<(String, usize)> {
    let path = tests_of_frontend().join(format!("exchange/{case}.json"));
    let exchange = exchange::read(&std::fs::read(path).unwrap()).unwrap();
    let reference = lower(&exchange, &LowerOptions::defaults(), None).ok()?;
    let names = exchange
        .top
        .iter()
        .map(|top| &exchange.modules[*top as usize].def);
    let tops: Vec<Top<'_>> = names
        .map(|name| Top {
            name,
            parameters: &[],
        })
        .collect();
    let found = match elaborate(&sources(case), options(case), &tops) {
        Ok(found) => found,
        Err(Failure::Sources(all)) => {
            let first = all.iter().find(|f| f.severity == Severity::Error).unwrap();
            return Some((format!("{}: {}", first.code, first.message), 0));
        }
        Err(Failure::Unsupported(all)) => {
            return Some((format!("unsupported: {}", all[0].construct), 0));
        }
        Err(other) => return Some((format!("{other:?}"), 0)),
    };
    if let Some(code) = refused(&found.ir) {
        return Some((format!("verifier: {code}"), 0));
    }
    let mut text = Vec::new();
    let mut compared = 0;
    for (a, b) in reference.tops.iter().zip(&found.tops) {
        let difference = compare(&reference.ir, *a, &found.ir, *b);
        compared += difference.compared;
        for (kind, bits) in [
            ("shape", difference.shape),
            ("differs", difference.differs),
            ("looser", difference.looser),
        ] {
            if let Some(first) = bits.first() {
                text.push(format!("{kind}: {} bits from {first}", bits.len()));
            }
        }
    }
    Some((text.join("; "), compared))
}

#[test]
fn every_recorded_case_is_equal_or_listed() {
    let recorded = files(&tests_of_frontend().join("exchange"), &["json"]);
    let mut found = BTreeMap::new();
    let (mut equal, mut bits) = (0, 0);
    for (name, _) in &recorded {
        let case = name.strip_suffix(".json").unwrap();
        if let Some((outcome, compared)) = outcome(case) {
            bits += compared;
            if outcome.is_empty() {
                equal += 1;
            } else {
                found.insert(case.to_owned(), outcome);
            }
        }
    }
    let expected: BTreeMap<String, String> = EXPECTED
        .iter()
        .map(|(case, outcome)| ((*case).to_owned(), (*outcome).to_owned()))
        .collect();
    assert_eq!(found, expected, "{found:#?}");
    assert!(
        equal > 100 && bits > 6000,
        "{equal} equal cases, {bits} bits"
    );
}
