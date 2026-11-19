//! Tests of `power.report` on the small sky130 design of `sc-timing`.

#![allow(
    clippy::unwrap_used,
    clippy::too_many_lines,
    clippy::many_single_char_names,
    reason = "test code"
)]

use serde_json::{Value, json};

use crate::timing::tests::{events, run, session, standard};

fn group<'a>(scenario: &'a Value, name: &str) -> &'a Value {
    scenario["groups"]
        .as_array()
        .unwrap()
        .iter()
        .find(|g| g["group"] == name)
        .unwrap_or_else(|| panic!("no group {name} in {scenario}"))
}

fn instance<'a>(scenario: &'a Value, name: &str) -> &'a Value {
    scenario["instances"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["instance"] == name)
        .unwrap_or_else(|| panic!("no instance {name}"))
}

#[test]
fn power_report_lists_groups_and_shares() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = session(&reg, dir.path());
    let out = run(
        &reg,
        "power.report",
        &mut ctx,
        json!({"per_instance": true}),
    )
    .unwrap();
    let (diags, metrics) = events(&mut ctx);
    // The metrics are those of the output, bit for bit.
    let s0 = &out["scenarios"][0];
    for (key, name) in [
        ("clock_network", "clock network"),
        ("registers", "registers"),
        ("combinational", "combinational"),
        ("macros", "macros"),
        ("io", "I/O"),
    ] {
        for part in ["leakage", "internal", "switching", "total"] {
            let m = metrics
                .iter()
                .find(|(n, _)| *n == format!("power.{key}.{part}_nw"))
                .unwrap_or_else(|| panic!("no metric power.{key}.{part}_nw"))
                .1;
            let want = group(s0, name)[format!("{part}_nw")].as_f64().unwrap();
            assert_eq!(m.to_bits(), want.to_bits(), "{key} {part}");
        }
    }
    let total = metrics
        .iter()
        .find(|(n, _)| n == "power.total.total_nw")
        .unwrap()
        .1;
    assert_eq!(
        total.to_bits(),
        out["scenarios"][0]["total"]["total_nw"]
            .as_f64()
            .unwrap()
            .to_bits()
    );
    let scenarios = out["scenarios"].as_array().unwrap();
    assert_eq!(scenarios.len(), 1);
    let s = &scenarios[0];
    let names: Vec<&str> = s["groups"]
        .as_array()
        .unwrap()
        .iter()
        .map(|g| g["group"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        [
            "clock network",
            "registers",
            "combinational",
            "macros",
            "I/O"
        ]
    );
    // The three flops are the registers, the nine other cells are combinational, and the
    // design has no macro or pad.
    assert!(group(s, "registers")["internal_nw"].as_f64().unwrap() > 0.0);
    assert!(group(s, "combinational")["leakage_nw"].as_f64().unwrap() > 0.0);
    assert_eq!(group(s, "macros")["total_nw"], 0.0);
    assert_eq!(group(s, "I/O")["total_nw"], 0.0);
    // Each part of the total is the sum of the parts of the groups, and each instance row
    // adds up to its total.
    for key in ["leakage_nw", "internal_nw", "switching_nw", "total_nw"] {
        let sum: f64 = s["groups"]
            .as_array()
            .unwrap()
            .iter()
            .map(|g| g[key].as_f64().unwrap())
            .sum();
        let t = s["total"][key].as_f64().unwrap();
        assert!(
            (sum - t).abs() <= 1e-9 * t.abs().max(1.0),
            "{key}: {sum} {t}"
        );
        let rows: f64 = s["instances"]
            .as_array()
            .unwrap()
            .iter()
            .map(|i| i[key].as_f64().unwrap())
            .sum();
        assert!(
            (rows - t).abs() <= 1e-9 * t.abs().max(1.0),
            "{key}: {rows} {t}"
        );
    }
    assert_eq!(s["instances"].as_array().unwrap().len(), 12);
    assert!(instance(s, "u_f1")["leakage_nw"].as_f64().unwrap() > 0.0);
    // The shares: the clock net, the three inputs a, b, c at the default, the rest propagated.
    let sh = &out["activity_share"];
    let (d, c, p, u) = (
        sh["default"].as_f64().unwrap(),
        sh["clock"].as_f64().unwrap(),
        sh["propagated"].as_f64().unwrap(),
        sh["user"].as_f64().unwrap(),
    );
    assert_eq!(sh["uniform"], 0.0);
    assert_eq!(sh["constant"], 0.0);
    assert!((d + c + p + u - 1.0).abs() < 1e-12, "{sh}");
    // 16 nets: clk, a, b, c and twelve more (na, nb, nab, x1, x2, q1, q2, q3, m1, m2, y, z).
    assert!((c - 1.0 / 16.0).abs() < 1e-12, "{sh}");
    assert!((d - 3.0 / 16.0).abs() < 1e-12, "{sh}");
    assert_eq!(u, 0.0);
    // The note of the defaults names the inputs that took them.
    let note = diags
        .iter()
        .find(|d| d.code().as_str() == "PWR0001")
        .unwrap();
    assert!(
        note.message.starts_with("3 of 16 nets")
            && note
                .message
                .contains("by source: default 3, clock 1, propagated 12, user 0"),
        "{}",
        note.message
    );
}

