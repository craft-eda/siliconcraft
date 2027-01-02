//! The scoped round (`sc_synth::rewrite`) of both its clients, the stage `remap` and the stage `map`
//! with `map.scope = critical | noncritical`: the netlist, the events and the command output of
//! each case are fixed by a digest, at a tight and a relaxed target (needs `SC_SKY130_HD`). A
//! change to the order of regions, the waves, the constants rule, the codes or the delay
//! calculation of the timer changes them.
//!
//! A new baseline: run the test with `SC_SCOPED_DIGEST_PRINT=1`, which prints the table of the
//! digests. To see what differs between two builds, run it with `SC_SCOPED_DIGEST_DUMP=<dir>` on
//! each, which writes the text of every case as `<dir>/<case>.txt`, and compare the folders.
#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    reason = "test code; short names"
)]

use std::fmt::Write as _;

use craft_api::knob::KnobValue;
use craft_bit::BitIr;
use craft_kernel::Ctx;
use serde_json::{Value, json};

use super::synth_map::{
    call, chain_design, emitted, knob, registry, ripple_and_ha, scoped, sdc_ctx,
};

/// A design with its constraint file for a period.
struct Design {
    name: &'static str,
    build: fn() -> BitIr,
    sdc: fn(u32) -> String,
    /// `map.critical_range`, when the design needs a wider critical set than the default.
    critical_range: Option<f64>,
}

fn ripple_sdc(period: u32) -> String {
    format!(
        "set_units -time ps -capacitance fF\ncreate_clock -name clk -period {period}\nset_input_delay 0 -clock clk [get_ports {{ci a* b* ha_*}}]\nset_output_delay 0 -clock clk [get_ports {{s* c16 hc hs}}]\nset_load 2 [get_ports {{s* c16 hc hs}}]\n"
    )
}

/// [`ripple_sdc`] with the carry-in held at 0 by case analysis: the timer has its net as a
/// constant, and the gates around it are out of every round.
fn ripple_constant_sdc(period: u32) -> String {
    format!("{}set_case_analysis 0 [get_ports ci]\n", ripple_sdc(period))
}

fn chain_sdc(period: u32) -> String {
    format!(
        "set_units -time ps -capacitance fF\ncreate_clock -name clk -period {period} [get_ports clk]\nset_input_delay 0 -clock clk [get_ports a*]\nset_output_delay 0 -clock clk [get_ports y]\n"
    )
}

const DESIGNS: [Design; 4] = [
    Design {
        name: "ripple",
        build: ripple_and_ha,
        sdc: ripple_sdc,
        critical_range: None,
    },
    Design {
        name: "chain",
        build: chain_design,
        sdc: chain_sdc,
        critical_range: None,
    },
    Design {
        name: "ripple_constant",
        build: ripple_and_ha,
        sdc: ripple_constant_sdc,
        critical_range: None,
    },
    Design {
        name: "parallel",
        build: parallel_design,
        sdc: parallel_sdc,
        // Every cone violates at the tight period, so the range takes all of them.
        critical_range: Some(1.0),
    },
];

/// Cones in the parallel design.
const CONES: usize = 24;

/// [`CONES`] independent cones `y<i> = (a<i>_0 & a<i>_1) ^ (a<i>_2 & !a<i>_3)`, so that a round
/// has more regions than threads.
fn parallel_design() -> BitIr {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let ins: Vec<Vec<_>> = (0..CONES)
        .map(|i| {
            (0..4)
                .map(|k| ir.add_input(m, &format!("a{i}_{k}"), 0).unwrap())
                .collect()
        })
        .collect();
    for (i, a) in ins.iter().enumerate() {
        let l = ir.and(m, a[0], a[1], None).unwrap();
        let r = ir.and(m, a[2], a[3].not(), None).unwrap();
        let y = ir.xor(m, l, r, None).unwrap();
        ir.add_output(m, &format!("y{i}"), 0, y).unwrap();
    }
    ir
}

fn parallel_sdc(period: u32) -> String {
    format!(
        "set_units -time ps -capacitance fF\ncreate_clock -name clk -period {period}\nset_input_delay 0 -clock clk [get_ports a*]\nset_output_delay 0 -clock clk [get_ports y*]\nset_load 2 [get_ports y*]\n"
    )
}

/// The live instances with their pins and nets, by instance and pin ID.
fn netlist(c: &Ctx) -> String {
    let snap = c.db.snapshot();
    let d = &snap.design;
    let libs = d.libs.as_deref().unwrap();
    let mut out = String::new();
    for i in 0..d.insts.len() {
        if !*d.insts.alive.get(i) {
            continue;
        }
        let master = match *d.insts.master.get(i) {
            craft_db::MasterRef::LibCell(l) => libs.master(l).name.clone(),
            craft_db::MasterRef::Module(m) => format!("module {}", m.raw()),
        };
        let _ = write!(out, "{i} {} {master}", d.inst_name(i));
        for p in d.pins_of(craft_core::id::InstId::new(i)) {
            let net = d
                .pins
                .net
                .get(p.raw())
                .map_or(std::borrow::Cow::Borrowed("-"), |n| d.net_name(n));
            let _ = write!(out, " {}={net}", c.db.name(*d.pins.port.get(p.raw())));
        }
        out += "\n";
    }
    out
}

