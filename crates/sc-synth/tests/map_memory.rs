//! Memory of the mapping. A counting allocator measures the bytes that the cuts and the cover
//! of one module hold for each node, on a register-file read multiplexer (the shape of large
//! memories built from flops, tens of candidates per node), and checks them against the
//! storage the documentation states. A module's cost does not depend on the modules next to
//! it. The cover of fixed circuits is pinned by a digest, so a change of the storage cannot
//! change a choice.

#![allow(
    clippy::unwrap_used,
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    clippy::print_stdout,
    clippy::disallowed_methods,
    clippy::many_single_char_names,
    reason = "a test panics on failure and prints its measurement; counts are small; a, b, g, m, r name circuits and measurements"
)]

use std::sync::{Arc, Mutex, OnceLock};

use craft_alloc_probe::Live;
use craft_bit::{BModuleId, BitIr, DffSpec, Lit, MAX_NODES, SetReset};
use craft_db::{LibSet, LoadedLib};
use craft_kernel::run_at;
use sc_check::comb_cut;
use sc_libbuild::{LibInputs, SourceFile, build};
use sc_synth::{Cover, Cut, DontUse, MatchLib, cover_demands, enumerate_priced, map_seq_build};

#[global_allocator]
static ALLOC: Live = Live::new();

/// The counter is global: one measurement at a time. The equalities of bytes need a process
/// per test (nextest), so that no other test allocates during a measurement.
static SERIAL: Mutex<()> = Mutex::new(());

/// The threads of the measurement that has a bound in bytes.
const THREADS: usize = 16;

fn file(path: &std::path::Path) -> SourceFile {
    SourceFile {
        bytes: std::fs::read(path).unwrap(),
        path: path.display().to_string(),
    }
}

fn sky130() -> &'static LibSet {
    static S: OnceLock<LibSet> = OnceLock::new();
    S.get_or_init(|| {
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
    })
}

fn sky_lib() -> &'static MatchLib {
    static M: OnceLock<MatchLib> = OnceLock::new();
    M.get_or_init(|| MatchLib::new(sky130(), &DontUse::none()).unwrap())
}

fn or(ir: &mut BitIr, m: BModuleId, a: Lit, b: Lit) -> Lit {
    ir.and(m, a.not(), b.not(), None).unwrap().not()
}

/// A chain of `n` gates in its own module, to sit next to the measured one.
fn add_big(ir: &mut BitIr, n: u32) {
    let m = ir.add_module("big");
    let a = ir.add_input(m, "a", 0).unwrap();
    let b = ir.add_input(m, "b", 0).unwrap();
    let mut g = a;
    for k in 0..n {
        g = if k % 2 == 0 {
            ir.and(m, g, b, None).unwrap()
        } else {
            ir.xor(m, g, a, None).unwrap()
        };
    }
    ir.add_output(m, "y", 0, g).unwrap();
}

/// A read port of `words` words of `bits` bits in module `rf`: a one-hot decode of the
/// address and, per bit, the OR tree of the selected words.
fn add_read_mux(ir: &mut BitIr, words: usize, bits: usize) -> BModuleId {
    let m = ir.add_module("rf");
    let abits = words.trailing_zeros();
    let addr: Vec<Lit> = (0..abits)
        .map(|i| ir.add_input(m, "a", i).unwrap())
        .collect();
    let mut sel = vec![Lit::TRUE];
    for &a in &addr {
        let mut next = Vec::with_capacity(sel.len() * 2);
        for &s in &sel {
            for x in [a.not(), a] {
                next.push(if s == Lit::TRUE {
                    x
                } else {
                    ir.and(m, s, x, None).unwrap()
                });
            }
        }
        sel = next;
    }
    let mut k = 0u32;
    for b in 0..bits {
        let mut level: Vec<Lit> = sel
            .iter()
            .map(|&s| {
                let w = ir.add_input(m, "w", k).unwrap();
                k += 1;
                ir.and(m, s, w, None).unwrap()
            })
            .collect();
        while level.len() > 1 {
            level = level.chunks(2).map(|p| or(ir, m, p[0], p[1])).collect();
        }
        ir.add_output(m, "y", b as u32, level[0]).unwrap();
    }
    m
}

