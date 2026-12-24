//! Agreement of the own checker with the pinned certifaiger, both with the real tools
//! (`CaDiCaL`, lrat-trim).
//!
//! These tests need the tool manifest of `nix develop .#synth` (`SC_EQUIV_TOOLS`), so they are
//! `#[ignore]`. Run them with
//! `nix develop .#synth -c cargo nextest run -p sc-equiv-cert agree --run-ignored only`.
//! They fail when the manifest is missing.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;

use sc_equiv_cert::aiger::{Aig, read};
use sc_equiv_cert::certifaiger::{CertOutcome, EXPECT, invocation, judge};
use sc_equiv_cert::check::{Options, check_files};
use sc_equiv_cert::solver::ProcessSolver;

use crate::{fixture, repo};

pub fn check_script() -> PathBuf {
    let m = std::env::var("SC_EQUIV_TOOLS")
        .expect("SC_EQUIV_TOOLS is not set (run under `nix develop .#synth`)");
    let j: serde_json::Value = serde_json::from_slice(&std::fs::read(m).unwrap()).unwrap();
    PathBuf::from(j["tools"]["certifaiger"]["path"].as_str().unwrap())
}

/// The verdict as a list of failed obligation names; `None` for a refusal or another outcome.
fn reference(model: &Path, witness: &Path, tmp: &Path) -> Option<Vec<String>> {
    let (args, expect) = invocation(model, witness);
    let out = Command::new(check_script())
        .args(args)
        .env_clear()
        .env("TMPDIR", tmp)
        .env("LC_ALL", "C")
        .output()
        .unwrap();
    match judge(&expect, out.status.code(), &out.stdout, &out.stderr).outcome {
        CertOutcome::Accepted => Some(Vec::new()),
        CertOutcome::Rejected { failed } => {
            Some(failed.iter().map(|o| o.name().to_owned()).collect())
        }
        other => {
            let _ = EXPECT;
            eprintln!("certifaiger: {other:?}");
            None
        }
    }
}

fn ours(
    model: &Path,
    witness: &Path,
    tmp: &Path,
    threads: usize,
    sweep: bool,
    points: &[(u32, u32)],
) -> Option<Vec<String>> {
    let solver = ProcessSolver::beside(&check_script(), tmp.to_owned());
    let o = Options {
        threads,
        sweep,
        simulate: sweep,
        points,
        ..Options::default()
    };
    match check_files(model, witness, &solver, &o) {
        Ok(r) => Some(
            r.failed_kinds()
                .iter()
                .map(|k| k.name().to_owned())
                .collect(),
        ),
        Err(e) => {
            eprintln!("own: {e}");
            None
        }
    }
}

/// Writes a circuit in ASCII form with its properties as bad states.
fn write_aag(a: &Aig, p: &Path) {
    let (i, l) = (a.inputs, a.latch_count());
    let mut s = format!(
        "aag {} {i} {l} 0 {} {}\n",
        a.maxvar(),
        a.and_count(),
        a.props.len()
    );
    for k in 0..i {
        writeln!(s, "{}", 2 * (k + 1)).unwrap();
    }
    for (k, x) in a.latches.iter().enumerate() {
        let k = u32::try_from(k).unwrap();
        writeln!(s, "{} {} {}", 2 * (i + 1 + k), x.next, x.reset).unwrap();
    }
    for b in &a.props {
        writeln!(s, "{b}").unwrap();
    }
    for (k, [x, y]) in a.ands.iter().enumerate() {
        let k = u32::try_from(k).unwrap();
        writeln!(s, "{} {x} {y}", 2 * (i + l + 1 + k)).unwrap();
    }
    std::fs::write(p, s).unwrap();
}

fn load(p: &Path) -> Aig {
    read(std::fs::read(p).unwrap().as_slice()).unwrap()
}

