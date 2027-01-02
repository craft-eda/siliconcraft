//! The parity harness, and the structural hashing against the recorded output of ABC.

use std::path::PathBuf;

use craft_logic::LocalLit;
use craft_logic::inc::IncAig;
use craft_logic::net::from_aig;
use craft_logic::parity::{
    Compare, Recipe, Verdict, check, data_dir, equivalent, raw_inputs, regenerate, rows, run,
};

use super::build::Mod;

#[test]
fn strash_is_node_for_node_the_output_of_abc_strash() {
    let reports = check(&data_dir(), "strash", Compare::Isomorphic, &from_aig).unwrap();
    assert_eq!(reports.len(), raw_inputs().len());
    for r in &reports {
        assert_eq!(r.verdict, Verdict::Isomorphic, "{}", r.name);
        assert_eq!(r.ours, r.reference, "{}", r.name);
    }
}

#[test]
fn the_recorded_rows_name_their_source() {
    let rs = rows(&data_dir(), "strash").unwrap();
    assert_eq!(rs.len(), raw_inputs().len());
    for r in rs {
        assert!(
            r.command.contains("strash") && r.command.contains("{in}"),
            "{}",
            r.name
        );
        assert_eq!(r.tool, "abc");
        assert_eq!(r.commit.len(), 40, "{}", r.name);
        assert!(r.input.exists() && r.expected.exists());
    }
}

/// The port with its first output negated: a different function and a different network.
fn wrong(aig: &craft_aiger::Aig) -> Result<IncAig, craft_logic::NetError> {
    let x = from_aig(aig)?;
    let mut y = IncAig::new(x.num_inputs());
    // Copy by the builders, then negate the first output.
    let y = {
        let mut map = vec![LocalLit::FALSE; x.num_nodes() as usize];
        for i in 0..x.num_inputs() {
            map[(1 + i) as usize] = y.input(i);
        }
        for (n, g) in x.gates() {
            let a = map[g.fanins[0].node() as usize].not_if(g.fanins[0].is_compl());
            let b = map[g.fanins[1].node() as usize].not_if(g.fanins[1].is_compl());
            map[n as usize] = y.and(a, b);
        }
        for (k, o) in x.outputs().iter().enumerate() {
            let l = map[o.node() as usize].not_if(o.is_compl());
            y.add_output(if k == 0 { l.not() } else { l });
        }
        y
    };
    Ok(y)
}

#[test]
fn a_port_with_a_wrong_output_fails_both_comparisons() {
    for how in [Compare::Isomorphic, Compare::Equivalent] {
        let e = check(&data_dir(), "strash", how, &wrong).unwrap_err();
        assert!(
            e.contains("dup_and") && e.contains("adder4"),
            "{how:?}: {e}"
        );
    }
    let reports = run(&data_dir(), "strash", Compare::Equivalent, &wrong).unwrap();
    assert!(
        reports
            .iter()
            .all(|r| matches!(r.verdict, Verdict::Different(_)))
    );
}

#[test]
fn equivalent_is_exhaustive_up_to_sixteen_inputs_and_sampled_above() {
    let build = |n: u32, flip_last: bool| {
        let mut x = Mod::new(n);
        let mut acc = x.input(0);
        for i in 1..n {
            let l = x.input(i);
            acc = x.xor(acc, l);
        }
        x.add_output(if flip_last { acc.not() } else { acc });
        x.net()
    };
    assert_eq!(
        equivalent(&build(16, false), &build(16, false)),
        Ok((true, true))
    );
    assert_eq!(
        equivalent(&build(16, false), &build(16, true)),
        Ok((false, true))
    );
    assert_eq!(
        equivalent(&build(20, false), &build(20, false)),
        Ok((true, false))
    );
    assert_eq!(
        equivalent(&build(20, false), &build(20, true)),
        Ok((false, false))
    );
    assert!(equivalent(&build(3, false), &build(4, false)).is_err());
    // A difference on one row of 2^16 is found by the exhaustive run.
    let mut a = IncAig::new(16);
    let mut all = LocalLit::TRUE;
    for i in 0..16 {
        let l = a.input(i);
        all = a.and(all, l);
    }
    a.add_output(all);
    let mut b = IncAig::new(16);
    b.add_output(LocalLit::FALSE);
    assert_eq!(equivalent(&a, &b), Ok((false, true)));
}

