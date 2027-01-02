//! `read` and `elaborate`: contracts, error codes, logical paths and the run through
//! the fake slang worker.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::too_many_lines,
    clippy::many_single_char_names,
    clippy::manual_assert_eq,
    reason = "test code; `assert_eq!` on checkpoint bytes would print megabytes"
)]

use std::path::{Path, PathBuf};
use std::sync::Arc;

use craft_api::command::{CommandKind, Stability};
use craft_api::diag::Diagnostic;
use craft_api::fact::{Fact, SYNTH_CONTRACTS};
use craft_api::knob::{KnobValue, KnobValues};
use craft_cmd_base::BuildId;
use craft_db::checkpoint::Reader;
use craft_db::{Db, Design};
use craft_frontend::exchange::build::ExBuilder;
use craft_frontend::exchange::bundle::CompilationUnit;
use craft_frontend::exchange::model::{Edge, Exchange, ProcKind, UnaryOp};
use craft_frontend::exchange::write;
use craft_frontend::rtl::{FileKind, RTL, Rtl};
use craft_kernel::Ctx;
use craft_word::{Role, WORD, WORD_GOLDEN, WordIr};
use sc_app::Registry;
use sc_app::flow::Flow;
use sc_app::prepare::RunOptions;
use sc_app::run::{Invocation, execute};
use serde_json::{Value, json};

const FAKE: &str = env!("CARGO_BIN_EXE_sc-app-fake-slang");
fn frontend_tests() -> String {
    format!("{}/../craft-frontend/tests", crate::manifest_dir())
}
fn sv() -> String {
    format!(
        "{}/../craft-frontend/tests/rtl/ff_async_reset.sv",
        crate::manifest_dir()
    )
}

fn build() -> BuildId {
    BuildId::from_parts("0.0.0", Some("0123456789abcdef"), false)
}

fn registry() -> Arc<Registry> {
    Arc::new(Registry::standard(&build()).unwrap())
}

/// The workers file that pins the fake slang worker.
fn workers(dir: &Path) -> craft_worker::Workers {
    workers_at(dir, FAKE)
}

/// The workers file that pins the executable `bin` as `slang`.
fn workers_at(dir: &Path, bin: &str) -> craft_worker::Workers {
    let digest = blake3::hash(&std::fs::read(bin).unwrap())
        .to_hex()
        .to_string();
    let manifest = dir.join("workers.json");
    let text = json!({
        "format": 1,
        "workers": {"slang": {"path": bin, "version": "fake", "blake3": digest}}
    });
    std::fs::write(&manifest, text.to_string()).unwrap();
    craft_worker::Workers::from_manifest(&manifest).unwrap()
}

/// A context with the default knob values, and the workers and a scratch folder if given.
fn ctx(reg: &Registry, with: Option<(&craft_worker::Workers, &Path)>) -> Ctx {
    let mut c = Ctx::new(Db::new());
    let mut knobs = KnobValues::new();
    for k in reg.knobs() {
        knobs.insert(k.name.clone(), k.default.clone());
    }
    // The tests run the self-checks (`run.self_check` is off by default).
    knobs.insert(
        "run.self_check".into(),
        craft_api::knob::KnobValue::Bool(true),
    );
    c.env.knobs = knobs;
    if let Some((w, scratch)) = with {
        c.env.provided.put(Arc::new(w.clone()));
        c.env.scratch = Some(scratch.to_path_buf());
    }
    c
}

fn call(reg: &Registry, ctx: &mut Ctx, id: &str, params: Value) -> Result<Value, Diagnostic> {
    reg.command(id).unwrap().run_json(ctx, params)
}

fn design(ctx: &Ctx) -> Design {
    ctx.db.snapshot().design
}

fn rtl_of(ctx: &Ctx) -> Option<Rtl> {
    design(ctx).ext::<Rtl>(&RTL).cloned()
}

/// The diagnostics that a command emitted besides its returned error.
fn emitted(ctx: &mut Ctx) -> Vec<Diagnostic> {
    ctx.env
        .events
        .take_sorted()
        .0
        .into_iter()
        .map(|(_, _, d)| d)
        .collect()
}

/// A temporary folder with `rtl/a.sv`.
fn tree() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("rtl")).unwrap();
    let a = dir.path().join("rtl/a.sv");
    std::fs::write(&a, "module a; endmodule\n").unwrap();
    (dir, a)
}

/// Params that read `sources`, which all lie in one folder that is the root `R`.
fn read_params(sources: &[&Path]) -> Value {
    let root = format!("R={}", sources[0].parent().unwrap().display());
    json!({"sources": sources, "roots": [root], "compilation_unit": "single"})
}

// ----- contracts -----