/// The pairs of the repository: the fixtures of this crate, of the search, and of the nix
/// install check.
fn pairs() -> Vec<(PathBuf, PathBuf)> {
    let mut v: Vec<(PathBuf, PathBuf)> = [
        ("model.aag", "witness.aag"),
        ("comb-model.aag", "comb-witness.aag"),
        ("model.aag", "forged.aag"),
        ("model.aag", "transition.aag"),
        ("model.aag", "base.aag"),
        ("model.aag", "several.aag"),
        ("ind-model.aag", "ind-witness.aag"),
        ("sweep-model.aag", "sweep-model.aag"),
        ("sweep-model.aag", "sweep-witness.aag"),
        ("hint-model.aag", "hint-model.aag"),
        ("merge-model.aag", "merge-model.aag"),
        ("pair-model.aag", "pair-transition.aag"),
        ("cut-model.aag", "cut-model.aag"),
        ("closure-model.aag", "closure-model.aag"),
    ]
    .iter()
    .map(|(m, w)| (fixture(m), fixture(w)))
    .collect();
    // The cut models and witnesses of the cone of a partial certificate (`cone.rs` of
    // `sc-equiv`): the cone alone is rejected, the cut closed under the lemmas is accepted.
    for n in [
        "cone-class-old",
        "cone-class-new",
        "cone-gate-old",
        "cone-gate-new",
        // A witness with an extra gate that defines a sum bit: accepted, and the same with a
        // wrong definition: rejected.
        "cone-extra-ok",
        "cone-extra-wrong",
    ] {
        v.push((
            fixture(&format!("{n}.model.aag")),
            fixture(&format!("{n}.witness.aag")),
        ));
    }
    let d = repo("crates/sc-equiv-cert/tests/fixtures/search");
    for n in ["two_counters", "x_miter", "x_cover_pair", "x_cover_triple"] {
        v.push((
            d.join(format!("{n}.model.aag")),
            d.join(format!("{n}.witness.aag")),
        ));
    }
    let n = repo("nix/certifaiger-test");
    v.push((n.join("model.aag"), n.join("witness.aag")));
    v.push((n.join("model.aag"), n.join("forged.aag")));
    v.push((n.join("comb-model.aag"), n.join("comb-witness.aag")));
    v
}

fn agree(model: &Path, witness: &Path, tmp: &Path) -> Vec<String> {
    let r = reference(model, witness, tmp).expect("certifaiger decides");
    // The hints of the sweep tests, for their fixtures.
    let hints: &[(u32, u32)] = match witness.file_name().and_then(|n| n.to_str()) {
        Some("cut-model.aag") => &crate::sweep::CUT_HINTS,
        Some("closure-model.aag") => &crate::sweep::CLOSURE_HINT,
        _ => &[],
    };
    for (threads, sweep) in [(1, true), (4, true), (1, false)] {
        let o = ours(model, witness, tmp, threads, sweep, hints).expect("own checker decides");
        assert_eq!(
            r,
            o,
            "{} {} threads {threads} sweep {sweep}",
            model.display(),
            witness.display()
        );
    }
    r
}

#[test]
#[ignore = "needs the pinned tools of nix develop .#synth"]
fn every_pair_of_the_repository() {
    let tmp = tempfile::tempdir().unwrap();
    let mut rejected = 0;
    for (m, w) in pairs() {
        if !agree(&m, &w, tmp.path()).is_empty() {
            rejected += 1;
        }
    }
    assert_eq!(rejected, 14);
}

/// The certificates of the hold-constant sign-off fixtures (`hold_run.rs` of `sc-equiv`: a
/// register that only holds its reset value is replaced by its constant): the search proves
/// each case, and certifaiger and the own checker both accept the certificate, whatever the
/// thread count and the sweep.
#[test]
#[ignore = "needs the pinned tools of nix develop .#synth"]
fn hold_constant_certificates_are_accepted_by_both() {
    let tmp = tempfile::tempdir().unwrap();
    for n in [
        "hold-async",
        "hold-sync",
        "hold-and",
        "hold-en0",
        "hold-constd",
        "hold-loop",
    ] {
        let failed = agree(
            &fixture(&format!("{n}.model.aig")),
            &fixture(&format!("{n}.witness.aig")),
            tmp.path(),
        );
        assert!(failed.is_empty(), "{n}: {failed:?}");
    }
}

/// The certificates of the sign-off with held inputs (`scan_signoff.rs` of `sc-equiv`: a scan
/// flop with the scan enable held at 0 and a shared port held at 0): both checkers accept them.
#[test]
#[ignore = "needs the pinned tools of nix develop .#synth"]
fn held_input_certificates_are_accepted_by_both() {
    let tmp = tempfile::tempdir().unwrap();
    for n in ["scan-ff", "scan-comb"] {
        let failed = agree(
            &fixture(&format!("{n}.model.aig")),
            &fixture(&format!("{n}.witness.aig")),
            tmp.path(),
        );
        assert!(failed.is_empty(), "{n}: {failed:?}");
    }
}