/// The events of the commands so far: diagnostics and metrics in their step order.
fn events(c: &mut Ctx) -> String {
    let (diags, mut metrics) = c.env.events.take_sorted();
    // The runner records the size and work of a pass (`synth.remap_timing.*`); the digests are of
    // the rounds, which record no metric of their own.
    metrics.retain(|m| !m.name.starts_with("synth.remap_timing."));
    format!("{diags:?}\n{metrics:?}\n")
}

#[derive(Clone, Copy)]
enum Client {
    RemapTiming,
    MapCritical,
    MapNoncritical,
}

impl Client {
    const ALL: [Client; 3] = [
        Client::RemapTiming,
        Client::MapCritical,
        Client::MapNoncritical,
    ];

    fn name(self) -> &'static str {
        match self {
            Client::RemapTiming => "remap_timing",
            Client::MapCritical => "map_critical",
            Client::MapNoncritical => "map_noncritical",
        }
    }
}

/// What one case left: its text (the command output, the events and the netlist) and the output
/// of the command (of the second map for `MapNoncritical`).
struct Run {
    text: String,
    out: Value,
}

/// One client on one design at one period, with `map.region_cost` set when given.
fn record(d: &Design, period: u32, client: Client, region_cost: Option<i64>) -> Run {
    let reg = registry();
    let mut c = sdc_ctx(&reg, (d.build)(), &(d.sdc)(period));
    if let Some(r) = d.critical_range {
        knob(&mut c, "map.critical_range", KnobValue::Float(r));
    }
    if let Some(n) = region_cost {
        knob(&mut c, "map.region_cost", KnobValue::Int(n));
    }
    let mut text = String::new();
    // The area map first; its events are not the client's.
    call(&reg, &mut c).unwrap();
    let _ = emitted(&mut c);
    let out = match client {
        Client::RemapTiming => {
            knob(&mut c, "opt.remap_timing.enabled", KnobValue::Bool(true));
            // The cases fix the round engine, so a region has the form of the netlist only: an
            // arrival-driven form changes which rounds are kept (its cases are in `sc-opt`).
            knob(
                &mut c,
                "opt.remap_timing.decompose",
                KnobValue::Str("none".to_owned()),
            );
            crate::synth_check::stage(&reg, &mut c, "remap", json!({}))
                .unwrap_or_else(|e| panic!("{}: {}", e.code().as_str(), e.message))
        }
        Client::MapCritical => scoped(&mut c, &reg, "critical", "wns_range").unwrap(),
        Client::MapNoncritical => {
            // The area recovery needs a critical set to leave out, so it runs after the
            // critical map, as the flow does.
            let first = scoped(&mut c, &reg, "critical", "wns_range").unwrap();
            let _ = write!(text, "{first}\n{}", events(&mut c));
            scoped(&mut c, &reg, "noncritical", "wns_range").unwrap()
        }
    };
    let _ = write!(text, "{out}\n{}", events(&mut c));
    text += &netlist(&c);
    Run { text, out }
}

fn at_threads(n: usize, d: &Design, period: u32, client: Client, rc: Option<i64>) -> Run {
    craft_kernel::run_at(n, || record(d, period, client, rc)).unwrap()
}