#[test]
fn unknown_scenario_is_an_error() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = session(&reg, dir.path());
    let e = run(&reg, "power.report", &mut ctx, json!({"scenario": "nope"})).unwrap_err();
    assert_eq!(e.code().as_str(), "APP1439");
    assert!(e.message.contains("`nope`"), "{}", e.message);
    assert!(
        e.message.contains("the design has: default"),
        "{}",
        e.message
    );
}

#[test]
fn an_unknown_user_net_is_an_error() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = session(&reg, dir.path());
    let e = run(
        &reg,
        "power.report",
        &mut ctx,
        json!({"activity": [{"net": "no_such_net", "density": 1.0, "prob": 0.5}]}),
    )
    .unwrap_err();
    assert_eq!(e.code().as_str(), "PWR0010");
    assert!(e.message.contains("`no_such_net`"), "{}", e.message);
    // A value out of range is the code of the value.
    let e = run(
        &reg,
        "power.report",
        &mut ctx,
        json!({"activity": [{"net": "m1", "density": 1.0, "prob": 1.5}]}),
    )
    .unwrap_err();
    assert_eq!(e.code().as_str(), "PWR0009");
    assert!(e.message.contains("probability 1.5"), "{}", e.message);
}

#[test]
fn user_activity_overrides_propagation() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = session(&reg, dir.path());
    let params = |act: Value| json!({"per_instance": true, "activity": act});
    let base = run(&reg, "power.report", &mut ctx, params(json!([]))).unwrap();
    // `m1` is the output of the AND gate `u_and`; it drives the inverter `u_iy`.
    let user = run(
        &reg,
        "power.report",
        &mut ctx,
        params(json!([{"net": "m1", "density": 0.0, "prob": 0.5}])),
    )
    .unwrap();
    let (b, u) = (&base["scenarios"][0], &user["scenarios"][0]);
    // Propagated, `m1` toggles: the AND gate charges its load, and the inverter, which has no
    // power model on its input, draws internal and switching power for its output.
    assert!(instance(b, "u_and")["switching_nw"].as_f64().unwrap() > 0.0);
    assert!(instance(b, "u_iy")["internal_nw"].as_f64().unwrap() > 0.0);
    assert!(instance(b, "u_iy")["switching_nw"].as_f64().unwrap() > 0.0);
    // Given as constant, the AND gate drives a net that never toggles, and the inverter reads
    // one that never toggles, so its output does not either. The AND gate keeps only the
    // internal power of its own inputs, which the user value does not touch: a small part of
    // what it drew when its output toggled.
    assert_eq!(instance(u, "u_and")["switching_nw"], 0.0);
    let (ui, bi) = (
        instance(u, "u_and")["internal_nw"].as_f64().unwrap(),
        instance(b, "u_and")["internal_nw"].as_f64().unwrap(),
    );
    assert!(ui > 0.0 && ui < bi / 10.0, "{ui} {bi}");
    assert_eq!(instance(u, "u_iy")["internal_nw"], 0.0);
    assert_eq!(instance(u, "u_iy")["switching_nw"], 0.0);
    // The share of the user is one net of sixteen, and the propagated share is one less.
    assert!((user["activity_share"]["user"].as_f64().unwrap() - 1.0 / 16.0).abs() < 1e-12);
    assert_eq!(base["activity_share"]["user"], 0.0);
    assert!(
        user["activity_share"]["propagated"].as_f64().unwrap()
            < base["activity_share"]["propagated"].as_f64().unwrap()
    );
}