/// A module `rnd` of `n` random ANDs and XORs over 32 inputs, with 16 outputs.
fn add_random(ir: &mut BitIr, n: usize, seed: u64) -> BModuleId {
    let mut s = seed;
    let mut next = move || {
        s = s.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = s;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    };
    let m = ir.add_module("rnd");
    let mut lits: Vec<Lit> = (0..32).map(|i| ir.add_input(m, "x", i).unwrap()).collect();
    for _ in 0..n {
        // Mostly recent signals, so the logic is deep and reconverges.
        let pick = |r: u64, lits: &Vec<Lit>| {
            let span = lits.len().min(64) as u64;
            let l = lits[lits.len() - 1 - (r % span) as usize];
            if r >> 32 & 1 == 1 { l.not() } else { l }
        };
        let (a, b) = (pick(next(), &lits), pick(next(), &lits));
        if a.node() == b.node() {
            continue;
        }
        let g = if next() % 4 == 0 {
            ir.xor(m, a, b, None).unwrap()
        } else {
            ir.and(m, a, b, None).unwrap()
        };
        lits.push(g);
    }
    for i in 0..16 {
        let l = lits[lits.len() - 1 - i * 7];
        ir.add_output(m, "y", i as u32, l).unwrap();
    }
    m
}

fn demands(ir: &BitIr, m: BModuleId) -> Vec<Lit> {
    comb_cut(ir, m).outputs.iter().map(|o| o.1).collect()
}

/// What the cuts and the cover of `m` cost: the bytes the cuts hold, the peak while they are
/// enumerated and the peak of the cover, each above what was alive before.
struct Measured {
    nodes: usize,
    cuts: usize,
    held: isize,
    cut_peak: isize,
    cover_peak: isize,
    cover: Cover,
}

fn measure(ir: &BitIr, m: BModuleId) -> Measured {
    let lib = sky_lib();
    let nodes = ir.nodes_of(m).len();
    let demands = demands(ir, m);
    ALLOC.start();
    let base = ALLOC.live();
    ALLOC.reset_peak();
    let cuts = enumerate_priced(ir, m, 6, 8, lib);
    let held = ALLOC.live() - base;
    let cut_peak = ALLOC.peak() - base;
    let before = ALLOC.live();
    ALLOC.reset_peak();
    let cover = cover_demands(ir, m, &cuts, lib, 2, &demands).unwrap();
    let cover_peak = ALLOC.peak() - before;
    ALLOC.stop();
    Measured {
        nodes,
        cuts: cuts.total(),
        held,
        cut_peak,
        cover_peak,
        cover,
    }
}

/// The cuts hold their cuts and a few table entries per node, nothing more: the bound is the
/// cuts at their size plus 40 bytes for each node of the module (local ID, slot, start, area
/// flow, fanout) and a little for the nodes it reads. The cover holds 8 bytes per candidate
/// and about 80 bytes of tables per node; a node of this circuit has about 60 candidates, so
/// its peak stays below 800 bytes per node. The batches in flight and the working memory of the
/// workers grow with the threads, so the bound is for [`THREADS`] of them, whatever the host has.
#[test]
fn cuts_and_cover_hold_a_bounded_number_of_bytes_per_node() {
    let _g = SERIAL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut ir = BitIr::new();
    let m = add_read_mux(&mut ir, 4096, 4);
    let r = run_at(THREADS, || measure(&ir, m)).unwrap();
    let per = |b: isize| b as f64 / r.nodes as f64;
    println!(
        "nodes {} cuts {} held {:.0} B/node, enumeration peak {:.0} B/node, cover peak {:.0} B/node",
        r.nodes,
        r.cuts,
        per(r.held),
        per(r.cut_peak),
        per(r.cover_peak)
    );
    let bound = r.cuts * std::mem::size_of::<Cut>() + 40 * r.nodes + 4096;
    assert!(
        r.held <= bound as isize,
        "the cuts hold {} bytes, above {bound}",
        r.held
    );
    assert!(
        per(r.cover_peak) < 800.0,
        "the cover peaks at {:.0} bytes per node",
        per(r.cover_peak)
    );
}

/// A module costs the same bytes whether it is alone or next to a module of 200 000 gates: no
/// table of the cuts or of the cover is sized by the design.
#[test]
fn a_module_costs_the_same_next_to_a_big_module() {
    let _g = SERIAL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut alone = BitIr::new();
    let m = add_random(&mut alone, 1000, 7);
    let mut beside = BitIr::new();
    add_big(&mut beside, 200_000);
    let mb = add_random(&mut beside, 1000, 7);
    // The enumeration runs on the thread pool: its first use starts the workers, whose own
    // tables are not the module's.
    drop(measure(&alone, m));
    let (a, b) = (measure(&alone, m), measure(&beside, mb));
    assert_eq!(a.nodes, b.nodes);
    assert_eq!(
        (a.held, a.cut_peak, a.cover_peak),
        (b.held, b.cut_peak, b.cover_peak),
        "bytes held, enumeration peak, cover peak"
    );
}