/// The digest of each case. The cases of `map` with a scope time in the gain regime of the timer view.
const BASELINE: &[(&str, &str)] = &[
    (
        "ripple.tight.remap_timing",
        "4907c9a0fcfda0d8290a10420c85b660b7b70c3168aacfa2f6626075ef24b74c",
    ),
    (
        "ripple.tight.map_critical",
        "7dae67cc361a3c54ed4c1bba4893a20e49bc1951fe56f97bf580406c8c4f26cb",
    ),
    (
        "ripple.tight.map_noncritical",
        "4f6b4af176ef4ce0f00f355fea813d2b78cf17cfa61ec4b2e3e4009506b9c42b",
    ),
    (
        "ripple.relaxed.remap_timing",
        "1794d1424d15b1bb9432127dd2e3e305c9012606b15d71c586473c61009e6569",
    ),
    (
        "ripple.relaxed.map_critical",
        "b87999d6813beb64b9a559b502331510581a570eb9e3960daee1013fd59e347c",
    ),
    (
        "ripple.relaxed.map_noncritical",
        "be9619a304c1898a85214cf89443b3ab5e71ffc6bd9136a043e6977f5744cb47",
    ),
    (
        "chain.tight.remap_timing",
        "f51c851aa3094319b0552a05c113a7e6ca64f77bbadaecb018db8a646e7cbb39",
    ),
    (
        "chain.tight.map_critical",
        "48bcf3c6c68d00be622f0126de01b66b7a6bf28c83f8e97c537a61427efd8ecf",
    ),
    (
        "chain.tight.map_noncritical",
        "6ad23fe88bd48bbdcfdf5333cc39518a76ee957fd145f38b302f2b743228c6d8",
    ),
    (
        "chain.relaxed.remap_timing",
        "cde40981bd5a07d06196e2c41abe07ec83c744ebf15e427f61c6f8c614525df0",
    ),
    (
        "chain.relaxed.map_critical",
        "f6d4e5475c55ed81724d0e327f97cd096f1d7b39e3391959d1e48b1fefd9c9e2",
    ),
    (
        "chain.relaxed.map_noncritical",
        "c032c7fc78e828e583ef69c26586f7a3a587946a7a81ce928788879422917fa1",
    ),
    (
        "ripple_constant.tight.remap_timing",
        "4ae7173a5bb702c32d80b9a6f0d08bda6bdcb0adf78e98970673f1e66ce7846b",
    ),
    (
        "ripple_constant.tight.map_critical",
        "81608fdf743203a3560961a9adbd591b683901780790a8543615baf999242f93",
    ),
    (
        "ripple_constant.tight.map_noncritical",
        "97e933587aacb255f3f78d572713c22fe5071906f08e60f8660599626709449b",
    ),
    (
        "ripple_constant.relaxed.remap_timing",
        "bbceca8eeed61a1defe4629b4d36d4f88c35c87109c09104aaabcbf40d22e6dd",
    ),
    (
        "ripple_constant.relaxed.map_critical",
        "4096b91f0df2abf6b50a1907f500278a2c9d87706fb4ed7cf7498e2f26aea07e",
    ),
    (
        "ripple_constant.relaxed.map_noncritical",
        "11db57931e043ae24f03d75a39086d8e5965a0464b1c9c12c619c3acdfc90e2c",
    ),
    (
        "parallel.tight.remap_timing",
        "c070ac244b6ffc9491bdcd3e84db127315ed2a78418d7bf9044493e8b682bc5e",
    ),
    (
        "parallel.tight.map_critical",
        "b977ac458d6d05f2177a78350c76959eb2cffbdf3858ab3397c0b91d0694501f",
    ),
    (
        "parallel.tight.map_noncritical",
        "f1674f674018c74d14e785450c6cf1631a2cb18167f56ba83faca78a2bc60853",
    ),
    (
        "parallel.relaxed.remap_timing",
        "ce493a7b388be822915d0ae84abe1ee3610d77b037bac5abd0f6ed3596f05a38",
    ),
    (
        "parallel.relaxed.map_critical",
        "a37af87355676e2460d4ae34065539d43c126e789c00ff3a50ece74d63435658",
    ),
    (
        "parallel.relaxed.map_noncritical",
        "94e7e91eed39ad15e19ee70b4b1c706fbab7568bf824065b209a8e1b37fbf10e",
    ),
    (
        "parallel.tight.remap_timing.small_regions",
        "83a8e25e6df450fd5fc80949cd996c7183052b9ae87d77e763514dbb0852d3fb",
    ),
    (
        "parallel.tight.map_critical.small_regions",
        "d56d8389f6d44d6443f1d736bc950b3f48dc2e07442080ec8325ca6b7dfd0459",
    ),
    (
        "parallel.tight.map_noncritical.small_regions",
        "1c39f6f1b0a1220686565b140659100273889ea3f14bae6b84c07d2b9e0a736d",
    ),
];

/// A small `map.region_cost`: the cones of the parallel design are cut into many regions.
const SMALL_REGIONS: i64 = 2;

/// The cases: each design at a tight and a relaxed period with every client, and the parallel
/// design again with small regions.
fn cases() -> Vec<(String, Run)> {
    let mut out = Vec::new();
    for d in &DESIGNS {
        for (target, period) in [("tight", 40), ("relaxed", 100_000)] {
            for client in Client::ALL {
                let key = format!("{}.{target}.{}", d.name, client.name());
                out.push((key, at_threads(1, d, period, client, None)));
            }
        }
    }
    for client in Client::ALL {
        let key = format!("parallel.tight.{}.small_regions", client.name());
        out.push((
            key,
            at_threads(1, &DESIGNS[3], 40, client, Some(SMALL_REGIONS)),
        ));
    }
    out
}

fn digest(r: &Run) -> String {
    blake3::hash(r.text.as_bytes()).to_hex().to_string()
}