#[test]
fn an_index_with_another_header_is_refused() {
    let dir: PathBuf = std::env::temp_dir().join(format!("sc-logic-parity-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("p")).unwrap();
    std::fs::write(dir.join("p/index.tsv"), "name\tinput\n").unwrap();
    assert!(rows(&dir, "p").unwrap_err().contains("header"));
    std::fs::write(
        dir.join("p/index.tsv"),
        "name\tinput\texpected\ttool\tcommand\tcommit\tdate\na\tb\n",
    )
    .unwrap();
    assert!(rows(&dir, "p").unwrap_err().contains("7 fields"));
    assert!(rows(&dir, "missing").is_err());
    std::fs::remove_dir_all(&dir).ok();
}

/// Rewrites `tests/data/strash` with the ABC of the nix pin. Run by hand after a change of the
/// inputs or of the pin:
/// `nix develop .#ref -c cargo nextest run -p craft-logic --run-ignored only`.
#[test]
#[ignore = "runs ABC: needs SC_ABC (nix develop .#ref)"]
fn regenerate_strash_rows_with_abc() {
    let abc = PathBuf::from(std::env::var("SC_ABC").expect("SC_ABC is set by `nix develop .#ref`"))
        .join("bin")
        .join("abc");
    let recipe = Recipe {
        tool: &abc,
        tool_name: "abc",
        script: "read_aiger {in}; strash; write_aiger {out}",
        commit: "bd23a971519f70b1a8dbb8d0a2c0574eeb69af69",
        date: "2026-11-28",
    };
    regenerate(&data_dir(), "strash", &recipe, &raw_inputs()).unwrap();
}

/// Rewrites `tests/data/balance` with the ABC of the nix pin (`balance` with its defaults).
/// Run by hand: `nix develop .#ref -c cargo nextest run -p craft-logic --run-ignored only`.
#[test]
#[ignore = "runs ABC: needs SC_ABC (nix develop .#ref)"]
fn regenerate_balance_rows_with_abc() {
    let abc = PathBuf::from(std::env::var("SC_ABC").expect("SC_ABC is set by `nix develop .#ref`"))
        .join("bin")
        .join("abc");
    let recipe = Recipe {
        tool: &abc,
        tool_name: "abc",
        script: "read_aiger {in}; strash; balance; write_aiger {out}",
        commit: "bd23a971519f70b1a8dbb8d0a2c0574eeb69af69",
        date: "2026-11-28",
    };
    craft_logic::parity::regenerate_cases(
        &data_dir(),
        "balance",
        "balance",
        "isomorphic",
        &recipe,
        &craft_logic::parity::balance_inputs(),
    )
    .unwrap();
}

/// Rewrites `tests/data/resub_*` (`resub` after `strash`) with the ABC of the nix pin: the
/// default options, the recipe `-K 6 -N 2` with and without `-z`, and `-K 8 -N 3`.
#[test]
#[ignore = "runs ABC: needs SC_ABC (nix develop .#ref)"]
fn regenerate_resub_rows_with_abc() {
    let abc = PathBuf::from(std::env::var("SC_ABC").expect("SC_ABC is set by `nix develop .#ref`"))
        .join("bin")
        .join("abc");
    for (pass, script) in [
        (
            "resub_default",
            "read_aiger {in}; strash; resub; write_aiger {out}",
        ),
        (
            "resub_k6n2",
            "read_aiger {in}; strash; resub -K 6 -N 2; write_aiger {out}",
        ),
        (
            "resub_k6n2_z",
            "read_aiger {in}; strash; resub -K 6 -N 2 -z; write_aiger {out}",
        ),
        (
            "resub_k8n3",
            "read_aiger {in}; strash; resub -K 8 -N 3; write_aiger {out}",
        ),
    ] {
        let recipe = Recipe {
            tool: &abc,
            tool_name: "abc",
            script,
            commit: "bd23a971519f70b1a8dbb8d0a2c0574eeb69af69",
            date: "2026-11-28",
        };
        regenerate(
            &data_dir(),
            pass,
            &recipe,
            &craft_logic::parity::rewrite_inputs(),
        )
        .unwrap();
    }
}

/// Rewrites `tests/data/rewrite` and `tests/data/rewrite_z` (`rewrite` and `rewrite -z` after
/// `strash`) with the ABC of the nix pin.
#[test]
#[ignore = "runs ABC: needs SC_ABC (nix develop .#ref)"]
fn regenerate_rewrite_rows_with_abc() {
    let abc = PathBuf::from(std::env::var("SC_ABC").expect("SC_ABC is set by `nix develop .#ref`"))
        .join("bin")
        .join("abc");
    for (pass, script) in [
        (
            "rewrite",
            "read_aiger {in}; strash; rewrite; write_aiger {out}",
        ),
        (
            "rewrite_z",
            "read_aiger {in}; strash; rewrite -z; write_aiger {out}",
        ),
    ] {
        let recipe = Recipe {
            tool: &abc,
            tool_name: "abc",
            script,
            commit: "bd23a971519f70b1a8dbb8d0a2c0574eeb69af69",
            date: "2026-11-28",
        };
        regenerate(
            &data_dir(),
            pass,
            &recipe,
            &craft_logic::parity::rewrite_inputs(),
        )
        .unwrap();
    }
}

/// Rewrites `tests/data/dc2` (`&get -n; &dc2; &put` after `strash`) with the ABC of the nix pin.
#[test]
#[ignore = "runs ABC: needs SC_ABC (nix develop .#ref)"]
fn regenerate_dc2_rows_with_abc() {
    let abc = PathBuf::from(std::env::var("SC_ABC").expect("SC_ABC is set by `nix develop .#ref`"))
        .join("bin")
        .join("abc");
    let recipe = Recipe {
        tool: &abc,
        tool_name: "abc",
        script: "read_aiger {in}; strash; &get -n; &dc2; &put; write_aiger {out}",
        commit: "bd23a971519f70b1a8dbb8d0a2c0574eeb69af69",
        date: "2026-11-29",
    };
    regenerate(
        &data_dir(),
        "dc2",
        &recipe,
        &craft_logic::parity::dc2_inputs(),
    )
    .unwrap();
}

/// Rewrites `tests/data/refactor` and `tests/data/refactor_z` (`refactor` and `refactor -z`
/// after `strash`) with the ABC of the nix pin.
#[test]
#[ignore = "runs ABC: needs SC_ABC (nix develop .#ref)"]
fn regenerate_refactor_rows_with_abc() {
    let abc = PathBuf::from(std::env::var("SC_ABC").expect("SC_ABC is set by `nix develop .#ref`"))
        .join("bin")
        .join("abc");
    for (pass, script) in [
        (
            "refactor",
            "read_aiger {in}; strash; refactor; write_aiger {out}",
        ),
        (
            "refactor_z",
            "read_aiger {in}; strash; refactor -z; write_aiger {out}",
        ),
    ] {
        let recipe = Recipe {
            tool: &abc,
            tool_name: "abc",
            script,
            commit: "bd23a971519f70b1a8dbb8d0a2c0574eeb69af69",
            date: "2026-11-28",
        };
        regenerate(
            &data_dir(),
            pass,
            &recipe,
            &craft_logic::parity::refactor_inputs(),
        )
        .unwrap();
    }
}

/// `equivalent` evaluates through the `craft-sim` graph of the sweepers, so an edge polarity wrong
/// there turns a proved pair into a difference: an XOR gate against its three-AND form, and a
/// disjunction against its two-level form.
#[test]
fn equivalent_agrees_with_a_function_written_two_ways() {
    let mut x = Mod::new(3);
    let (a, b, c) = (x.input(0), x.input(1), x.input(2));
    let p = x.xor(a, b);
    let q = x.or(p, c.not());
    x.add_output(q);
    let x = x.net();
    let mut y = IncAig::new(3);
    let (a, b, c) = (y.input(0), y.input(1), y.input(2));
    let (t, u) = (y.and(a, b.not()), y.and(a.not(), b));
    let p = y.or(t, u);
    let q = y.and(p.not(), c).not();
    y.add_output(q);
    assert_eq!(equivalent(&x, &y), Ok((true, true)));
    let mut z = y.clone();
    z.add_output(a);
    let mut w = Mod::new(3);
    let (a, b, c) = (w.input(0), w.input(1), w.input(2));
    let p = w.xor(a, b);
    let q = w.or(p, c);
    w.add_output(q);
    let w = w.net();
    assert_eq!(equivalent(&x, &w), Ok((false, true)));
}

#[allow(clippy::unwrap_used, reason = "a test helper on files the test made")]
fn copy_dir(from: &std::path::Path, to: &std::path::Path) {
    std::fs::create_dir_all(to).unwrap();
    for f in std::fs::read_dir(from).unwrap() {
        let f = f.unwrap();
        std::fs::copy(f.path(), to.join(f.file_name())).unwrap();
    }
}

/// The conversion of the rows of `index.tsv` to case files keeps every row, its source and its
/// result: the same rows read back, and the same verdicts against the port.
#[test]
fn converting_rows_to_case_files_keeps_every_row_and_verdict() {
    let tmp = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("convert_strash");
    std::fs::remove_dir_all(&tmp).ok();
    copy_dir(&data_dir().join("strash"), &tmp.join("strash"));
    let before = rows(&tmp, "strash").unwrap();
    assert!(tmp.join("strash").join("index.tsv").exists());
    craft_logic::parity::convert_to_cases(&tmp, "strash", "strash", "isomorphic").unwrap();
    assert!(!tmp.join("strash").join("index.tsv").exists());
    let after = rows(&tmp, "strash").unwrap();
    let key = |r: &craft_logic::parity::Row| {
        (
            r.name.clone(),
            r.tool.clone(),
            r.command.clone(),
            r.commit.clone(),
            r.date.clone(),
        )
    };
    let mut want: Vec<_> = before.iter().map(key).collect();
    want.sort();
    assert_eq!(after.iter().map(key).collect::<Vec<_>>(), want);
    let reports = check(&tmp, "strash", Compare::Isomorphic, &from_aig).unwrap();
    assert_eq!(reports.len(), before.len());
    for r in &reports {
        assert_eq!(r.verdict, Verdict::Isomorphic, "{}", r.name);
    }
    let text = std::fs::read_to_string(tmp.join("strash").join("dup_and.aag")).unwrap();
    assert!(
        text.starts_with("# RUN: strash\n# EXPECT-REF: abc \""),
        "{text}"
    );
    assert!(text.contains("\naag "), "{text}");
}
