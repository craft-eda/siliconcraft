//! The scoped round (`sc_synth::rewrite`) of both its clients, `opt.remap_timing` and `synth.map`
//! with `map.scope = critical | noncritical`: the netlist, the events and the command output of
//! each case are fixed by a digest, at a tight and a relaxed target (needs `SC_SKY130_HD`). The
//! digests were taken from the scoped round before it moved onto the engine; a change to the
//! order of regions, the waves, the constants rule or the codes changes them.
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

use sc_api::knob::KnobValue;
use sc_bit::BitIr;
use sc_kernel::Ctx;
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
            sc_db::MasterRef::LibCell(l) => libs.master(l).name.clone(),
            sc_db::MasterRef::Module(m) => format!("module {}", m.raw()),
        };
        let _ = write!(out, "{i} {} {master}", c.db.name(*d.insts.name.get(i)));
        for p in d.pins_of(sc_core::id::InstId::new(i)) {
            let net = d
                .pins
                .net
                .get(p.raw())
                .map_or("-", |n| c.db.name(*d.nets.name.get(n.raw())));
            let _ = write!(out, " {}={net}", c.db.name(*d.pins.port.get(p.raw())));
        }
        out += "\n";
    }
    out
}

/// The events of the commands so far: diagnostics and metrics in their step order.
fn events(c: &mut Ctx) -> String {
    let (diags, metrics) = c.env.events.take_sorted();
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
            reg.command("opt.remap_timing")
                .unwrap()
                .run_json(&mut c, json!({}))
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
    sc_kernel::run_at(n, || record(d, period, client, rc)).unwrap()
}

/// The digest of each case, taken before the round moved onto the engine.
const BASELINE: &[(&str, &str)] = &[
    (
        "ripple.tight.remap_timing",
        "c46480c90aa28b1409ab1687d33be498c05d529d821a9db55a88387abaaaeed7",
    ),
    (
        "ripple.tight.map_critical",
        "84db037281d2b3f46c27a5f83f58c3309cb7dbe92f21758f069e98488a0ad0ca",
    ),
    (
        "ripple.tight.map_noncritical",
        "b2e396eba1bf63b477786a6387a1a3628437a5e6250f0004a3a33b92bf668251",
    ),
    (
        "ripple.relaxed.remap_timing",
        "1794d1424d15b1bb9432127dd2e3e305c9012606b15d71c586473c61009e6569",
    ),
    (
        "ripple.relaxed.map_critical",
        "f1b6143816b4e2416fc84e2d77f0e176b657fe11ae97b29f5a6aa5f5d97ad26e",
    ),
    (
        "ripple.relaxed.map_noncritical",
        "a57bf72ceda171c91d43b0a4898cd47d9c9e0453597ec8a181e31830ccc936da",
    ),
    (
        "chain.tight.remap_timing",
        "15761d2f14685e949c65479bd8adb8f80612a33233ec9a42e4b6fcbee8b6ec99",
    ),
    (
        "chain.tight.map_critical",
        "8f47feb1ce885367ecac8c13f50d9a14c52068a5b5c1e7c8ea5c76f40c20d7a4",
    ),
    (
        "chain.tight.map_noncritical",
        "81a1a6532801d3c0341469e7df95ff78b61401975d464031975a0e30ce36e9ff",
    ),
    (
        "chain.relaxed.remap_timing",
        "cde40981bd5a07d06196e2c41abe07ec83c744ebf15e427f61c6f8c614525df0",
    ),
    (
        "chain.relaxed.map_critical",
        "bcb0e55b377941e7b81cba0e158b7357101ac485bdf992cb519470d7b63f3781",
    ),
    (
        "chain.relaxed.map_noncritical",
        "4d6c326c7665f76bc4af079187307fc8d8052ec0f482dd31786baac0d03e822a",
    ),
    (
        "ripple_constant.tight.remap_timing",
        "fde6e9c0ca1336489ba460d65485730c73fbbbb8f249bd01e54f075524c9bbf3",
    ),
    (
        "ripple_constant.tight.map_critical",
        "e55ff8665b58aa95b177bbc59dc36f3b1adae0912b22bf0d4cf69f89ae2bf608",
    ),
    (
        "ripple_constant.tight.map_noncritical",
        "22d932f7ee5480d438be890e8d91e3fb37e0e4d5682dc1f424b2f7721aa494a3",
    ),
    (
        "ripple_constant.relaxed.remap_timing",
        "bbceca8eeed61a1defe4629b4d36d4f88c35c87109c09104aaabcbf40d22e6dd",
    ),
    (
        "ripple_constant.relaxed.map_critical",
        "59af960113df1379f800d388b433e59fedeca63a032475c7b8827c081f9a784c",
    ),
    (
        "ripple_constant.relaxed.map_noncritical",
        "74cf3ad5e1f89829d2d83b477718c5d5fc500d83d203743937350b78b42e78cc",
    ),
    (
        "parallel.tight.remap_timing",
        "28a554774aeed794a4c9b8b9f9dc814180682a33222caa4dfff70c1c4fd6e00b",
    ),
    (
        "parallel.tight.map_critical",
        "078ecb72164b9512af2b7e90604eb9b8a62404bcee1ec60a6b9a3842d8f73f13",
    ),
    (
        "parallel.tight.map_noncritical",
        "ad6bb06f9cd3a6dc6530851246b8f0d3c7b32d28080de674bf91073cb3973f30",
    ),
    (
        "parallel.relaxed.remap_timing",
        "ce493a7b388be822915d0ae84abe1ee3610d77b037bac5abd0f6ed3596f05a38",
    ),
    (
        "parallel.relaxed.map_critical",
        "19d30ede3136436331714936c9dd03a41c53c931fe64437f10ba24f9311e358b",
    ),
    (
        "parallel.relaxed.map_noncritical",
        "aad99de0f08229f5bda26040f4557ccbd89496059ab8b244d9da0d90a164f214",
    ),
    (
        "parallel.tight.remap_timing.small_regions",
        "8f6864d7bce1cb7707b5f79232627eefdd3121c4551315475f94b6e35ed4e6e9",
    ),
    (
        "parallel.tight.map_critical.small_regions",
        "8490299e7df0fd4256e4b955a538fac59ad888c3cdf98d6648757381f978c3e3",
    ),
    (
        "parallel.tight.map_noncritical.small_regions",
        "1045016722d645b58ee517c0e58b678a6eb00834dee4a0a5873fd5d621705004",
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