fn digest(c: &Cover) -> String {
    let mut h = blake3::Hasher::new();
    for g in &c.gates {
        h.update(&g.root.raw().to_le_bytes());
        h.update(&g.cell.raw().to_le_bytes());
        for l in &g.inputs {
            h.update(&l.raw().to_le_bytes());
        }
        h.update(b";");
    }
    for (a, b) in &c.wires {
        h.update(&a.raw().to_le_bytes());
        h.update(&b.raw().to_le_bytes());
    }
    for p in &c.objective_passes {
        h.update(&p.to_bits().to_le_bytes());
    }
    h.update(&c.area.to_bits().to_le_bytes());
    h.finalize().to_hex().to_string()
}

/// The covers of fixed circuits on sky130, cell by cell and pin by pin. A change of how the cuts
/// or the candidates are stored must not change them; a change of the cover's choices changes
/// these digests on purpose.
#[test]
fn the_cover_is_the_one_pinned() {
    let _g = SERIAL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut ir = BitIr::new();
    let rf = add_read_mux(&mut ir, 256, 3);
    let rnd = add_random(&mut ir, 1000, 11);
    let (a, b) = (measure(&ir, rf), measure(&ir, rnd));
    let again = measure(&ir, rnd);
    assert_eq!(b.cover, again.cover, "the cover is deterministic");
    // Nodes whose cuts reduce to one leaf: the pin covers the wires of the candidates too.
    assert!(!b.cover.wires.is_empty(), "the random circuit has wires");
    println!(
        "rf {} gates {} wires {} um2 {}; rnd {} gates {} wires {} um2 {}",
        a.cover.gates.len(),
        a.cover.wires.len(),
        a.cover.area,
        digest(&a.cover),
        b.cover.gates.len(),
        b.cover.wires.len(),
        b.cover.area,
        digest(&b.cover)
    );
    assert_eq!(
        digest(&a.cover),
        "e6bb745ec292e8fc723086f56052cc382e0f9012883d92f1ebdeef5c791e02e8"
    );
    assert_eq!(
        digest(&b.cover),
        "5b4bb83ea45bcce32a6783ba93f516ca9b5bf3de0697c005a5f644310f3f6e22"
    );
}

/// A module of `n` registers on one clock with a shared enable and a shared synchronous reset
/// and a data input each, so every register has its own builds (the flops that fit, with the
/// enable and the reset on a pin or in front of the data) and logic of its own.
fn add_registers(ir: &mut BitIr, n: u32) -> BModuleId {
    let m = ir.add_module("regs");
    let clk = ir.add_input(m, "clk", 0).unwrap();
    let en = ir.add_input(m, "en", 0).unwrap();
    let sr = ir.add_input(m, "sr", 0).unwrap();
    for r in 0..n {
        let d = ir.add_input(m, "d", r).unwrap();
        let spec = DffSpec {
            clk,
            d,
            en: Some(en),
            async_ctrl: None,
            sync_ctrl: Some((sr, SetReset::Reset)),
        };
        let (_, q) = ir.dff(m, spec, &format!("q{r}"), None).unwrap();
        ir.add_output(m, "q", r, q).unwrap();
    }
    m
}

/// The builds of a register are made for their nodes and their shared logic, and dropped: the
/// choice makes the builds of a register again when it prices it. The module waits for its
/// choice with the plan of each register, a few words, and not with the builds of every
/// register (about thirty allocations of a few hundred bytes for each). Without the choice
/// being able to make them again the bytes alive grow with the builds of all registers.
#[test]
fn the_builds_of_the_registers_are_not_alive_all_at_once() {
    let _g = SERIAL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let n = 20_000u32;
    let mut ir = BitIr::new();
    let m = add_registers(&mut ir, n);
    let lib = sky_lib();
    ALLOC.start();
    let base = ALLOC.live();
    let pending = map_seq_build(&mut ir, m, lib, MAX_NODES).unwrap();
    let held = ALLOC.live() - base;
    let per = held as f64 / f64::from(n);
    println!("pending after the build: {per:.0} B per register");
    drop(pending);
    ALLOC.stop();
    // The rows the build adds to the Bit IR and the table of the gates it made are alike
    // whatever the builds are held; the plans of the registers are a few words each.
    assert!(
        per < 1500.0,
        "{per:.0} bytes alive for each register after the build"
    );
}
