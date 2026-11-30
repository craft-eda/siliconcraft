//! The run time of the timing provider of synthesis on a mapped design (ignored).
//!
//! `SC_PROVIDER_CKPT` names a checkpoint that holds a Bit IR, a library set and constraints and
//! no netlist yet, and `SC_PROVIDER_DIR` (optional) the folder its flow ran in, which its
//! library paths are relative to (the step before the stage `map` of a synthesis flow). The test maps it with
//! `sc_synth::map_design` and the default knobs and runs `sc_db::uniquify` (the timer needs one
//! instance per module; the table names the module the first instance keeps), then for each
//! delay mode builds the provider
//! (one timer build and one full update), reads the boundary times of every module, the slack
//! of every literal of the table and the times of every datapath region, and prints the times
//! next to one plain timer build and full update in the same delay calculation. It runs every
//! read again at 1 thread and at the default thread count and requires the same bits.
//!
//! Run: `SC_PROVIDER_CKPT=<path> nix develop -c cargo nextest run -p sc-app --release
//! --test provider_measure --run-ignored only --no-capture`.

#![allow(
    clippy::unwrap_used,
    clippy::print_stdout,
    clippy::disallowed_methods,
    reason = "a measurement: it prints the seconds of each read, nothing reads them back"
)]
#![allow(
    unreachable_pub,
    reason = "ratchet in xtask/ratchet.toml: make the item pub(crate) or re-export it"
)]

use std::time::Instant;

use sc_bit::{BIT, BitIr};
use sc_core::id::DpRegionId;
use sc_db::Db;
use sc_db::checkpoint::Reader;
use sc_kernel::{Job, run_at};
use sc_opt::provider::{NetlistTiming, ProviderOpts};
use sc_synth::{
    DelayMode, DontUse, LitNets, MapOpts, MatchLib, NoWire, TimingProvider, map_design,
};
use sc_timing::{Timer, TimingKnobs, WireKnobs};

/// Every value the provider gives, as bits, in a fixed order.
fn read_all(db: &Db, nets: &LitNets, mode: DelayMode) -> (Vec<u64>, [f64; 4]) {
    let job = Job::new(None);
    let t0 = Instant::now();
    let mut p = NetlistTiming::new(
        &db.snapshot(),
        &TimingKnobs::default(),
        &WireKnobs::default(),
        ProviderOpts { delay: mode },
        Box::new(NoWire),
        nets.clone(),
        &job,
    )
    .unwrap();
    let t_new = t0.elapsed().as_secs_f64();
    let mut out = Vec::new();
    let t1 = Instant::now();
    for m in &nets.modules {
        let b = p.bounds(m.bit, &job).unwrap();
        out.extend(b.arrival.iter().chain(&b.required).map(|x| x.to_bits()));
    }
    let t_bounds = t1.elapsed().as_secs_f64();
    let t2 = Instant::now();
    for m in &nets.modules {
        let lits: Vec<_> = m.nets.iter().map(|e| e.0).collect();
        let s = p.slack(m.bit, &lits, &job).unwrap();
        out.extend(s.iter().map(|x| x.to_bits()));
    }
    let t_slack = t2.elapsed().as_secs_f64();
    let t3 = Instant::now();
    let snap = db.snapshot();
    for r in 0..snap.design.dp_regions.len() {
        let rb = p.region_bounds(DpRegionId::new(r), &job).unwrap();
        out.extend(
            rb.slack
                .iter()
                .chain(&rb.arrival)
                .chain(&rb.required)
                .map(|x| x.to_bits()),
        );
    }
    let t_regions = t3.elapsed().as_secs_f64();
    (out, [t_new, t_bounds, t_slack, t_regions])
}

#[test]
#[ignore = "measurement: needs SC_PROVIDER_CKPT"]
fn measure_provider() {
    let path = std::env::var("SC_PROVIDER_CKPT").unwrap();
    // The library paths of the checkpoint are relative to the folder the flow ran in.
    if let Ok(dir) = std::env::var("SC_PROVIDER_DIR") {
        std::env::set_current_dir(dir).unwrap();
    }
    let scratch = tempfile::tempdir().unwrap();
    let r = Reader::open_copy(std::path::Path::new(&path), scratch.path()).unwrap();
    let mut db = Db::from_checkpoint(&r, &sc_app::sections::section_registry()).unwrap();
    let snap = db.snapshot();
    let bit: BitIr = snap.design.ext::<BitIr>(&BIT).unwrap().clone();
    let libs = snap.design.libs.clone().unwrap();
    let usable = MatchLib::new(&libs, &DontUse::new(&[]).unwrap()).unwrap();
    let t0 = Instant::now();
    let mut t = db.begin();
    let mapped = map_design(&bit, &usable, &libs, &MapOpts::default(), &mut t).unwrap();
    let _ = t.commit("map");
    // The timer needs one instance per module; the first instance keeps the module that the
    // literal table names.
    let mut t = db.begin();
    let copies = sc_db::uniquify(&mut t).unwrap();
    let _ = t.commit("uniquify");
    let t_map = t0.elapsed().as_secs_f64();
    let cells = mapped.stats.cells();
    let nets = mapped.stats.lit_nets;
    let lit_count: usize = nets.modules.iter().map(|m| m.nets.len()).sum();
    println!(
        "design: {} cells, {} modules ({copies} copies made by uniquify), {lit_count} literals with \
         nets, {} regions; map {t_map:.3} s",
        cells,
        nets.modules.len(),
        db.snapshot().design.dp_regions.len()
    );
    for (mode, calc) in [(DelayMode::Nldm, "correlate"), (DelayMode::Gain, "gain")] {
        let k = TimingKnobs {
            delay_calc: calc.to_owned(),
            ..TimingKnobs::default()
        };
        let job = Job::new(None);
        let t1 = Instant::now();
        let (mut timer, _) = Timer::new(&db.snapshot(), &k, &WireKnobs::default(), &job).unwrap();
        timer.update_full(&job).unwrap();
        let t_timer = t1.elapsed().as_secs_f64();
        let (bits, [t_new, t_bounds, t_slack, t_regions]) = read_all(&db, &nets, mode);
        println!(
            "{}: timer build + full update {t_timer:.3} s; provider new {t_new:.3} s, bounds \
             {t_bounds:.3} s, slack {t_slack:.3} s, regions {t_regions:.3} s; {} values",
            mode.name(),
            bits.len()
        );
        let one = run_at(1, || read_all(&db, &nets, mode).0).unwrap();
        assert_eq!(one, bits, "{} differs at 1 thread", mode.name());
    }
}
