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
        "1f24376735cda3c6f9b019affc54d594fc918dbec423d6ef9071c2de437339fb",
    ),
    (
        "ripple.tight.map_critical",
        "a7026b332c86e42aa1d1a4d5d40499368cdd19318e367c4ad80dcbbc7dcc0239",
    ),
    (
        "ripple.tight.map_noncritical",
        "2c7a13a6c4f011411923ad61b4a88c906f312fb592472389f1266e6a8664d8a3",
    ),
    (
        "ripple.relaxed.remap_timing",
        "1794d1424d15b1bb9432127dd2e3e305c9012606b15d71c586473c61009e6569",
    ),
    (
        "ripple.relaxed.map_critical",
        "fbcad06851585d3c9e339b479ba6abe5821b003654a24f88c0a97e22ceb92a55",
    ),
    (
        "ripple.relaxed.map_noncritical",
        "d7cd9c956b1b516cecda1a1084b382d97000567ec04ed0da5855872e5ece90dd",
    ),
    (
        "chain.tight.remap_timing",
        "15761d2f14685e949c65479bd8adb8f80612a33233ec9a42e4b6fcbee8b6ec99",
    ),
    (
        "chain.tight.map_critical",
        "ec7ae2f87a1adcd678b935977daf250e19d3164c19dbddda439ac91674fa2d8c",
    ),
    (
        "chain.tight.map_noncritical",
        "e2f2b050dbcf7680477c719a448797fef2bdcf70654736317b0642c92165baa8",
    ),
    (
        "chain.relaxed.remap_timing",
        "cde40981bd5a07d06196e2c41abe07ec83c744ebf15e427f61c6f8c614525df0",
    ),
    (
        "chain.relaxed.map_critical",
        "5003ce7fb396ded0601743ebf36c37f3dec5a0121b60fa3153e08caf67cd9be7",
    ),
    (
        "chain.relaxed.map_noncritical",
        "8cc34902e3a2bacf1c56dc218e87b0d60326a7902eb4307990b951e01c60975c",
    ),
    (
        "ripple_constant.tight.remap_timing",
        "78358757eb0ad392ab8a4eaf9c4a958c5cd7d0c50bdf22b6f742d990ec38b064",
    ),
    (
        "ripple_constant.tight.map_critical",
        "49b6fcb1573bf8b78e974d93211561c4cc19e5fd29ad3bd9dc0166bc5200abaf",
    ),
    (
        "ripple_constant.tight.map_noncritical",
        "e3fbd651982525f0d0c4e6dcb74ece804d530c97a64dee400f204c45fce01e56",
    ),
    (
        "ripple_constant.relaxed.remap_timing",
        "bbceca8eeed61a1defe4629b4d36d4f88c35c87109c09104aaabcbf40d22e6dd",
    ),
    (
        "ripple_constant.relaxed.map_critical",
        "2c3135b976ad3b47b0b13a2035d38c0084649739b9187bfbd4276f494ed7c82e",
    ),
    (
        "ripple_constant.relaxed.map_noncritical",
        "11411b1f7593b52dea58cee6bb5fd87bcb9cdc8bc99263f6585c65cf77e25c5f",
    ),
    (
        "parallel.tight.remap_timing",
        "28a554774aeed794a4c9b8b9f9dc814180682a33222caa4dfff70c1c4fd6e00b",
    ),
    (
        "parallel.tight.map_critical",
        "a6d7fcd785d2663323c0bf9b830bbf07e4aecd416909c2e2fe353525e5937e8a",
    ),
    (
        "parallel.tight.map_noncritical",
        "415be19400985d7b4568d178b16fae7f32c98f76622b7eb2a05ac931adc2a54b",
    ),
    (
        "parallel.relaxed.remap_timing",
        "ce493a7b388be822915d0ae84abe1ee3610d77b037bac5abd0f6ed3596f05a38",
    ),
    (
        "parallel.relaxed.map_critical",
        "597e2365557b07dd619a0c43516e280d544a5fa622b252621bf348239edea490",
    ),
    (
        "parallel.relaxed.map_noncritical",
        "1ab1e1c07695ba807420d48b1620b10e77ea75c032fd695297c0839040af206b",
    ),
    (
        "parallel.tight.remap_timing.small_regions",
        "8f6864d7bce1cb7707b5f79232627eefdd3121c4551315475f94b6e35ed4e6e9",
    ),
    (
        "parallel.tight.map_critical.small_regions",
        "5a3901386d8f14119d58d87362c73e190b90d657a9ea26f635595219607fedca",
    ),
    (
        "parallel.tight.map_noncritical.small_regions",
        "ad29637940e492b53a1b0f261c50e31231b142606d3bcc528ca05a9bb8bcae6b",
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
        for n in [4, 16] {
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
        for n in [4, 16] {
            assert_eq!(
                at_threads(n, chain, 40, client, Some(1)).text,
                one.text,
                "{n} threads"
            );
        }
    }
}