/// Certificates of the engine `cones` as invariants of the miter from reset (`cones_oracle.rs` of
/// `sc-equiv`): the register map of an accepted one is an inductive invariant for both checkers, and
/// one with the complement of an entry is not.
#[test]
#[ignore = "needs the pinned tools of nix develop .#synth"]
fn register_maps_of_the_engine_cones_are_judged_alike() {
    let tmp = tempfile::tempdir().unwrap();
    for (name, accepted) in [("ok", true), ("wrong", false)] {
        for k in 0..6 {
            let n = format!("cone-map-{name}{k}");
            let failed = agree(
                &fixture(&format!("{n}.model.aig")),
                &fixture(&format!("{n}.witness.aig")),
                tmp.path(),
            );
            assert_eq!(failed.is_empty(), accepted, "{n}: {failed:?}");
        }
    }
}

/// Seeded wrong certificates of the search fixtures: every lemma dropped in turn, every
/// witness latch with a negated next state, every constant witness reset flipped.
#[test]
#[ignore = "needs the pinned tools of nix develop .#synth"]
fn seeded_wrong_certificates() {
    let tmp = tempfile::tempdir().unwrap();
    let d = repo("crates/sc-equiv-cert/tests/fixtures/search");
    let mut rejected = [0u32; 3];
    let mut total = [0u32; 3];
    for name in ["two_counters", "x_miter", "x_cover_pair", "x_cover_triple"] {
        let m = d.join(format!("{name}.model.aag"));
        let w = load(&d.join(format!("{name}.witness.aag")));
        let n_model = load(&m).props.len();
        let mut mutants: Vec<(usize, Aig)> = Vec::new();
        // Lemmas come after the model's bads in the witness.
        for k in n_model..w.props.len() {
            let mut x = w.clone();
            x.props.remove(k);
            mutants.push((0, x));
        }
        for j in 0..w.latches.len() {
            let mut x = w.clone();
            x.latches[j].next ^= 1;
            mutants.push((1, x));
            if w.latches[j].reset < 2 {
                let mut y = w.clone();
                y.latches[j].reset ^= 1;
                mutants.push((2, y));
            }
        }
        for (i, (kind, x)) in mutants.iter().enumerate() {
            let p = tmp.path().join(format!("{name}-{i}.aag"));
            write_aag(x, &p);
            total[*kind] += 1;
            if !agree(&m, &p, tmp.path()).is_empty() {
                rejected[*kind] += 1;
            }
        }
    }
    eprintln!("rejected {rejected:?} of {total:?} (dropped lemma, wrong latch, flipped reset)");
    // Every negated next state and every flipped reset is wrong; some dropped lemmas are not
    // needed, but some are.
    assert_eq!(rejected[1], total[1]);
    assert_eq!(rejected[2], total[2]);
    assert!(rejected[0] > 0);
}

/// The certificates of the don't-care rule (`dont_care_cert.rs` of `sc-equiv`): a register that
/// stores an x while the netlist resolves it otherwise than the value rail of gold. Witness A
/// (the full proof, the lemma "the gold bit is 0" guarded by the gold x rail) is accepted by both
/// checkers. Witness B is the witness of the run with the guard dropped in
/// `Reduced::back_rails`: the lemma is false in a reachable state, so both checkers reject it,
/// and with the same failed checks.
#[test]
#[ignore = "needs the pinned tools of nix develop .#synth"]
fn dont_care_certificates_are_judged_alike() {
    let tmp = tempfile::tempdir().unwrap();
    let failed = agree(
        &fixture("dc-reg.model.aig"),
        &fixture("dc-reg.witness.aig"),
        tmp.path(),
    );
    assert!(failed.is_empty(), "witness A: {failed:?}");
    let failed = agree(
        &fixture("dc-reg.model.aig"),
        &fixture("dc-reg-unguarded.witness.aig"),
        tmp.path(),
    );
    assert!(!failed.is_empty(), "the unguarded pair must be rejected");
    eprintln!("unguarded witness fails: {failed:?}");
}

/// Case C: the partial certificate of the same model with one output left open
/// (`dc-reg-part.*`, from `dc_reg_hold`). The run's own witness must be accepted by both
/// checkers.
#[test]
#[ignore = "needs the pinned tools of nix develop .#synth"]
fn dont_care_partial_certificate_is_accepted_by_both() {
    let tmp = tempfile::tempdir().unwrap();
    let failed = agree(
        &fixture("dc-reg-part.model.aig"),
        &fixture("dc-reg-part.witness.aig"),
        tmp.path(),
    );
    assert!(failed.is_empty(), "case C: {failed:?}");
}