#[test]
fn the_digests_of_the_cases_are_those_of_the_round_before_it_moved() {
    let got = cases();
    if let Ok(dir) = std::env::var("SC_SCOPED_DIGEST_DUMP") {
        std::fs::create_dir_all(&dir).unwrap();
        for (k, r) in &got {
            std::fs::write(format!("{dir}/{k}.txt"), &r.text).unwrap();
        }
    }
    let table: Vec<(String, String)> = got.iter().map(|(k, r)| (k.clone(), digest(r))).collect();
    if std::env::var_os("SC_SCOPED_DIGEST_PRINT").is_some() {
        for (k, v) in &table {
            println!("    (\"{k}\", \"{v}\"),");
        }
    }
    let mut differ = Vec::new();
    for (k, v) in &table {
        match BASELINE.iter().find(|(b, _)| b == k) {
            Some((_, want)) if want == v => {}
            Some((_, want)) => differ.push(format!("{k}: digest {v}, baseline {want}")),
            None => differ.push(format!("{k}: no baseline")),
        }
    }
    for (b, _) in BASELINE {
        if !table.iter().any(|(k, _)| k == b) {
            differ.push(format!("{b}: in the baseline, not run"));
        }
    }
    assert!(
        differ.is_empty(),
        "cases that differ (run with SC_SCOPED_DIGEST_DUMP=<dir> on both builds and compare the folders):\n{}",
        differ.join("\n")
    );
}

/// The cases must exercise what a move could break: a digest of rounds that do nothing passes
/// any move.
#[test]
fn the_cases_exercise_the_round_state_the_undo_the_area_remap_and_the_constants() {
    let got = cases();
    let out = |key: &str| &got.iter().find(|(k, _)| k == key).unwrap().1.out;
    let n = |v: &Value, k: &str| v[k].as_u64().unwrap();
    // A kept round patches the state and keeps it; the next round patches it again and, as it
    // gains nothing, is taken off (the undo); the area remap patches it a third time.
    let r = out("ripple.tight.remap_timing");
    assert!(n(r, "kept_rounds") >= 1, "{r}");
    assert!(n(r, "undone_rounds") >= 1, "{r}");
    assert!(r["rounds"].as_array().unwrap().len() >= 2, "{r}");
    // The area remap runs on the cells the kept rounds made (`only`), takes cells with two outputs
    // as seeds, and leaves a region whose cover is not smaller as it is (`shrink_only`).
    let a = &r["area_remap"];
    assert!(
        n(a, "regions_kept") >= 1 && n(a, "regions_skipped") >= 1,
        "{r}"
    );
    // A constant net of the timer takes its gates out of the state.
    let c = out("ripple_constant.tight.remap_timing");
    assert!(n(c, "constant_gates") > 0, "{c}");
    assert!(n(c, "kept_rounds") >= 1, "{c}");
    // Both maps edit the netlist in every design that has a critical set.
    for key in [
        "ripple.tight.map_critical",
        "ripple.tight.map_noncritical",
        "chain.tight.map_critical",
    ] {
        let o = out(key);
        assert!(n(&o["scope"], "replaced") > 0, "{key}: {o}");
    }
    let c = out("chain.tight.remap_timing");
    assert!(n(c, "kept_rounds") >= 1, "{c}");
}

#[test]
fn the_round_is_the_same_at_any_thread_count_with_more_regions_than_threads() {
    let wide = &DESIGNS[3];
    for client in [Client::RemapTiming, Client::MapCritical] {
        let one = at_threads(1, wide, 40, client, Some(SMALL_REGIONS));
        // More regions than the 16 threads of the widest run: a wave holds several, and the
        // waves are cut the same way at any thread count.
        let regions = match client {
            Client::MapCritical => one.out["scope"]["regions"].as_u64().unwrap(),
            _ => one.out["rounds"][0]["regions"].as_u64().unwrap(),
        };
        assert!(regions > 16, "{regions} regions");
        for n in [4, 8, 16] {
            let run = at_threads(n, wide, 40, client, Some(SMALL_REGIONS));
            assert_eq!(run.text, one.text, "{n} threads");
        }
    }
    // The chain design: the same at any thread count, with edits.
    let chain = &DESIGNS[1];
    for client in [Client::RemapTiming, Client::MapCritical] {
        let one = at_threads(1, chain, 40, client, Some(1));
        let edits = match client {
            Client::MapCritical => one.out["scope"]["replaced"].as_u64().unwrap(),
            _ => one.out["kept_rounds"].as_u64().unwrap(),
        };
        assert!(edits > 0, "no edit: {}", one.out);
        for n in [4, 8, 16] {
            assert_eq!(
                at_threads(n, chain, 40, client, Some(1)).text,
                one.text,
                "{n} threads"
            );
        }
    }
}