/// A net named twice in `activity` is an error that names it, whether or not the values agree.
#[test]
fn a_net_given_twice_is_an_error() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = session(&reg, dir.path());
    let e = run(
        &reg,
        "power.report",
        &mut ctx,
        json!({"activity": [
            {"net": "m1", "density": 1.0, "prob": 0.5},
            {"net": "m1", "density": 1.0, "prob": 0.5}
        ]}),
    )
    .unwrap_err();
    assert_eq!(e.code().as_str(), "PWR0028");
    assert_eq!(e.message, "the net `m1` is given twice in `activity`");
}

/// `nets_out` writes one line per net in design order with the density, the probability and
/// the source; a user value, the clock and a default input are each seen with their source.
#[test]
fn nets_out_lists_the_activity_of_every_net() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = session(&reg, dir.path());
    let file = dir.path().join("nets.tsv");
    run(
        &reg,
        "power.report",
        &mut ctx,
        json!({
            "nets_out": file.display().to_string(),
            "activity": [{"net": "m1", "density": 0.25, "prob": 0.75}]
        }),
    )
    .unwrap();
    let text = std::fs::read_to_string(&file).unwrap();
    let rows: Vec<Vec<&str>> = text.lines().map(|l| l.split('\t').collect()).collect();
    assert_eq!(rows.len(), 16, "{text}");
    let row = |n: &str| {
        rows.iter()
            .find(|r| r[0] == n)
            .unwrap_or_else(|| panic!("{n}"))
    };
    assert_eq!(*row("m1"), ["m1", "0.25", "0.75", "user"]);
    assert_eq!(row("clk")[3], "clock");
    assert_eq!(row("a")[3], "default");
    // The clock toggles twice per period (a 1000 ps clock is 2 per ns at most).
    assert!(row("clk")[1].parse::<f64>().unwrap() > row("a")[1].parse::<f64>().unwrap());
    // A path that cannot be written is its own error.
    let e = run(
        &reg,
        "power.report",
        &mut ctx,
        json!({"nets_out": dir.path().join("no/such/dir/n.tsv").display().to_string()}),
    )
    .unwrap_err();
    assert_eq!(e.code().as_str(), "APP1440");
    assert!(e.message.contains("no/such/dir/n.tsv"), "{}", e.message);
}

/// A uniform activity gives every net but the clock and the user's the same value, and the
/// share and the `nets_out` source say so: 14 of 16 nets are uniform, one is the user's, one is
/// the clock; the note says the mode is in use, and a bad value is `PWR0030`.
#[test]
fn a_uniform_activity_takes_every_net() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = session(&reg, dir.path());
    let out = run(
        &reg,
        "power.report",
        &mut ctx,
        json!({
            "uniform": {"density": 0.02, "prob": 0.5},
            "nets_out": dir.path().join("uniform.tsv").display().to_string(),
            "activity": [{"net": "m1", "density": 0.25, "prob": 0.75}]
        }),
    )
    .unwrap();
    let text = std::fs::read_to_string(dir.path().join("uniform.tsv")).unwrap();
    let source = |n: &str| {
        text.lines()
            .map(|l| l.split('\t').collect::<Vec<_>>())
            .find(|r| r[0] == n)
            .unwrap_or_else(|| panic!("{n}"))[3]
            .to_owned()
    };
    assert_eq!(source("a"), "uniform");
    assert_eq!(source("m1"), "user");
    assert_eq!(source("clk"), "clock");
    let (diags, _) = events(&mut ctx);
    let sh = &out["activity_share"];
    assert!(
        (sh["uniform"].as_f64().unwrap() - 14.0 / 16.0).abs() < 1e-12,
        "{sh}"
    );
    assert!(
        (sh["user"].as_f64().unwrap() - 1.0 / 16.0).abs() < 1e-12,
        "the user gave one net: {sh}"
    );
    assert!(
        (sh["clock"].as_f64().unwrap() - 1.0 / 16.0).abs() < 1e-12,
        "{sh}"
    );
    let note = diags
        .iter()
        .find(|d| d.code().as_str() == "PWR0029")
        .unwrap();
    assert!(
        note.message.starts_with(
            "uniform activity: density 0.02 toggles per ns, probability 0.5 on 14 of 16 nets"
        ),
        "{}",
        note.message
    );
    let e = run(
        &reg,
        "power.report",
        &mut ctx,
        json!({"uniform": {"density": -1.0, "prob": 0.5}}),
    )
    .unwrap_err();
    assert_eq!(e.code().as_str(), "PWR0030");
}
