//! Why this file is Rust: an ignored time measurement of `lower` that asserts nothing.
//!
//! Time of `lower` and of its self-check on a generated design (ignored: it measures, it does
//! not assert; `bit-lowering.md` holds the numbers).
//!
//! Run: `SC_LOWER_PAIRS=2000 nix develop -c cargo test -p sc-synth --release --test
//! lower_measure -- --ignored --nocapture`.

#![allow(
    clippy::unwrap_used,
    clippy::disallowed_methods,
    reason = "a measurement: it reads the wall clock and prints"
)]

use std::sync::Arc;
use std::time::Instant;

use craft_db::{LibSet, LoadedLib};
use craft_word::{OpId, OpKind, OpSpec, ValueId, WModuleId, WordIr};
use sc_libbuild::{LibInputs, SourceFile, build};
use sc_synth::lower::check::self_check;
use sc_synth::{DontUse, LowerOpts, MatchLib, lower};

fn file(path: &std::path::Path) -> SourceFile {
    SourceFile {
        bytes: std::fs::read(path).unwrap(),
        path: path.display().to_string(),
    }
}

fn sky130() -> LibSet {
    let dir = craft_testdata::sky130_hd();
    let mut cells: Vec<_> = std::fs::read_dir(dir.join("cells"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "lef"))
        .collect();
    cells.sort();
    let inputs = LibInputs {
        liberty: file(&dir.join("sky130_fd_sc_hd__tt_025C_1v80.lib")),
        tech_lef: file(&dir.join("sky130_fd_sc_hd__nom.tlef")),
        cell_lefs: cells.iter().map(|p| file(p)).collect(),
    };
    let built = build(&inputs, "test").unwrap();
    let lib = LoadedLib {
        path: "sky130".to_owned(),
        digest: [0; 32],
        library: Arc::new(built.library),
    };
    LibSet::from_libraries("tt", vec![lib]).unwrap()
}

fn val(ir: &WordIr, op: OpId) -> ValueId {
    ValueId::new(ir.op_results(op).start)
}

fn add(ir: &mut WordIr, m: WModuleId, spec: OpSpec<'_>) -> OpId {
    ir.add_op(m, spec, None, None).unwrap()
}

/// `pairs` pairs of one-bit registers; each register is enabled by the complement of the other
/// one, so no register can be lowered before the other and every pair needs placeholders.
fn coupled(pairs: u32) -> WordIr {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let op = add(
        &mut ir,
        m,
        OpSpec::Input {
            name: "clk",
            width: 1,
        },
    );
    let clk = val(&ir, op);
    for i in 0..pairs {
        let name = format!("d{i}");
        let op = add(
            &mut ir,
            m,
            OpSpec::Input {
                name: &name,
                width: 1,
            },
        );
        let d = val(&ir, op);
        let mut regs = Vec::new();
        for k in 0..2 {
            let name = format!("q{i}_{k}");
            let spec = OpSpec::Reg {
                name: &name,
                clk,
                d,
                en: Some(d),
                reset: None,
            };
            regs.push(add(&mut ir, m, spec));
        }
        for k in 0..2 {
            let other = val(&ir, regs[1 - k]);
            let n = add(
                &mut ir,
                m,
                OpSpec::Nary {
                    kind: OpKind::Not,
                    args: &[other],
                },
            );
            let nv = val(&ir, n);
            ir.set_arg(regs[k], 2, nv).unwrap();
            let q = val(&ir, regs[k]);
            let name = format!("o{i}_{k}");
            add(
                &mut ir,
                m,
                OpSpec::Output {
                    name: &name,
                    value: q,
                },
            );
        }
    }
    ir
}

#[test]
#[ignore = "measurement"]
fn measure_lowering() {
    let pairs: u32 = std::env::var("SC_LOWER_PAIRS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(2000);
    let libs = sky130();
    let lib = MatchLib::new(&libs, &DontUse::none()).unwrap();
    let ir = coupled(pairs);
    let t = Instant::now();
    let l = lower(&ir, &libs, &lib, &LowerOpts::default()).unwrap_or_else(|d| panic!("{d:#?}"));
    let lower_s = t.elapsed().as_secs_f64();
    let t = Instant::now();
    let found = self_check(&ir, &l, 16, 7).unwrap();
    let check_s = t.elapsed().as_secs_f64();
    assert!(found.is_empty(), "{found:?}");
    println!(
        "registers {}, nodes {}, lower {lower_s:.3} s, self-check (16 words) {check_s:.3} s",
        2 * pairs,
        l.bit.node_count()
    );
}