#[test]
fn rtl_read_contract() {
    let reg = registry();
    let m = reg.command("read").unwrap().meta();
    let row = SYNTH_CONTRACTS
        .iter()
        .find(|r| r.command == "read")
        .unwrap();
    assert_eq!(m.requires, row.requires);
    assert_eq!(m.provides, row.provides);
    assert_eq!(m.invalidates, row.invalidates);
    assert_eq!(m.provides, [Fact::Rtl]);
    assert_eq!(m.kind, CommandKind::Mutation);
    assert!(m.undoable && !m.cancellable);
    assert_eq!(m.stability, Stability::Experimental);
    assert_eq!(m.knobs, <[&str; 0]>::default());
    assert_eq!(m.inputs, ["sources", "headers"]);
    let schema = reg.command("read").unwrap().params_schema();
    let props = schema["properties"].as_object().unwrap();
    let names: Vec<&str> = props.keys().map(String::as_str).collect();
    assert_eq!(
        names,
        [
            "compilation_unit",
            "defines",
            "extensions",
            "headers",
            "include_dirs",
            "library",
            "roots",
            "sources"
        ]
    );
    let required: Vec<&str> = schema["required"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    assert_eq!(required, ["sources"]);
}

#[test]
fn elaborate_contract() {
    let reg = registry();
    let m = reg.command("elaborate").unwrap().meta();
    let row = SYNTH_CONTRACTS
        .iter()
        .find(|r| r.command == "elaborate")
        .unwrap();
    assert_eq!(m.requires, row.requires);
    assert_eq!(m.provides, row.provides);
    assert_eq!(m.invalidates, row.invalidates);
    assert_eq!(m.requires, [Fact::Rtl]);
    assert_eq!(m.provides, [Fact::Word]);
    assert_eq!(m.kind, CommandKind::Mutation);
    assert!(m.undoable && m.cancellable);
    assert_eq!(m.stability, Stability::Experimental);
    assert_eq!(
        m.knobs,
        [
            "frontend",
            "worker",
            "word",
            "synth",
            "run.self_check",
            "sat"
        ]
    );
    assert!(m.inputs.is_empty() && m.outputs.is_empty());
    let schema = reg.command("elaborate").unwrap().params_schema();
    let names: Vec<&str> = schema["properties"]
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(names, ["black_boxes", "parameters", "top"]);
}

#[test]
fn frontend_knobs_are_registered() {
    let reg = registry();
    let unroll = reg.knob("frontend.unroll_limit").unwrap();
    assert_eq!(unroll.default, KnobValue::Int(65536));
    // SystemVerilog goes to the slang worker unless the caller asks for astli.
    let reader = reg.knob("frontend.sv_reader").unwrap();
    assert_eq!(reader.default, KnobValue::Str("slang".into()));
    assert!(reader.check(&KnobValue::Str("ghdl".into())).is_err());
    let array = reg.knob("frontend.array_warn_bits").unwrap();
    assert_eq!(array.default, KnobValue::Int(4096));
    // The slang options default to what IEEE 1800-2023 and slang's own defaults say.
    let compat = reg.knob("frontend.compat").unwrap();
    assert_eq!(compat.default, KnobValue::Str("default".into()));
    let before = reg.knob("frontend.allow_use_before_declare").unwrap();
    assert_eq!(before.default, KnobValue::Bool(false));
    // Time has no meaning for synthesis: there is no knob for the time scale.
    assert!(reg.knob("frontend.default_timescale").is_none());
    // A synthesis read skips translate-off regions and defines SYNTHESIS, so both are on.
    let off = reg.knob("frontend.translate_off").unwrap();
    assert_eq!(off.default, KnobValue::Bool(true));
    let define = reg.knob("frontend.synthesis_define").unwrap();
    assert_eq!(define.default, KnobValue::Bool(true));
    // A value outside the choices is refused.
    assert!(compat.check(&KnobValue::Str("all".into())).is_err());
    // VHDL knobs default to IEEE Std 1076-2008 strict mode.
    let vhdl_std = reg.knob("frontend.vhdl_std").unwrap();
    assert_eq!(vhdl_std.default, KnobValue::Str("vhdl-2008".into()));
    assert!(vhdl_std.check(&KnobValue::Str("vhdl-1987".into())).is_err());
    let vhdl_relaxed = reg.knob("frontend.vhdl_relaxed").unwrap();
    assert_eq!(vhdl_relaxed.default, KnobValue::Bool(false));
}

// ----- read -----

#[test]
fn rtl_read_stores_the_sources() {
    let reg = registry();
    let mut c = ctx(&reg, None);
    let dir = tempfile::tempdir().unwrap();
    for (n, t) in [
        ("a.sv", "module a; endmodule\n"),
        ("b.svh", "`define W 8\n"),
    ] {
        std::fs::write(dir.path().join(n), t).unwrap();
    }
    let root = format!("W={}", dir.path().display());
    let out = call(
        &reg,
        &mut c,
        "read",
        json!({
            "sources": [dir.path().join("a.sv")],
            "headers": [dir.path().join("b.svh")],
            "include_dirs": [dir.path()],
            "defines": ["SYNTH", "WIDTH=8"],
            "roots": [root],
            "compilation_unit": "per_file",
        }),
    )
    .unwrap();
    assert_eq!(out, json!({"sources": 1, "headers": 1, "bytes": 32}));
    let rtl = rtl_of(&c).unwrap();
    assert_eq!(
        rtl.files(),
        vec![
            (FileKind::Source, "W/a.sv", "module a; endmodule\n"),
            (FileKind::Header, "W/b.svh", "`define W 8\n"),
        ]
    );
    assert_eq!(rtl.include_dirs(), ["W"]);
    assert_eq!(rtl.defines(), vec![("SYNTH", None), ("WIDTH", Some("8"))]);
    assert_eq!(rtl.unit(), CompilationUnit::PerFile);
    // One undo removes the extension.
    c.db.undo().unwrap();
    assert!(rtl_of(&c).is_none());
}

#[test]
fn rtl_read_twice_is_rtl0003() {
    let reg = registry();
    let mut c = ctx(&reg, None);
    let (_dir, a) = tree();
    call(&reg, &mut c, "read", read_params(&[&a])).unwrap();
    let before = c.db.snapshot().epoch;
    let e = call(&reg, &mut c, "read", read_params(&[&a])).unwrap_err();
    assert_eq!(e.code().as_str(), "RTL0003");
    assert_eq!(e.message, "the design already holds RTL sources");
    assert_eq!(c.db.snapshot().epoch, before);
    // The first read is the one that stays.
    assert_eq!(rtl_of(&c).unwrap().files().len(), 1);
}

#[test]
fn rtl_read_non_utf8_is_rtl0001() {
    let reg = registry();
    let (dir, a) = tree();
    let bad = dir.path().join("rtl/bad.sv");
    std::fs::write(&bad, b"module \xff;").unwrap();
    let hdr = dir.path().join("rtl/bad.svh");
    std::fs::write(&hdr, b"ab\xc3").unwrap();
    let root = format!("R={}", dir.path().display());
    let mut c = ctx(&reg, None);
    let before = c.db.snapshot().epoch;
    let e = call(
        &reg,
        &mut c,
        "read",
        json!({"sources": [a, bad], "headers": [hdr], "roots": [root],
               "compilation_unit": "single"}),
    )
    .unwrap_err();
    assert_eq!(e.code().as_str(), "RTL0001");
    assert_eq!(
        e.message,
        "`R/rtl/bad.sv` is not UTF-8: the first invalid byte is at offset 7"
    );
    // The other file is reported too, and the design is untouched.
    let more = emitted(&mut c);
    assert_eq!(more.len(), 1, "{more:?}");
    assert_eq!(more[0].code().as_str(), "RTL0001");
    assert_eq!(
        more[0].message,
        "`R/rtl/bad.svh` is not UTF-8: the first invalid byte is at offset 2"
    );
    assert_eq!(c.db.snapshot().epoch, before);
    assert!(rtl_of(&c).is_none());
    assert!(c.db.undo().is_err());
}

#[test]
fn rtl_read_unreadable_is_io0002_and_big_is_io0001() {
    let reg = registry();
    let (dir, a) = tree();
    let root = format!("R={}", dir.path().display());
    let mut c = ctx(&reg, None);
    let before = c.db.snapshot().epoch;
    let e = call(
        &reg,
        &mut c,
        "read",
        json!({"sources": [a, dir.path().join("rtl/none.sv")], "roots": [root.clone()],
               "compilation_unit": "single"}),
    )
    .unwrap_err();
    assert_eq!(e.code().as_str(), "IO0002");
    assert!(
        e.message.starts_with("cannot read `R/rtl/none.sv`: "),
        "{}",
        e.message
    );
    assert!(
        !e.message.contains(dir.path().to_str().unwrap()),
        "{}",
        e.message
    );
    assert_eq!(c.db.snapshot().epoch, before);

    // A file above u32::MAX bytes is refused before it is read.
    let big = dir.path().join("rtl/big.sv");
    let f = std::fs::File::create(&big).unwrap();
    f.set_len(u64::from(u32::MAX) + 1).unwrap();
    let e = call(
        &reg,
        &mut c,
        "read",
        json!({"sources": [big], "roots": [root], "compilation_unit": "single"}),
    )
    .unwrap_err();
    assert_eq!(e.code().as_str(), "IO0001");
    assert_eq!(e.message, "`R/rtl/big.sv` is longer than 4294967295 bytes");
    assert_eq!(c.db.snapshot().epoch, before);
}

#[test]
fn rtl_read_roots() {
    let reg = registry();
    let (dir, a) = tree();
    let root = format!("IBEX={}", dir.path().display());
    let mut c = ctx(&reg, None);
    // An absolute file under the root `IBEX=/x` is `IBEX/rtl/a.sv`.
    call(
        &reg,
        &mut c,
        "read",
        json!({"sources": [&a], "roots": [root.clone()], "compilation_unit": "single"}),
    )
    .unwrap();
    let rtl = rtl_of(&c).unwrap();
    assert_eq!(rtl.files()[0].1, "IBEX/rtl/a.sv");

    // The first matching root wins, and the root itself is a directory `NAME`.
    let mut c = ctx(&reg, None);
    let inner = format!("INNER={}", dir.path().join("rtl").display());
    call(
        &reg,
        &mut c,
        "read",
        json!({"sources": [&a], "include_dirs": [dir.path().join("rtl")],
               "roots": [inner, root.clone()], "compilation_unit": "single"}),
    )
    .unwrap();
    let rtl = rtl_of(&c).unwrap();
    assert_eq!(rtl.files()[0].1, "INNER/a.sv");
    assert_eq!(rtl.include_dirs(), ["INNER"]);

    // A relative path is kept as given: the missing file is named by it.
    let mut c = ctx(&reg, None);
    let e = call(
        &reg,
        &mut c,
        "read",
        json!({"sources": ["no/such/dir/x.sv"], "roots": [root.clone()],
               "compilation_unit": "single"}),
    )
    .unwrap_err();
    assert_eq!(e.code().as_str(), "IO0002");
    assert!(
        e.message.starts_with("cannot read `no/such/dir/x.sv`: "),
        "{}",
        e.message
    );

    // An absolute file outside every root is RTL0005 and names only its last segment.
    let other = tempfile::tempdir().unwrap();
    let outside = other.path().join("b.sv");
    std::fs::write(&outside, "module b; endmodule\n").unwrap();
    let mut c = ctx(&reg, None);
    let before = c.db.snapshot().epoch;
    let e = call(
        &reg,
        &mut c,
        "read",
        json!({"sources": [&outside], "roots": [root.clone()], "compilation_unit": "single"}),
    )
    .unwrap_err();
    assert_eq!(e.code().as_str(), "RTL0005");
    assert!(
        e.message.starts_with("`b.sv` is not a logical path"),
        "{}",
        e.message
    );
    assert!(
        !e.message.contains(other.path().to_str().unwrap()),
        "{}",
        e.message
    );
    assert_eq!(c.db.snapshot().epoch, before);

    // `..` under a root is RTL0005 as well.
    let dotted = format!("{}/rtl/../rtl/a.sv", dir.path().display());
    let e = call(
        &reg,
        &mut c,
        "read",
        json!({"sources": [dotted], "roots": [root], "compilation_unit": "single"}),
    )
    .unwrap_err();
    assert_eq!(e.code().as_str(), "RTL0005");
    assert!(
        !e.message.contains(dir.path().to_str().unwrap()),
        "{}",
        e.message
    );
}

#[test]
fn rtl_read_bad_roots_are_rtl0007() {
    let reg = registry();
    let (dir, a) = tree();
    let d = dir.path().display();
    for (spec, why) in [
        (format!("{d}"), "no ="),
        (format!("={d}"), "empty name"),
        (format!("A/B={d}"), "slash in name"),
        (format!("..={d}"), "dot dot"),
        ("NAME=".to_owned(), "empty dir"),
    ] {
        let mut c = ctx(&reg, None);
        let e = call(
            &reg,
            &mut c,
            "read",
            json!({"sources": [&a], "roots": ["OK=/nowhere", spec], "compilation_unit": "single"}),
        )
        .unwrap_err();
        assert_eq!(e.code().as_str(), "RTL0007", "{why}");
        assert!(
            e.message.starts_with("root 2 is not `NAME=DIR`"),
            "{why}: {}",
            e.message
        );
        assert!(
            !e.message.contains(dir.path().to_str().unwrap()),
            "{why}: {}",
            e.message
        );
        assert!(rtl_of(&c).is_none());
    }
}

#[test]
fn rtl_read_bad_define_and_duplicate_path() {
    let reg = registry();
    let (_dir, a) = tree();
    let mut c = ctx(&reg, None);
    let e = call(
        &reg,
        &mut c,
        "read",
        json!({"sources": [&a], "defines": ["1X=3"],
               "roots": [format!("R={}", a.parent().unwrap().display())],
               "compilation_unit": "single"}),
    )
    .unwrap_err();
    assert_eq!(e.code().as_str(), "RTL0004");
    assert!(e.message.contains("`1X`"), "{}", e.message);
    // A source that is also a header is still a path given twice.
    let e = call(
        &reg,
        &mut c,
        "read",
        json!({"sources": [&a], "headers": [&a],
               "roots": [format!("R={}", a.parent().unwrap().display())],
               "compilation_unit": "single"}),
    )
    .unwrap_err();
    assert_eq!(e.code().as_str(), "RTL0002");
    assert!(e.message.contains("`R/a.sv`"), "{}", e.message);
    assert!(rtl_of(&c).is_none());
}

/// Params that read the files `names` of `dir` as sources, with the root `R`.
fn files_params(dir: &Path, names: &[&str]) -> Value {
    let files: Vec<PathBuf> = names.iter().map(|n| dir.join(n)).collect();
    json!({"sources": files, "roots": [format!("R={}", dir.display())],
           "compilation_unit": "single"})
}

/// Every extension of an RTL file is read, with no `format` given.
#[test]
fn read_takes_the_format_from_each_rtl_extension() {
    for ext in ["sv", "v", "svh", "vh", "vhd", "vhdl"] {
        let reg = registry();
        let mut c = ctx(&reg, None);
        let dir = tempfile::tempdir().unwrap();
        let name = format!("m.{ext}");
        let body = if matches!(ext, "vhd" | "vhdl") {
            "entity m is end;\n"
        } else {
            "module m; endmodule\n"
        };
        std::fs::write(dir.path().join(&name), body).unwrap();
        let out = call(&reg, &mut c, "read", files_params(dir.path(), &[&name])).unwrap();
        assert_eq!(out["sources"], 1, "{ext}");
        assert_eq!(
            rtl_of(&c).unwrap().files()[0].1,
            format!("R/{name}"),
            "{ext}"
        );
    }
}

/// An extension that is not known is `RTL0014`, with the file and the known extensions;
/// `extensions` adds it, in any case and with or without the dot.
#[test]
fn read_with_an_unknown_extension_is_rtl0014_and_extensions_add_it() {
    let reg = registry();
    let dir = tempfile::tempdir().unwrap();
    for n in ["m.txt", "m", "m.VG", "M.SV"] {
        std::fs::write(dir.path().join(n), "module m; endmodule\n").unwrap();
    }
    // Upper case of a known extension is accepted.
    let mut c = ctx(&reg, None);
    call(&reg, &mut c, "read", files_params(dir.path(), &["M.SV"])).unwrap();
    for (n, extra) in [("m.txt", "txt"), ("m", "none"), ("m.VG", ".vg")] {
        let mut c = ctx(&reg, None);
        let before = c.db.snapshot().epoch;
        let e = call(&reg, &mut c, "read", files_params(dir.path(), &[n])).unwrap_err();
        assert_eq!(e.code().as_str(), "RTL0014", "{n}");
        assert_eq!(
            e.message,
            format!(
                "`R/{n}` has no known RTL extension (known: .sv, .v, .svh, .vh, .vhd, .vhdl); \
                 rename it or add its extension to `extensions`"
            )
        );
        assert!(!e.message.contains(dir.path().to_str().unwrap()));
        assert_eq!(c.db.snapshot().epoch, before);
        assert!(rtl_of(&c).is_none());
        // Another extension does not make it known.
        let mut params = files_params(dir.path(), &[n]);
        params["extensions"] = json!(["vg", "vo"]);
        let r = call(&reg, &mut c, "read", params);
        if n == "m.VG" {
            r.unwrap();
            assert_eq!(rtl_of(&c).unwrap().files()[0].1, "R/m.VG");
        } else {
            assert_eq!(r.unwrap_err().code().as_str(), "RTL0014", "{n} {extra}");
        }
    }
    // The dotted form of an extension is the same entry.
    let mut c = ctx(&reg, None);
    let mut params = files_params(dir.path(), &["m.txt"]);
    params["extensions"] = json!([".txt"]);
    call(&reg, &mut c, "read", params).unwrap();
}

/// The extension check runs after the path check: a file outside every root is `RTL0005`
/// and no host directory is in the message.
#[test]
fn an_unknown_extension_outside_every_root_is_rtl0005_not_a_host_path() {
    let reg = registry();
    let dir = tempfile::tempdir().unwrap();
    let f = dir.path().join("out.txt");
    std::fs::write(&f, "x\n").unwrap();
    let mut c = ctx(&reg, None);
    let e = call(
        &reg,
        &mut c,
        "read",
        json!({"sources": [&f], "compilation_unit": "single"}),
    )
    .unwrap_err();
    assert_eq!(e.code().as_str(), "RTL0005");
    assert!(
        !e.message.contains(dir.path().to_str().unwrap()),
        "{}",
        e.message
    );
    assert!(rtl_of(&c).is_none());
}

/// Headers are not checked: any name is accepted.
#[test]
fn a_header_with_any_name_is_accepted() {
    let reg = registry();
    let (dir, a) = tree();
    let h = dir.path().join("rtl/defs.inc");
    std::fs::write(&h, "`define W 8\n").unwrap();
    let mut c = ctx(&reg, None);
    let mut params = read_params(&[&a]);
    params["headers"] = json!([h]);
    let out = call(&reg, &mut c, "read", params).unwrap();
    assert_eq!(out["headers"], 1);
}

/// A list that holds a file of another format is an error that names that file only, and the
/// design stays as it was; `extensions` adds one for the whole list.
#[test]
fn read_of_a_mixed_list_names_the_foreign_files() {
    let reg = registry();
    let dir = tempfile::tempdir().unwrap();
    for n in ["a.sv", "b.v", "c.def", "d.lef"] {
        std::fs::write(dir.path().join(n), "x\n").unwrap();
    }
    let mut c = ctx(&reg, None);
    let before = c.db.snapshot().epoch;
    let names = ["a.sv", "c.def", "b.v", "d.lef"];
    let e = call(&reg, &mut c, "read", files_params(dir.path(), &names)).unwrap_err();
    assert_eq!(e.code().as_str(), "RTL0014");
    assert!(
        e.message.starts_with("`R/c.def` has no known"),
        "{}",
        e.message
    );
    let more = emitted(&mut c);
    assert_eq!(more.len(), 1, "{more:?}");
    assert_eq!(more[0].code().as_str(), "RTL0014");
    assert!(more[0].message.starts_with("`R/d.lef` has no known"));
    assert_eq!(c.db.snapshot().epoch, before);
    assert!(rtl_of(&c).is_none());
    // Two RTL extensions in one list are one format.
    let out = call(
        &reg,
        &mut c,
        "read",
        files_params(dir.path(), &["a.sv", "b.v"]),
    )
    .unwrap();
    assert_eq!(out["sources"], 2);
}

/// A source listed twice is read once, with a warning that names both positions.
#[test]
fn a_repeated_source_is_read_once_with_a_warning() {
    let reg = registry();
    let (dir, a) = tree();
    let b = dir.path().join("rtl/b.sv");
    std::fs::write(&b, "module b; endmodule\n").unwrap();
    let mut c = ctx(&reg, None);
    let out = call(
        &reg,
        &mut c,
        "read",
        json!({"sources": [&a, &b, &a],
               "roots": [format!("R={}", dir.path().display())],
               "compilation_unit": "single"}),
    )
    .unwrap();
    assert_eq!(out["sources"], 2);
    let files = rtl_of(&c).unwrap().files().len();
    assert_eq!(files, 2);
    let notes = emitted(&mut c);
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert_eq!(notes[0].code().as_str(), "RTL0013");
    assert_eq!(
        notes[0].message,
        "source `R/rtl/a.sv` at position 3 is listed again from position 1; it is read once, at position 1"
    );
    assert_eq!(notes[0].payload["first_position"], 1);
}

/// The same file under another path (a symlink, or a path with a `.` segment) is the same
/// file; two files with the same text are two files.
#[test]
fn the_same_file_is_decided_by_the_canonical_path() {
    let reg = registry();
    let (dir, a) = tree();
    let link = dir.path().join("rtl/link.sv");
    std::os::unix::fs::symlink(&a, &link).unwrap();
    let copy = dir.path().join("rtl/copy.sv");
    std::fs::copy(&a, &copy).unwrap();
    let dotted = dir.path().join("rtl/./a.sv");
    let roots = json!([format!("R={}", dir.path().display())]);
    let mut c = ctx(&reg, None);
    let out = call(
        &reg,
        &mut c,
        "read",
        json!({"sources": [&a, &link, &dotted, &copy], "roots": roots,
               "compilation_unit": "single"}),
    )
    .unwrap();
    // a.sv, and copy.sv with its own path and text; link.sv and the dotted path are a.sv.
    assert_eq!(out["sources"], 2);
    let rtl = rtl_of(&c).unwrap();
    let paths: Vec<&str> = rtl.files().iter().map(|f| f.1).collect();
    assert_eq!(paths, ["R/rtl/a.sv", "R/rtl/copy.sv"]);
    let notes = emitted(&mut c);
    let messages: Vec<&str> = notes.iter().map(|d| d.message.as_str()).collect();
    assert_eq!(
        messages,
        [
            "source `R/rtl/link.sv` (the same file as `R/rtl/a.sv`) at position 2 is listed again from position 1; it is read once, at position 1",
            "source `R/rtl/a.sv` at position 3 is listed again from position 1; it is read once, at position 1",
        ]
    );
    assert!(notes.iter().all(|d| d.code().as_str() == "RTL0013"));
}

// ----- elaborate -----

/// A 4-bit register `ff`, as the exchange that the worker would send.
fn ff_exchange() -> Exchange {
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

/// Writes the exchange `bytes` under `dir/fake/exchange.json`.
fn exchange_file(dir: &Path, bytes: &[u8]) -> PathBuf {
    std::fs::create_dir_all(dir.join("fake")).unwrap();
    let p = dir.join("fake/exchange.json");
    std::fs::write(&p, bytes).unwrap();
    p
}

/// The params of `read` for the register and an exchange `bytes` served by the fake worker.
fn fake_read(dir: &Path, bytes: &[u8]) -> Value {
    let ex = exchange_file(dir, bytes);
    json!({
        "sources": [sv()],
        "headers": [ex],
        "roots": [
            format!("sc-fake={}", dir.join("fake").display()),
            format!("src={}", Path::new(&sv()).parent().unwrap().display()),
        ],
        "compilation_unit": "single",
    })
}

fn word_of(d: &Design) -> &WordIr {
    d.ext::<WordIr>(&WORD).unwrap()
}

#[test]
fn elaborate_through_fake_worker() {
    let reg = registry();
    let dir = tempfile::tempdir().unwrap();
    let w = workers(dir.path());
    let scratch = dir.path().join("scratch");
    std::fs::create_dir(&scratch).unwrap();
    let mut c = ctx(&reg, Some((&w, &scratch)));
    // The exchange and the golden are the ones that `cargo xtask frontend record` wrote.
    let recorded =
        std::fs::read(format!("{}/exchange/ff_async_reset.json", frontend_tests())).unwrap();
    call(&reg, &mut c, "read", fake_read(dir.path(), &recorded)).unwrap();
    let out = call(
        &reg,
        &mut c,
        "elaborate",
        json!({"top": ["ff_async_reset"], "parameters": []}),
    )
    .unwrap();
    let golden =
        std::fs::read_to_string(format!("{}/word/ff_async_reset.word", frontend_tests())).unwrap();
    assert_eq!(out["modules"], 1);
    assert_eq!(out["tops"], json!(["ff_async_reset"]));
    // The frontend golden with the register controls taken: the hold of `q` is its enable.
    assert_eq!(out["ops"], 12);
    let d = design(&c);
    let printed = craft_word::print(word_of(&d), &d);
    let (front, _) = craft_word::text::parse_with(
        &golden,
        "golden.word",
        &mut craft_word::text::Detached::default(),
    )
    .unwrap();
    let (taken, counts) = sc_synth::ff_extract(&front).unwrap();
    assert_eq!((counts.registers, counts.holds), (1, 1));
    assert_eq!(printed, craft_word::print(&taken, &d));
    assert!(printed.contains("en %2 rst async"), "{printed}");
    assert!(
        !printed.contains(dir.path().to_str().unwrap()),
        "an absolute path reached the Word IR"
    );
    // One undo removes the word IR and leaves the RTL.
    c.db.undo().unwrap();
    assert!(design(&c).ext::<WordIr>(&WORD).is_none());
    assert!(rtl_of(&c).is_some());
}

/// The overrides of `elaborate` reach the request bundle of the worker, in order. A probe
/// worker prints the `params` of its bundle to stderr and exits with code 3; the error message
/// of `RTL0110` carries that text.
#[test]
fn parameter_overrides_reach_the_worker_bundle() {
    use std::os::unix::fs::PermissionsExt;
    let reg = registry();
    let dir = tempfile::tempdir().unwrap();
    let probe = dir.path().join("probe.sh");
    let path = std::env::var("PATH").unwrap_or_default();
    std::fs::write(
        &probe,
        format!(
            "#!/bin/sh\nexport PATH='{path}'\ngrep -o '\"params\":\\[[^]]*\\]' bundle.json >&2\n: > exchange.json\n: > sandbox.txt\nexit 3\n"
        ),
    )
    .unwrap();
    std::fs::set_permissions(&probe, std::fs::Permissions::from_mode(0o755)).unwrap();
    let w = workers_at(dir.path(), probe.to_str().unwrap());
    let scratch = dir.path().join("scratch");
    std::fs::create_dir(&scratch).unwrap();
    let mut c = ctx(&reg, Some((&w, &scratch)));
    call(
        &reg,
        &mut c,
        "read",
        fake_read(dir.path(), &write(&ff_exchange())),
    )
    .unwrap();
    let e = call(
        &reg,
        &mut c,
        "elaborate",
        json!({"top": ["ff"], "parameters": ["W=8", "MODE=\"fast\""]}),
    )
    .unwrap_err();
    assert_eq!(e.code().as_str(), "RTL0110");
    assert!(
        e.message
            .contains(r#""params":[{"name":"W","value":"8"},{"name":"MODE","value":"\"fast\""}]"#),
        "{}",
        e.message
    );
    // Without overrides the bundle holds none.
    let scratch = dir.path().join("scratch2");
    std::fs::create_dir(&scratch).unwrap();
    c.env.scratch = Some(scratch);
    let e = call(
        &reg,
        &mut c,
        "elaborate",
        json!({"top": ["ff"], "parameters": []}),
    )
    .unwrap_err();
    assert!(e.message.contains(r#""params":[]"#), "{}", e.message);
}

/// The knobs `frontend.compat`, `frontend.allow_use_before_declare`, `frontend.translate_off`
/// and `frontend.synthesis_define` reach the request bundle of the worker as its `options`, with
/// the defaults of the knobs; the default time scale is a setting of the bundle whatever the
/// knobs say. The probe worker prints the `options` and the `settings` of its bundle to stderr
/// and exits with code 3; the message of `RTL0110` carries that text.
#[test]
fn slang_option_knobs_reach_the_worker_bundle() {
    use std::os::unix::fs::PermissionsExt;
    let reg = registry();
    let dir = tempfile::tempdir().unwrap();
    let probe = dir.path().join("probe.sh");
    let path = std::env::var("PATH").unwrap_or_default();
    std::fs::write(
        &probe,
        format!(
            "#!/bin/sh\nexport PATH='{path}'\ngrep -o '\"options\":{{[^}}]*}}' bundle.json >&2\ngrep -o '\"default_timescale\":\"[^\"]*\"' bundle.json >&2\n: > exchange.json\n: > sandbox.txt\nexit 3\n"
        ),
    )
    .unwrap();
    std::fs::set_permissions(&probe, std::fs::Permissions::from_mode(0o755)).unwrap();
    let w = workers_at(dir.path(), probe.to_str().unwrap());
    let options = |set: &[(&str, KnobValue)], n: u32| -> String {
        let scratch = dir.path().join(format!("scratch{n}"));
        std::fs::create_dir(&scratch).unwrap();
        let mut c = ctx(&reg, Some((&w, &scratch)));
        for (k, v) in set {
            c.env.knobs.insert((*k).to_owned(), v.clone());
        }
        call(
            &reg,
            &mut c,
            "read",
            fake_read(dir.path(), &write(&ff_exchange())),
        )
        .unwrap();
        let e = call(
            &reg,
            &mut c,
            "elaborate",
            json!({"top": ["ff"], "parameters": []}),
        )
        .unwrap_err();
        assert_eq!(e.code().as_str(), "RTL0110");
        e.message
    };
    let off = options(&[], 0);
    assert!(
        off.contains(
            r#""options":{"compat":"default","allow_use_before_declare":false,"translate_off":true,"synthesis_define":true}"#
        ),
        "{off}"
    );
    assert!(off.contains(r#""default_timescale":"1ns/1ns""#), "{off}");
    let on = options(
        &[
            ("frontend.compat", KnobValue::Str("vcs".into())),
            ("frontend.allow_use_before_declare", KnobValue::Bool(true)),
            ("frontend.translate_off", KnobValue::Bool(false)),
            ("frontend.synthesis_define", KnobValue::Bool(false)),
        ],
        1,
    );
    assert!(
        on.contains(
            r#""options":{"compat":"vcs","allow_use_before_declare":true,"translate_off":false,"synthesis_define":false}"#
        ),
        "{on}"
    );
    assert!(on.contains(r#""default_timescale":"1ns/1ns""#), "{on}");
}

#[test]
fn failed_elaborate_leaves_design_untouched() {
    let reg = registry();
    let dir = tempfile::tempdir().unwrap();
    let w = workers(dir.path());
    let scratch = dir.path().join("scratch");
    std::fs::create_dir(&scratch).unwrap();
    let mut c = ctx(&reg, Some((&w, &scratch)));
    let mut bytes = write(&ff_exchange());
    bytes.insert(1, b' ');
    call(&reg, &mut c, "read", fake_read(dir.path(), &bytes)).unwrap();
    let before = c.db.snapshot().epoch;
    let e = call(
        &reg,
        &mut c,
        "elaborate",
        json!({"top": ["ff"], "parameters": []}),
    )
    .unwrap_err();
    assert_eq!(e.code().as_str(), "RTL0103");
    assert_eq!(c.db.snapshot().epoch, before);
    assert!(design(&c).ext::<WordIr>(&WORD).is_none());
    // The only undoable group is the read.
    c.db.undo().unwrap();
    assert!(c.db.undo().is_err());
}

#[test]
fn lowering_errors_fail_with_their_codes() {
    // An exchange that lowers to RTL0302 (`wait`) fails the command with that code and
    // leaves the design as it was.
    let mut b = ExBuilder::new();
    b.construct("statement", "wait", craft_frontend::exchange::build::span());
    b.module("ff").done();
    let ex = b.finish(&[0]);
    let reg = registry();
    let dir = tempfile::tempdir().unwrap();
    let w = workers(dir.path());
    let scratch = dir.path().join("scratch");
    std::fs::create_dir(&scratch).unwrap();
    let mut c = ctx(&reg, Some((&w, &scratch)));
    call(&reg, &mut c, "read", fake_read(dir.path(), &write(&ex))).unwrap();
    let before = c.db.snapshot().epoch;
    let e = call(
        &reg,
        &mut c,
        "elaborate",
        json!({"top": ["ff"], "parameters": []}),
    )
    .unwrap_err();
    assert_eq!(e.code().as_str(), "RTL0302");
    assert!(
        e.message
            .starts_with("`wait` in `statement` is not supported"),
        "{}",
        e.message
    );
    assert_eq!(c.db.snapshot().epoch, before);
    assert!(design(&c).ext::<WordIr>(&WORD).is_none());
}

#[test]
fn a_cycle_through_an_instance_is_wrd0104_with_the_self_checks_off() {
    // The verifier of the frontend result is no self-check: it validates the output of the
    // worker, so `elaborate` refuses a cyclic result whatever `run.self_check` says.
    let mut b = ExBuilder::new();
    let t1 = b.bits(1, false, false);
    let mut m = b.module("inv");
    let a = m.input("a", t1);
    let y = m.output("y", t1);
    let ra = m.refv(a);
    let not = m.unary(UnaryOp::Not, ra);
    let ly = m.refv(y);
    m.assign(ly, not);
    m.done();
    let mut m = b.module("top");
    let q = m.output("q", t1);
    let w = m.var("w", craft_frontend::exchange::model::VarKind::Wire, t1);
    let (rw, rw2) = (m.refv(w), m.refv(w));
    m.inst("u", 0, &[Some(rw), Some(rw2)]);
    let (lq, rw3) = (m.refv(q), m.refv(w));
    m.assign(lq, rw3);
    m.done();
    let ex = b.finish(&[1]);
    let reg = registry();
    let dir = tempfile::tempdir().unwrap();
    let w = workers(dir.path());
    let scratch = dir.path().join("scratch");
    std::fs::create_dir(&scratch).unwrap();
    let mut c = ctx(&reg, Some((&w, &scratch)));
    c.env
        .knobs
        .insert("run.self_check".into(), KnobValue::Bool(false));
    call(&reg, &mut c, "read", fake_read(dir.path(), &write(&ex))).unwrap();
    let e = call(
        &reg,
        &mut c,
        "elaborate",
        json!({"top": ["top"], "parameters": []}),
    )
    .unwrap_err();
    assert_eq!(e.code().as_str(), "WRD0104", "{e:?}");
    assert!(design(&c).ext::<WordIr>(&WORD).is_none());
}

#[test]
fn elaborate_without_workers_is_wrk0001() {
    let reg = registry();
    let (_dir, a) = tree();
    let mut c = ctx(&reg, None);
    call(&reg, &mut c, "read", read_params(&[&a])).unwrap();
    let before = c.db.snapshot().epoch;
    let e = call(
        &reg,
        &mut c,
        "elaborate",
        json!({"top": ["a"], "parameters": []}),
    )
    .unwrap_err();
    assert_eq!(e.code().as_str(), "WRK0001");
    assert_eq!(c.db.snapshot().epoch, before);
}

#[test]
fn elaborate_without_rtl_and_without_workers_is_rtl0010() {
    let reg = registry();
    let mut c = ctx(&reg, None);
    let e = call(
        &reg,
        &mut c,
        "elaborate",
        json!({"top": ["ff"], "parameters": []}),
    )
    .unwrap_err();
    assert_eq!(e.code().as_str(), "RTL0010");
}

#[test]
fn elaborate_without_rtl_top_or_bad_parameter() {
    let reg = registry();
    let dir = tempfile::tempdir().unwrap();
    let w = workers(dir.path());
    let scratch = dir.path().join("scratch");
    std::fs::create_dir(&scratch).unwrap();
    let mut c = ctx(&reg, Some((&w, &scratch)));
    let e = call(
        &reg,
        &mut c,
        "elaborate",
        json!({"top": ["ff"], "parameters": []}),
    )
    .unwrap_err();
    assert_eq!(e.code().as_str(), "RTL0010");
    assert_eq!(
        e.message,
        "the design holds no RTL sources: run `read` first"
    );

    call(
        &reg,
        &mut c,
        "read",
        fake_read(dir.path(), &write(&ff_exchange())),
    )
    .unwrap();
    let e = call(
        &reg,
        &mut c,
        "elaborate",
        json!({"top": [], "parameters": []}),
    )
    .unwrap_err();
    assert_eq!(e.code().as_str(), "RTL0008");
    assert_eq!(
        e.message,
        "no top module is given: name at least one in `top`"
    );
    let e = call(
        &reg,
        &mut c,
        "elaborate",
        json!({"top": [""], "parameters": []}),
    )
    .unwrap_err();
    assert_eq!(e.code().as_str(), "RTL0008");
    assert_eq!(e.message, "a top module name is empty");
    for bad in ["W", "=3", "1W=3"] {
        let e = call(
            &reg,
            &mut c,
            "elaborate",
            json!({"top": ["ff"], "parameters": [bad]}),
        )
        .unwrap_err();
        assert_eq!(e.code().as_str(), "RTL0009", "{bad}");
        assert!(
            e.message
                .starts_with(&format!("parameter override `{bad}` is not `NAME=VALUE`")),
            "{}",
            e.message
        );
    }
    assert!(design(&c).ext::<WordIr>(&WORD).is_none());
}

#[test]
fn elaborate_warnings_and_notes_are_emitted() {
    // A `$display` is ignored with the note RTL0301, which reaches the step.
    let mut b = ExBuilder::new();
    b.construct(
        "system",
        "$display",
        craft_frontend::exchange::build::span(),
    );
    b.module("ff").done();
    let ex = b.finish(&[0]);
    let reg = registry();
    let dir = tempfile::tempdir().unwrap();
    let w = workers(dir.path());
    let scratch = dir.path().join("scratch");
    std::fs::create_dir(&scratch).unwrap();
    let mut c = ctx(&reg, Some((&w, &scratch)));
    call(&reg, &mut c, "read", fake_read(dir.path(), &write(&ex))).unwrap();
    call(
        &reg,
        &mut c,
        "elaborate",
        json!({"top": ["ff"], "parameters": []}),
    )
    .unwrap();
    let got = emitted(&mut c);
    let codes: Vec<&str> = got.iter().map(|d| d.code().as_str()).collect();
    assert_eq!(codes, ["RTL0301"]);
}

/// The exchange of a module `gated` that instantiates the clock-gating cell by name.
fn gated_exchange() -> Exchange {
    let mut b = ExBuilder::new();
    let t1 = b.bits(1, false, false);
    let mut m = b.module("gated");
    let clk = m.input("clk", t1);
    let en = m.input("en", t1);
    let gclk = m.output("gclk", t1);
    let (rc, re, rg) = (m.refv(clk), m.refv(en), m.refv(gclk));
    m.inst_library(
        "icg",
        "sky130_fd_sc_hd__dlclkp_1",
        &[("CLK", Some(rc)), ("GATE", Some(re)), ("GCLK", Some(rg))],
    );
    m.done();
    b.finish(&[0])
}

/// The sky130 high-density library as a library set, built from the fetched files.
fn sky130(dir: &Path) -> craft_db::LibSet {
    use sc_libbuild::{LibInputs, SourceFile, build};
    let file = |p: &Path| SourceFile {
        bytes: std::fs::read(p).unwrap(),
        path: p.display().to_string(),
    };
    let hd = craft_testdata::sky130_hd();
    let mut cells: Vec<_> = std::fs::read_dir(hd.join("cells"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "lef"))
        .collect();
    cells.sort();
    let inputs = LibInputs {
        liberty: file(&hd.join("sky130_fd_sc_hd__tt_025C_1v80.lib")),
        tech_lef: file(&hd.join("sky130_fd_sc_hd__nom.tlef")),
        cell_lefs: cells.iter().map(|p| file(p)).collect(),
    };
    let built = build(&inputs, "test").unwrap();
    let path = dir.join("hd.sclib");
    std::fs::write(&path, &built.bytes).unwrap();
    craft_db::LibSet::load("tt", &[path.display().to_string()]).unwrap()
}

#[test]
fn library_cells_resolve_through_the_design_libs() {
    let reg = registry();
    let dir = tempfile::tempdir().unwrap();
    let w = workers(dir.path());
    let scratch = dir.path().join("scratch");
    std::fs::create_dir(&scratch).unwrap();
    let mut c = ctx(&reg, Some((&w, &scratch)));
    call(
        &reg,
        &mut c,
        "read",
        fake_read(dir.path(), &write(&gated_exchange())),
    )
    .unwrap();
    let params = json!({"top": ["gated"], "parameters": []});
    // Without a library set, the cell is an undefined module.
    let e = call(&reg, &mut c, "elaborate", params.clone()).unwrap_err();
    assert_eq!(e.code().as_str(), "RTL0226");
    assert!(design(&c).ext::<WordIr>(&WORD).is_none());

    // With the library set of the design, the cell is a library module.
    let libs = sky130(dir.path());
    let mut t = c.db.begin();
    t.set_libs(libs).unwrap();
    let _ = t.commit("libs");
    let out = call(&reg, &mut c, "elaborate", params).unwrap();
    assert_eq!(out["modules"], 2);
    assert_eq!(out["tops"], json!(["gated"]));
    let d = design(&c);
    let ir = word_of(&d);
    let flags: Vec<bool> = ir.modules().iter().map(|m| ir.is_library(*m)).collect();
    assert_eq!(flags, [true, false]);
}

// ----- flows -----

fn step(path: &str, command: &str, params: &Value) -> String {
    let params = toml::Value::try_from(params).unwrap();
    format!("[[step]]\npath = \"{path}\"\ncommand = \"{command}\"\nparams = {params}\n")
}

fn run_flow(
    dir: &Path,
    name: &str,
    flow: &str,
    w: &craft_worker::Workers,
    from: Option<&str>,
    input: Option<&str>,
) -> (sc_app::session::RunReport, PathBuf) {
    let reg = registry();
    let run = dir.join(name);
    let r = execute(
        reg.clone(),
        Invocation {
            flow: Flow::parse(flow, "flow.toml", &reg).unwrap(),
            opts: RunOptions {
                from: from.map(str::to_owned),
                to: None,
                set: Vec::new(),
                hermetic: false,
                python: false,
                build: build(),
                workers: w.clone(),
            },
            run_dir: Some(run.clone()),
            input_run: input.map(|i| dir.join(i)),
            sarif: None,
            notes: Vec::new(),
        },
    )
    .unwrap();
    (r, run)
}

fn flow_for(dir: &Path, exchange: &[u8]) -> String {
    [
        step("read", "read", &fake_read(dir, exchange)),
        step(
            "elaborate",
            "elaborate",
            &json!({"top": ["ff"], "parameters": []}),
        ),
    ]
    .concat()
}

fn checkpoint_design(run: &Path, step: &str) -> (Db, craft_api::fact::FactSet) {
    let scratch = tempfile::tempdir().unwrap();
    let r = Reader::open_copy(
        &run.join(format!("checkpoints/{step}.sckpt")),
        scratch.path(),
    )
    .unwrap();
    let db = Db::from_checkpoint(&r, &sc_app::sections::section_registry()).unwrap();
    (db, r.facts())
}

#[test]
fn elaborate_is_deterministic() {
    let dir = tempfile::tempdir().unwrap();
    let w = workers(dir.path());
    let flow = flow_for(dir.path(), &write(&ff_exchange()));
    let (a, ra) = run_flow(dir.path(), "a", &flow, &w, None, None);
    let (b, rb) = run_flow(dir.path(), "b", &flow, &w, None, None);
    assert!(a.ok && b.ok, "{a:?} {b:?}");
    for f in [
        "checkpoints/read.sckpt",
        "checkpoints/elaborate.sckpt",
        "events.jsonl",
    ] {
        assert!(
            std::fs::read(ra.join(f)).unwrap() == std::fs::read(rb.join(f)).unwrap(),
            "{f}"
        );
    }
    // Fact `word` holds after the step, and `rtl` still does.
    let (db, facts) = checkpoint_design(&ra, "elaborate");
    assert!(facts.contains(Fact::Word) && facts.contains(Fact::Rtl));
    assert!(db.snapshot().design.ext::<WordIr>(&WORD).is_some());
    let (_, facts) = checkpoint_design(&ra, "read");
    assert!(facts.contains(Fact::Rtl) && !facts.contains(Fact::Word));
    // The step output is in the report.
    assert_eq!(
        a.outputs[1].1,
        json!({"modules": 1, "ops": 7, "instances": 0, "tops": ["ff"]})
    );
    assert_eq!(a.outputs[0].1["sources"], 1);
}

#[test]
fn resume_after_elaborate() {
    let dir = tempfile::tempdir().unwrap();
    let w = workers(dir.path());
    let flow = flow_for(dir.path(), &write(&ff_exchange()));
    let (a, ra) = run_flow(dir.path(), "a", &flow, &w, None, None);
    assert!(a.ok, "{a:?}");
    // Resume at the elaborate step from the stored read checkpoint: `rtl` is reloaded from it.
    let (b, rb) = run_flow(dir.path(), "b", &flow, &w, Some("elaborate"), Some("a"));
    assert!(b.ok, "{b:?}");
    let ran: Vec<&str> = b.steps.iter().map(|(p, _)| p.as_str()).collect();
    assert_eq!(ran, ["elaborate"], "resume must not rerun `read`");
    assert!(
        std::fs::read(ra.join("checkpoints/elaborate.sckpt")).unwrap()
            == std::fs::read(rb.join("checkpoints/elaborate.sckpt")).unwrap()
    );
    let (da, _) = checkpoint_design(&ra, "elaborate");
    let (db, _) = checkpoint_design(&rb, "elaborate");
    let (sa, sb) = (da.snapshot().design, db.snapshot().design);
    let rtl_a = sa.ext::<Rtl>(&RTL).unwrap();
    assert!(rtl_a.content_eq(sb.ext::<Rtl>(&RTL).unwrap()));
    assert!(word_of(&sa).content_eq(word_of(&sb)));
    // Loading the stored checkpoints gives the design that the step made.
    assert!(sa.content_eq(&sb));
}

/// `word.golden` is stored in the checkpoint of the step, loads back as a golden copy equal to
/// the working value, and a resumed run holds the same one.
#[test]
fn golden_survives_checkpoint_and_resume() {
    let dir = tempfile::tempdir().unwrap();
    let w = workers(dir.path());
    let flow = flow_for(dir.path(), &write(&ff_exchange()));
    let (a, ra) = run_flow(dir.path(), "a", &flow, &w, None, None);
    assert!(a.ok, "{a:?}");
    let (b, rb) = run_flow(dir.path(), "b", &flow, &w, Some("elaborate"), Some("a"));
    assert!(b.ok, "{b:?}");
    let read = checkpoint_design(&ra, "read").0.snapshot().design;
    assert!(read.ext::<WordIr>(&WORD_GOLDEN).is_none());
    let mut seen = Vec::new();
    for run in [&ra, &rb] {
        let d = checkpoint_design(run, "elaborate").0.snapshot().design;
        let g = d.ext::<WordIr>(&WORD_GOLDEN).unwrap();
        assert_eq!(g.role(), Role::Golden);
        assert!(g.content_eq(&word_of(&d).golden()));
        assert_eq!(g.modules().len(), 1);
        seen.push(d);
    }
    assert!(
        seen[0]
            .ext::<WordIr>(&WORD_GOLDEN)
            .unwrap()
            .content_eq(seen[1].ext::<WordIr>(&WORD_GOLDEN).unwrap())
    );
}

#[test]
fn events_hold_no_absolute_path() {
    let dir = tempfile::tempdir().unwrap();
    let w = workers(dir.path());
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("a.sv"), "module a; endmodule\n").unwrap();
    // The file under the root is read; the file outside every root fails with RTL0005.
    let outside = tempfile::tempdir().unwrap();
    std::fs::write(outside.path().join("b.sv"), "module b; endmodule\n").unwrap();
    let ok = step(
        "read",
        "read",
        &json!({"sources": [root.path().join("a.sv")],
                "roots": [format!("IBEX={}", root.path().display())],
                "compilation_unit": "single"}),
    );
    let (r, run) = run_flow(dir.path(), "ok", &ok, &w, None, None);
    assert!(r.ok, "{r:?}");
    let (db, _) = checkpoint_design(&run, "read");
    let rtl = db.snapshot().design.ext::<Rtl>(&RTL).unwrap().clone();
    assert_eq!(rtl.files()[0].1, "IBEX/a.sv");

    let bad = step(
        "read",
        "read",
        &json!({"sources": [outside.path().join("b.sv")],
                "roots": [format!("IBEX={}", root.path().display())],
                "compilation_unit": "single"}),
    );
    let (r, run) = run_flow(dir.path(), "bad", &bad, &w, None, None);
    assert!(!r.ok);
    let events = std::fs::read_to_string(run.join("events.jsonl")).unwrap();
    assert!(events.contains("RTL0005"), "{events}");
    for p in [root.path(), outside.path(), dir.path()] {
        assert!(
            !events.contains(p.to_str().unwrap()),
            "{} in {events}",
            p.display()
        );
    }
}

#[test]
fn section_registry_has_rtl() {
    let reg = sc_app::sections::section_registry();
    let names: Vec<_> = reg.extensions().iter().map(|d| d.name).collect();
    assert_eq!(
        names,
        [
            "activity",
            "bit",
            "clock_gating",
            "ctree",
            "def_use",
            "equiv_record",
            "groute",
            "hier",
            "latency_annotations",
            "lit_nets",
            "pdn",
            "pin_rules",
            "power_intent",
            "relax_area",
            "rtl",
            "scan",
            "seq_relations",
            "slang.bundle",
            "tap",
            "tops",
            "tree_arrival",
            "undef_records",
            "word",
            "word.golden"
        ]
    );
}

// ----- the step hash of `read` covers the bundle it reads (#177) -----

/// A flow of `read` and `elaborate` where `read` also takes the header `inc/defs.svh` under
/// the include directory `inc`, a root `INC` for it, and the exchange of the fake worker.
/// `base` is the folder that holds `inc/` and `fake/`.
fn bundle_flow(base: &Path, extra_header: Option<&Path>) -> String {
    std::fs::create_dir_all(base.join("inc")).unwrap();
    let defs = base.join("inc/defs.svh");
    if !defs.exists() {
        std::fs::write(&defs, "`define W 4\n").unwrap();
    }
    let mut read = fake_read(base, &write(&ff_exchange()));
    let headers = read["headers"].as_array_mut().unwrap();
    headers.push(json!(defs));
    if let Some(h) = extra_header {
        headers.push(json!(h));
    }
    read["include_dirs"] = json!([base.join("inc")]);
    read["roots"]
        .as_array_mut()
        .unwrap()
        .push(json!(format!("INC={}", base.join("inc").display())));
    [
        step("read", "read", &read),
        step(
            "elaborate",
            "elaborate",
            &json!({"top": ["ff"], "parameters": []}),
        ),
    ]
    .concat()
}

/// Resumes at `elaborate` from the run `a`; `Err` holds the code of a refusal.
fn resume_elaborate(
    dir: &Path,
    name: &str,
    flow: &str,
    w: &craft_worker::Workers,
) -> Result<(), String> {
    let reg = registry();
    let r = execute(
        reg.clone(),
        Invocation {
            flow: Flow::parse(flow, "flow.toml", &reg).unwrap(),
            opts: RunOptions {
                from: Some("elaborate".to_owned()),
                to: None,
                set: Vec::new(),
                hermetic: false,
                python: false,
                build: build(),
                workers: w.clone(),
            },
            run_dir: Some(dir.join(name)),
            input_run: Some(dir.join("a")),
            sarif: None,
            notes: Vec::new(),
        },
    );
    match r {
        Ok(r) if r.ok => Ok(()),
        Ok(r) => Err(format!("{r:?}")),
        Err(e) => Err(e.code().as_str().to_owned()),
    }
}

#[test]
fn changed_header_refuses_resume_after_read() {
    let dir = tempfile::tempdir().unwrap();
    let w = workers(dir.path());
    let flow = bundle_flow(dir.path(), None);
    let (a, _) = run_flow(dir.path(), "a", &flow, &w, None, None);
    assert!(a.ok, "{a:?}");
    resume_elaborate(dir.path(), "same", &flow, &w).unwrap();
    // The header is in an include directory and in `headers`: its content is in the key.
    std::fs::write(dir.path().join("inc/defs.svh"), "`define W 8\n").unwrap();
    assert_eq!(
        resume_elaborate(dir.path(), "stale", &flow, &w).unwrap_err(),
        "APP0602"
    );
    assert!(!dir.path().join("stale").exists());
}

#[test]
fn new_unlisted_file_under_include_dir_is_not_read() {
    let dir = tempfile::tempdir().unwrap();
    let w = workers(dir.path());
    let flow = bundle_flow(dir.path(), None);
    let (a, ra) = run_flow(dir.path(), "a", &flow, &w, None, None);
    assert!(a.ok, "{a:?}");
    // `read` stores what `sources` and `headers` list; the include directories are
    // logical names. A file in neither is not in the bundle, so adding one keeps the key.
    let extra = dir.path().join("inc/extra.svh");
    std::fs::write(&extra, "`define X 1\n").unwrap();
    resume_elaborate(dir.path(), "same", &flow, &w).unwrap();
    let (db, _) = checkpoint_design(&ra, "read");
    let snap = db.snapshot().design;
    let rtl = snap.ext::<Rtl>(&RTL).unwrap();
    assert!(rtl.files().iter().all(|(_, l, _)| !l.contains("extra")));
    // Listing it puts it in the bundle: the flow changes, so the stored run is stale.
    let listed = bundle_flow(dir.path(), Some(&extra));
    assert_eq!(
        resume_elaborate(dir.path(), "stale", &listed, &w).unwrap_err(),
        "APP0602"
    );
}

/// The input digests of the `read` step in `config.lock`.
fn read_digests(run: &Path) -> Value {
    let text = std::fs::read_to_string(run.join("config.lock")).unwrap();
    let lock: Value = serde_json::from_str(&text).unwrap();
    lock["steps"]["read"]["inputs"].clone()
}

#[test]
fn bundle_content_does_not_depend_on_the_checkout_path() {
    let top = tempfile::tempdir().unwrap();
    let w = workers(top.path());
    let mut seen = Vec::new();
    for name in ["one", "two/deeper"] {
        let base = top.path().join(name);
        std::fs::create_dir_all(&base).unwrap();
        let flow = bundle_flow(&base, None);
        let (r, run) = run_flow(&base, "a", &flow, &w, None, None);
        assert!(r.ok, "{r:?}");
        let (db, _) = checkpoint_design(&run, "read");
        let rtl = db.snapshot().design.ext::<Rtl>(&RTL).unwrap().clone();
        seen.push((rtl, read_digests(&run)));
    }
    // The stored bundle holds logical names, and the input digests are of content, so no
    // checkout path is in them. (The step hash also covers the param strings, which are the
    // paths as written in the flow: the same flow text gives the same hash.)
    assert!(seen[0].0.content_eq(&seen[1].0));
    assert_eq!(seen[0].1, seen[1].1);
}

#[test]
fn read_vhdl_library_mixed_and_missing_compilation_unit() {
    let reg = registry();
    let dir = tempfile::tempdir().unwrap();
    let vhd = dir.path().join("counter.vhd");
    let sv_file = dir.path().join("a.sv");
    std::fs::write(&vhd, "entity counter is end;\n").unwrap();
    std::fs::write(&sv_file, "module a; endmodule\n").unwrap();
    let root = format!("R={}", dir.path().display());

    // VHDL needs no compilation_unit and defaults library to "work".
    let mut c = ctx(&reg, None);
    let out = call(
        &reg,
        &mut c,
        "read",
        json!({"sources": [&vhd], "roots": [&root]}),
    )
    .unwrap();
    assert_eq!(out["sources"], 1);
    let rtl = rtl_of(&c).unwrap();
    assert!(rtl.is_vhdl());
    assert_eq!(rtl.vhdl_sources()[0].0, "work");

    // Explicit library name is normalized to lower case; invalid names fail with RTL0015.
    let mut c = ctx(&reg, None);
    call(
        &reg,
        &mut c,
        "read",
        json!({"sources": [&vhd], "roots": [&root], "library": "NEORV32"}),
    )
    .unwrap();
    assert_eq!(rtl_of(&c).unwrap().vhdl_sources()[0].0, "neorv32");

    let mut c = ctx(&reg, None);
    let e = call(
        &reg,
        &mut c,
        "read",
        json!({"sources": [&vhd], "roots": [&root], "library": "1bad"}),
    )
    .unwrap_err();
    assert_eq!(e.code().as_str(), "RTL0015");

    // Mixing SystemVerilog and VHDL sources in one read succeeds when compilation_unit is set.
    let mut c = ctx(&reg, None);
    let out = call(
        &reg,
        &mut c,
        "read",
        json!({"sources": [&sv_file, &vhd], "roots": [&root], "compilation_unit": "single"}),
    )
    .unwrap();
    assert_eq!(out["sources"], 2);
    let mixed = rtl_of(&c).unwrap();
    assert!(mixed.is_mixed());
    assert!(!mixed.is_vhdl());
    assert_eq!(mixed.vhdl_sources().len(), 1);

    // Omitting compilation_unit for SystemVerilog/Verilog (or mixed) is RTL0016.
    let mut c = ctx(&reg, None);
    let e = call(
        &reg,
        &mut c,
        "read",
        json!({"sources": [&sv_file], "roots": [&root]}),
    )
    .unwrap_err();
    assert_eq!(e.code().as_str(), "RTL0016");

    let mut c = ctx(&reg, None);
    let e = call(
        &reg,
        &mut c,
        "read",
        json!({"sources": [&sv_file, &vhd], "roots": [&root]}),
    )
    .unwrap_err();
    assert_eq!(e.code().as_str(), "RTL0016");
}

#[test]
fn elaborate_vhdl_through_standin_worker() {
    use std::os::unix::fs::PermissionsExt;

    let reg = registry();
    let dir = tempfile::tempdir().unwrap();
    let fixture = format!("{}/vhdl_exchange/counter.json", frontend_tests());
    let vhd = format!("{}/vhdl/counter.vhd", frontend_tests());
    let script = dir.path().join("sc-ghdl-worker");
    let path = std::env::var("PATH").unwrap_or_default();
    std::fs::write(
        &script,
        format!(
            "#!/bin/sh\nexport PATH='{path}'\n\
             [ \"$1 $2 $3 $4 $5 $6\" = \"--request bundle.json --out exchange.json --sandbox-report sandbox.txt\" ] || exit 2\n\
             echo landlock > sandbox.txt\n\
             grep -q '\"sc-ghdl-request\"' bundle.json || exit 2\n\
             cp '{fixture}' exchange.json\n"
        ),
    )
    .unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();

    let digest = blake3::hash(&std::fs::read(&script).unwrap())
        .to_hex()
        .to_string();
    let manifest = dir.path().join("workers.json");
    std::fs::write(
        &manifest,
        json!({
            "format": 1,
            "workers": {"ghdl": {"path": script.to_str().unwrap(), "version": "fake", "blake3": digest}}
        })
        .to_string(),
    )
    .unwrap();
    let w = craft_worker::Workers::from_manifest(&manifest).unwrap();
    let scratch = dir.path().join("scratch");
    std::fs::create_dir(&scratch).unwrap();
    let mut c = ctx(&reg, Some((&w, &scratch)));

    let root = format!("SRC={}", Path::new(&vhd).parent().unwrap().display());
    call(
        &reg,
        &mut c,
        "read",
        json!({"sources": [&vhd], "roots": [&root]}),
    )
    .unwrap();
    let out = call(
        &reg,
        &mut c,
        "elaborate",
        json!({"top": ["counter"], "parameters": []}),
    )
    .unwrap();
    assert_eq!(out["modules"], 1);
    assert_eq!(out["tops"], json!(["counter"]));
    let d = design(&c);
    let printed = craft_word::print(word_of(&d), &d);
    assert!(printed.contains("en %5 rst async %8, %3"), "{printed}");
}

#[test]
fn elaborate_mixed_sv_and_vhdl_through_standin_workers() {
    use std::os::unix::fs::PermissionsExt;

    let reg = registry();
    let dir = tempfile::tempdir().unwrap();
    let ft = frontend_tests();
    let path = std::env::var("PATH").unwrap_or_default();

    // Stand-in slang worker dispatching by requested top module in bundle.json.
    let slang_script = dir.path().join("sc-slang-worker");
    std::fs::write(
        &slang_script,
        format!(
            "#!/bin/sh\nexport PATH='{path}'\n\
             [ \"$1 $2 $3 $4 $5 $6\" = \"--request bundle.json --out exchange.json --sandbox-report sandbox.txt\" ] || exit 2\n\
             echo landlock > sandbox.txt\n\
             if grep -q '\"top\":\\[\"library_cell\"\\]' bundle.json; then\n\
               cp '{ft}/exchange/library_cell.json' exchange.json\n\
             elif grep -q '\"top\":\\[\"ff_async_reset\"\\]' bundle.json; then\n\
               cp '{ft}/exchange/ff_async_reset.json' exchange.json\n\
             else\n\
               exit 2\n\
             fi\n"
        ),
    )
    .unwrap();
    std::fs::set_permissions(&slang_script, std::fs::Permissions::from_mode(0o755)).unwrap();

    // Stand-in GHDL worker dispatching by requested top entity in bundle.json.
    let ghdl_script = dir.path().join("sc-ghdl-worker");
    std::fs::write(
        &ghdl_script,
        format!(
            "#!/bin/sh\nexport PATH='{path}'\n\
             [ \"$1 $2 $3 $4 $5 $6\" = \"--request bundle.json --out exchange.json --sandbox-report sandbox.txt\" ] || exit 2\n\
             echo landlock > sandbox.txt\n\
             if grep -q '\"top\":\\[\"nand2_x1\"\\]' bundle.json; then\n\
               cp '{ft}/mixed/nand2_x1.json' exchange.json\n\
             elif grep -q '\"top\":\\[\"buf_x1\"\\]' bundle.json; then\n\
               cp '{ft}/mixed/buf_x1.json' exchange.json\n\
             elif grep -q '\"top\":\\[\"vhdl_top_sv_sub\"\\]' bundle.json; then\n\
               cp '{ft}/mixed/vhdl_top_sv_sub.json' exchange.json\n\
             else\n\
               exit 2\n\
             fi\n"
        ),
    )
    .unwrap();
    std::fs::set_permissions(&ghdl_script, std::fs::Permissions::from_mode(0o755)).unwrap();

    let slang_digest = blake3::hash(&std::fs::read(&slang_script).unwrap())
        .to_hex()
        .to_string();
    let ghdl_digest = blake3::hash(&std::fs::read(&ghdl_script).unwrap())
        .to_hex()
        .to_string();
    let manifest = dir.path().join("workers.json");
    std::fs::write(
        &manifest,
        json!({
            "format": 1,
            "workers": {
                "slang": {"path": slang_script.to_str().unwrap(), "version": "fake", "blake3": slang_digest},
                "ghdl": {"path": ghdl_script.to_str().unwrap(), "version": "fake", "blake3": ghdl_digest}
            }
        })
        .to_string(),
    )
    .unwrap();
    let w = craft_worker::Workers::from_manifest(&manifest).unwrap();

    // Direction 1: SystemVerilog top instantiating two VHDL submodules.
    let scratch1 = dir.path().join("scratch1");
    std::fs::create_dir(&scratch1).unwrap();
    let mut c = ctx(&reg, Some((&w, &scratch1)));
    let sv_root = format!("SV={ft}/rtl");
    let vhdl_root = format!("VHDL={ft}/mixed");
    call(
        &reg,
        &mut c,
        "read",
        json!({
            "sources": [
                format!("{ft}/rtl/library_cell.sv"),
                format!("{ft}/mixed/nand2_x1.vhd"),
                format!("{ft}/mixed/buf_x1.vhd"),
            ],
            "roots": [&sv_root, &vhdl_root],
            "compilation_unit": "single"
        }),
    )
    .unwrap();
    let out = call(
        &reg,
        &mut c,
        "elaborate",
        json!({"top": ["library_cell"], "parameters": []}),
    )
    .unwrap();
    assert_eq!(out["modules"], 3);
    assert_eq!(out["instances"], 2);
    assert_eq!(out["tops"], json!(["library_cell"]));
    let d = design(&c);
    let printed = craft_word::print(word_of(&d), &d);
    assert!(
        printed.contains("inst \"nand2_x1\" \"u_nand\""),
        "{printed}"
    );
    assert!(printed.contains("inst \"buf_x1\" \"u_buf\""), "{printed}");

    // Direction 2: VHDL top instantiating a SystemVerilog clocked submodule.
    let scratch2 = dir.path().join("scratch2");
    std::fs::create_dir(&scratch2).unwrap();
    let mut c2 = ctx(&reg, Some((&w, &scratch2)));
    call(
        &reg,
        &mut c2,
        "read",
        json!({
            "sources": [
                format!("{ft}/mixed/vhdl_top_sv_sub.vhd"),
                format!("{ft}/rtl/ff_async_reset.sv"),
            ],
            "roots": [&sv_root, &vhdl_root],
            "compilation_unit": "single"
        }),
    )
    .unwrap();
    let out2 = call(
        &reg,
        &mut c2,
        "elaborate",
        json!({"top": ["vhdl_top_sv_sub"], "parameters": []}),
    )
    .unwrap();
    assert_eq!(out2["modules"], 2);
    assert_eq!(out2["instances"], 1);
    assert_eq!(out2["tops"], json!(["vhdl_top_sv_sub"]));
    let d2 = design(&c2);
    let printed2 = craft_word::print(word_of(&d2), &d2);
    assert!(printed2.contains("module \"ff_async_reset\""), "{printed2}");
    assert!(
        printed2.contains("inst \"ff_async_reset\" \"u_ff\""),
        "{printed2}"
    );
    assert!(printed2.contains("rst async"), "{printed2}");
}

// ----- the reader astli -----

/// A context with no worker, `frontend.sv_reader` at `astli` and `sources` read as one
/// compilation unit for each file.
fn astli_ctx(reg: &Registry, dir: &Path, sources: &[(&str, &str)]) -> Ctx {
    let mut c = ctx(reg, None);
    c.env
        .knobs
        .insert("frontend.sv_reader".into(), KnobValue::Str("astli".into()));
    let paths: Vec<PathBuf> = sources
        .iter()
        .map(|(name, text)| {
            let path = dir.join(name);
            std::fs::write(&path, text).unwrap();
            path
        })
        .collect();
    let params = json!({
        "sources": paths,
        "roots": [format!("R={}", dir.display())],
        "compilation_unit": "per_file",
    });
    call(reg, &mut c, "read", params).unwrap();
    c
}

/// The code, the message and the text of the span of each diagnostic, in `text`.
fn shown<'a>(diags: &'a [Diagnostic], text: &'a str) -> Vec<(&'a str, &'a str, &'a str)> {
    let at = |d: &Diagnostic| match d.locations.first() {
        Some(craft_api::diag::Location::Span { file, start, end }) => {
            assert_eq!(file, "R/t.sv");
            &text[craft_api::diag::text_index(*start)..craft_api::diag::text_index(*end)]
        }
        _ => "",
    };
    diags
        .iter()
        .map(|d| (d.code().as_str(), d.message.as_str(), at(d)))
        .collect()
}

/// `elaborate` with the reader `astli` needs no worker. It gives the Word IR that the slang
/// path gives, commits the same extensions, and records the request that `equiv.frontend`
/// sends to the slang worker.
#[test]
fn elaborate_with_astli_needs_no_worker() {
    let reg = registry();
    let dir = tempfile::tempdir().unwrap();
    let text = std::fs::read_to_string(sv()).unwrap();
    let mut c = astli_ctx(&reg, dir.path(), &[("t.sv", &text)]);
    let out = call(
        &reg,
        &mut c,
        "elaborate",
        json!({"top": ["ff_async_reset"]}),
    )
    .unwrap();
    assert_eq!(out["modules"], 1);
    assert_eq!(out["tops"], json!(["ff_async_reset"]));
    let d = design(&c);
    let printed = craft_word::print(word_of(&d), &d);
    // The passes of the command ran: the hold of the register is its enable.
    assert!(printed.contains(" rst async"), "{printed}");
    assert!(printed.contains(" en %"), "{printed}");
    assert!(d.ext::<WordIr>(&WORD_GOLDEN).is_some());
    let bundle = d
        .ext::<craft_frontend::elab_bundle::ElabBundle>(&craft_frontend::elab_bundle::ELAB_BUNDLE)
        .unwrap()
        .bytes();
    let bundle = String::from_utf8(bundle.clone()).unwrap();
    assert!(bundle.contains(r#""top":["ff_async_reset"]"#), "{bundle}");
    c.db.undo().unwrap();
    assert!(design(&c).ext::<WordIr>(&WORD).is_none());
}

/// Each module of a later parameter set is linked to its definition, as with slang.
#[test]
fn elaborate_with_astli_links_the_parameter_sets() {
    let reg = registry();
    let dir = tempfile::tempdir().unwrap();
    let text = "module a #(parameter int W = 1) (input logic [W-1:0] x, output logic [W-1:0] y);
  assign y = ~x;
endmodule
module t #(parameter int N = 2) (input logic [N-1:0] x, output logic [N-1:0] y, output logic z);
  a #(.W(N)) u (.x, .y);
  a v (.x(x[0]), .y(z));
endmodule
";
    let mut c = astli_ctx(&reg, dir.path(), &[("t.sv", text)]);
    let params = json!({"top": ["t"], "parameters": ["N=5"]});
    let out = call(&reg, &mut c, "elaborate", params).unwrap();
    assert_eq!(out["modules"], 3);
    let d = design(&c);
    let printed = craft_word::print(word_of(&d), &d);
    assert!(printed.contains(r#"input "x" : i5"#), "{printed}");
    let record = d.ext::<craft_db::HierRecord>(&craft_db::HIER).unwrap();
    let sets = record.parameter_sets();
    assert_eq!(sets.len(), 1, "{sets:?}");
    assert_eq!(sets[0].1, "a");
}

/// What the result leaves out and what it may get wrong is said once, at its place, and the
/// settings that change what is read are notes.
#[test]
fn the_findings_of_astli_are_diagnostics() {
    let reg = registry();
    let dir = tempfile::tempdir().unwrap();
    let text = "module leaf (input var bit v, output bit w);
  assign w = v;
endmodule
module t (input logic a, output logic y, z, output bit w);
  leaf u (.w);
  // synthesis translate_off
  initial $display(\"on\");
  // synthesis translate_on
  logic open;
  (* mark *) logic b;
  (* mark *) logic c;
  assign b = a;
  assign c = ~b;
  assign y = c & open;
`ifdef SYNTHESIS
  assign z = a;
`endif
endmodule
";
    let mut c = astli_ctx(&reg, dir.path(), &[("t.sv", text)]);
    call(&reg, &mut c, "elaborate", json!({"top": ["t"]})).unwrap();
    let all = emitted(&mut c);
    assert_eq!(
        shown(&all, text),
        [
            (
                "RTL0415",
                "the macro SYNTHESIS is defined; defines in effect: SYNTHESIS=1",
                ""
            ),
            (
                "RTL0414",
                "text between a start and an end comment is skipped: 1 region skipped",
                ""
            ),
            (
                "RTL0440",
                "the attribute `mark` has no effect (2 uses)",
                "mark"
            ),
            (
                "RTL0284",
                "nothing drives the port `v` of `u`; it reads the default value of its type",
                "leaf u (.w)"
            ),
            (
                "RTL0439",
                "nothing drives the bits 0 to 0 of `open`",
                "open"
            ),
        ]
    );
    assert_eq!(all[4].payload, json!({"astli": "undriven"}));
    // With both knobs off nothing is said of them, and the text is read.
    for knob in ["frontend.translate_off", "frontend.synthesis_define"] {
        c.env.knobs.insert(knob.into(), KnobValue::Bool(false));
    }
    call(&reg, &mut c, "elaborate", json!({"top": ["t"]})).unwrap();
    let all = emitted(&mut c);
    let codes: Vec<&str> = all.iter().map(|d| d.code().as_str()).collect();
    assert!(
        !codes.contains(&"RTL0414") && !codes.contains(&"RTL0415"),
        "{codes:?}"
    );
    assert!(
        all.iter().any(|d| d.message.contains("`z`")),
        "`z` is driven without the define: {all:?}"
    );
}

/// Each reason that there is no Word IR has its code, and none of them changes the design.
#[test]
fn a_design_that_astli_does_not_read_is_refused() {
    let reg = registry();
    let good = "module t (input logic a, output logic y);\n  assign y = a;\nendmodule\n";
    let run = |text: &str, params: Value| -> (Vec<Diagnostic>, bool) {
        let dir = tempfile::tempdir().unwrap();
        let mut c = astli_ctx(&reg, dir.path(), &[("t.sv", text)]);
        let before = c.db.snapshot().epoch;
        let e = call(&reg, &mut c, "elaborate", params).unwrap_err();
        let mut all = vec![e];
        all.extend(emitted(&mut c));
        (all, c.db.snapshot().epoch == before)
    };
    let text = "module t (input logic a, output logic y);\n  assign y = nowhere;\nendmodule\n";
    let (all, same) = run(text, json!({"top": ["t"]}));
    assert!(same);
    let first = shown(&all, text)[0];
    assert_eq!((first.0, first.2), ("RTL0438", "nowhere"));
    let text = "module t (ref logic a, ref logic b, output logic y);\n  assign y = a;\nendmodule\n";
    let (all, same) = run(text, json!({"top": ["t"]}));
    assert!(same);
    let uses = shown(&all, text);
    assert_eq!(uses.len(), 2, "every use is said: {uses:?}");
    assert!(uses.iter().all(|u| u.0 == "RTL0441"), "{uses:?}");
    let text = "module t (inout wire a, output logic y);\n  assign y = ~a;\nendmodule\n";
    let (all, same) = run(text, json!({"top": ["t"]}));
    assert!(same);
    let message = "logic reads the inout `a`; tri-state logic on an inout is not supported";
    assert_eq!(shown(&all, text), [("RTL0272", message, "y = ~a")]);
    for (params, message) in [
        (json!({"top": ["u"]}), "no source declares the module `u`"),
        (
            json!({"top": ["t"], "parameters": ["N=1"]}),
            "the parameter `N` of `t` is not declared",
        ),
    ] {
        let (all, same) = run(good, params);
        assert!(same);
        assert_eq!(shown(&all, good), [("RTL0442", message, "")]);
    }
}

/// With the reader `astli` an instance is a library cell by the name of an undeclared module, by
/// an `extern` module and by an entry of `black_boxes`, and what does not fit has its own code.
#[test]
fn elaborate_with_astli_binds_library_cells() {
    use crate::pin_role_users::{lib_set, master, pin};
    use craft_db::library::PinDirection::{Input, Output};
    let reg = registry();
    let dir = tempfile::tempdir().unwrap();
    let text = "extern module BUF (input logic A, output logic Y);
module mem #(parameter int unsigned N = 1) (input logic [1:0] A, output logic Y);
endmodule
module t (input logic [1:0] a, output logic [2:0] y);
  INV u_inv (.A(a[0]), .Y(y[0]));
  BUF u_buf (.A(a[1]), .Y(y[1]));
  mem #(.N(4)) u_mem (.A(a), .Y(y[2]));
endmodule
";
    let mut c = astli_ctx(&reg, dir.path(), &[("t.sv", text)]);
    let entry = |module: &str, cell: &str| {
        let parameters = json!(["N=32'd4"]);
        json!({"module": module, "parameters": parameters, "cell": cell})
    };
    let with = |boxes: &[Value]| json!({"top": ["t"], "black_boxes": boxes});
    let e = call(&reg, &mut c, "elaborate", with(&[])).unwrap_err();
    assert_ne!(e.code().as_str(), "RTL0443", "{e:?}");

    let one = |name| master(name, vec![pin("A", Input), pin("Y", Output)]);
    let sram = vec![pin("A[0]", Input), pin("A[1]", Input), pin("Y", Output)];
    let libs = lib_set(vec![
        one("INV"),
        one("BUF"),
        one("HARD"),
        master("SRAM4", sram),
    ]);
    let mut t = c.db.begin();
    t.set_libs(libs).unwrap();
    let _ = t.commit("libs");
    let e = call(&reg, &mut c, "elaborate", with(&[])).unwrap_err();
    assert_eq!(shown(&[e], text)[0].0, "RTL0278");
    let e = call(&reg, &mut c, "elaborate", with(&[entry("mem", "HARD")])).unwrap_err();
    let e = [e];
    let (code, message, at) = shown(&e, text)[0];
    assert_eq!((code, at), ("RTL0267", "mem"));
    assert!(message.contains("the pin `A[0]`"), "{message}");
    let _ = emitted(&mut c);

    let boxes = with(&[entry("mem", "SRAM4"), entry("gone", "SRAM4")]);
    let out = call(&reg, &mut c, "elaborate", boxes).unwrap();
    assert_eq!((&out["modules"], &out["instances"]), (&json!(4), &json!(3)));
    let all = emitted(&mut c);
    let unused: Vec<&str> = all
        .iter()
        .filter(|d| d.code().as_str() == "RTL0268")
        .map(|d| d.message.as_str())
        .collect();
    assert_eq!(unused.len(), 1, "{all:?}");
    assert!(unused[0].contains("`gone`"), "{unused:?}");
    let d = design(&c);
    let printed = craft_word::print(word_of(&d), &d);
    for (cell, instance) in [("INV", "u_inv"), ("BUF", "u_buf"), ("SRAM4", "u_mem")] {
        let inst = format!("inst \"{cell}\" \"{instance}\"");
        assert!(printed.contains(&inst), "{printed}");
        assert!(
            printed.contains(&format!("library \"{cell}\"")),
            "{printed}"
        );
    }
}

/// A pad goes through the hierarchy to the pin of a cell with the reader `astli`, and a port that
/// is declared with a direction gives a note.
#[test]
fn elaborate_with_astli_joins_pads() {
    use crate::pin_role_users::{lib_set, master, pin};
    use craft_db::library::PinDirection::{Inout, Output};
    let reg = registry();
    let dir = tempfile::tempdir().unwrap();
    let text = "module wrap (input wire pad, output logic y);
  PAD u_pad (.IO(pad), .Y(y));
endmodule
module t (inout wire [1:0] io, output logic [1:0] y);
  wrap u [1:0] (.pad(io), .y(y));
endmodule
";
    let mut c = astli_ctx(&reg, dir.path(), &[("t.sv", text)]);
    let pad = master("PAD", vec![pin("IO", Inout), pin("Y", Output)]);
    let mut t = c.db.begin();
    t.set_libs(lib_set(vec![pad])).unwrap();
    let _ = t.commit("libs");
    call(&reg, &mut c, "elaborate", json!({"top": ["t"]})).unwrap();
    let all = emitted(&mut c);
    let notes: Vec<_> = all
        .into_iter()
        .filter(|d| d.code().as_str() == "RTL0279")
        .collect();
    let message = "port `pad` of module `wrap` is declared input and is on a pad wire (an `inout` pin); it is lowered as an `inout` port";
    assert_eq!(shown(&notes, text), [("RTL0279", message, "pad")]);
    let d = design(&c);
    let printed = craft_word::print(word_of(&d), &d);
    for entry in [
        "attach \"pad\" port \"pad\" 0..1, pin \"u_pad\" \"IO\" 0..1",
        "attach \"io[1]\" port \"io\" 1..2, pin \"u[1]\" \"pad\" 0..1",
    ] {
        assert!(printed.contains(entry), "{printed}");
    }
}

/// The files of one compilation unit are read with `astli`, a setting that only slang has gives
/// a note and changes nothing, and a design with VHDL stops the run.
#[test]
fn what_astli_does_with_the_settings_of_read_and_slang() {
    let reg = registry();
    let dir = tempfile::tempdir().unwrap();
    let text = "module t (input logic a, output logic y);\n  assign y = `INV(a);\nendmodule\n";
    let (u, t) = (dir.path().join("u.sv"), dir.path().join("t.sv"));
    std::fs::write(&u, "`define INV(x) (~x)\n").unwrap();
    std::fs::write(&t, text).unwrap();
    let of_files = |files: &[&Path], unit: &str| {
        let mut c = ctx(&reg, None);
        let astli = KnobValue::Str("astli".into());
        c.env.knobs.insert("frontend.sv_reader".into(), astli);
        let mut params = read_params(files);
        params["compilation_unit"] = json!(unit);
        call(&reg, &mut c, "read", params).unwrap();
        c
    };
    let top = json!({"top": ["t"]});
    let mut c = of_files(&[&u, &t], "per_file");
    let e = call(&reg, &mut c, "elaborate", top.clone()).unwrap_err();
    assert_eq!(e.code().as_str(), "RTL0438", "{e:?}");

    let mut c = of_files(&[&u, &t], "single");
    let mut run = |of_slang: &[(&str, KnobValue)]| {
        for (knob, value) in of_slang {
            c.env.knobs.insert((*knob).into(), value.clone());
        }
        call(&reg, &mut c, "elaborate", top.clone()).unwrap();
        let all = emitted(&mut c);
        let notes = all.iter().filter(|d| d.code().as_str() == "RTL0446");
        let notes: Vec<String> = notes.map(|d| d.message.clone()).collect();
        let d = design(&c);
        (craft_word::print(word_of(&d), &d), notes)
    };
    let (plain, notes) = run(&[]);
    assert!(plain.contains(" not %"), "{plain}");
    assert_eq!(notes, Vec::<String>::new());
    let (compat, before) = ("frontend.compat", "frontend.allow_use_before_declare");
    let (same, notes) = run(&[
        (compat, KnobValue::Str("vcs".into())),
        (before, KnobValue::Bool(true)),
    ]);
    assert_eq!(same, plain);
    let said = |knob| format!("the knob `{knob}` has no effect on the reader `astli`");
    assert_eq!(notes, [said(compat), said(before)]);

    let v = dir.path().join("v.vhd");
    std::fs::write(&v, "entity v is\nend entity;\n").unwrap();
    let mut c = of_files(&[&t, &v], "per_file");
    let e = call(&reg, &mut c, "elaborate", top).unwrap_err();
    assert_eq!(e.code().as_str(), "RTL0443");
    assert!(e.message.contains("VHDL"), "{e:?}");
}
