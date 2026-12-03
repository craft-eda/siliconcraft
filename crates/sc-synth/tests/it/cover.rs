//! The area cover: equivalence to the Bit IR (the cover is rebuilt from the truth tables of its
//! cells and checked with `check_comb`), phases and inverters by hand on small libraries, the
//! exact passes, the mux cell, `dont_use`, the failure codes and determinism.

#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    clippy::cast_possible_truncation,
    clippy::float_cmp,
    clippy::similar_names,
    clippy::disallowed_methods,
    clippy::print_stdout,
    reason = "tests; a, b, c are circuit inputs, areas of the small libraries are exact sums, and the measurement prints"
)]

use std::collections::BTreeMap;
use std::sync::{Arc, OnceLock};

use sc_api::diag::Severity;
use sc_bit::{BModuleId, BitIr, DffSpec, Lit, name_key};
use sc_check::{CheckOpts, CutPoint, check_comb, comb_cut, pair};
use sc_core::geom::Point;
use sc_core::id::{FootprintId, LibCellId};
use sc_db::library::{
    DelayKind, FnVar, Footprint, Function, Library, Master, MasterClass, MasterPin, PinDirection,
    PinUse, Symmetry,
};
use sc_db::{Db, LibSet, LoadedLib};
use sc_kernel::Job;
use sc_libbuild::{LibInputs, SourceFile, build};
use sc_sat::{BatSolver, Budget};
use sc_synth::codes::{SYN0401, SYN0405, SYN0407, SYN0408};
use sc_synth::{Cover, DontUse, LowerOpts, MatchLib, cover, cover_passes, enumerate_priced, lower};
use sc_word::{OpId, OpKind, OpSpec, ValueId, VerifyOptions, WordIr, verify};

// ---- helpers ----------------------------------------------------------------------------------

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

fn file(path: &std::path::Path) -> SourceFile {
    SourceFile {
        bytes: std::fs::read(path).unwrap(),
        path: path.display().to_string(),
    }
}

fn sky130() -> &'static LibSet {
    static S: OnceLock<LibSet> = OnceLock::new();
    S.get_or_init(|| {
        let dir = sc_testdata::sky130_hd();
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

// ---- hand-built libraries ---------------------------------------------------------------------

fn pin(name: &str, dir: PinDirection, function: Option<Function>) -> MasterPin {
    MasterPin {
        name: name.into(),
        direction: dir,
        use_: PinUse::Signal,
        cap_ff: 0.0,
        rise_cap_ff: None,
        fall_cap_ff: None,
        max_transition_ps: None,
        max_cap_ff: None,
        max_fanout: None,
        fanout_load: None,
        function,
        three_state: None,
        thresholds: sc_db::library::PinThresholds::default(),
        shapes: Vec::new(),
        pad: None,
        antenna: sc_db::library::PinAntenna::default(),
        internal: Vec::new(),
        supply: None,
        related: sc_db::library::RelatedPins::default(),
        power_down: None,
        low_power: sc_db::library::PinLowPower::default(),
        pulse: sc_db::library::PinPulse::default(),
    }
}

fn master(name: &str, area: f64, pins: Vec<MasterPin>) -> Master {
    Master {
        name: name.into(),
        class: MasterClass::Core,
        size: Point { x: 1, y: 1 },
        site: None,
        symmetry: Symmetry::default(),
        area_um2: Some(area),
        dont_use: false,
        special: Vec::new(),
        has_liberty: true,
        liberty_footprint: None,
        vt_class: None,
        estimated: false,
        buses: Vec::new(),
        pins,
        obstructions: Vec::new(),
        seq: None,
        arcs: Vec::new(),
        family: None,
        footprint: FootprintId::new(0),
        io: None,
        frame: sc_db::library::MasterFrame::default(),
        leakage_nw: None,
        leakage_states: Vec::new(),
        low_power: sc_db::library::MasterLowPower::default(),
    }
}

/// A cell with inputs `A`, `B`, ... and output `Y` of function `bits`.
fn comb(name: &str, area: f64, k: u8, bits: u64) -> Master {
    let mut pins: Vec<MasterPin> = (0..k)
        .map(|i| pin(&char::from(b'A' + i).to_string(), PinDirection::Input, None))
        .collect();
    let vars = (0..u16::from(k)).map(FnVar::Pin).collect();
    pins.push(pin(
        "Y",
        PinDirection::Output,
        Some(Function::TruthTable { vars, bits }),
    ));
    master(name, area, pins)
}

fn libset(mut masters: Vec<Master>) -> LibSet {
    masters.sort_by(|a, b| a.name.cmp(&b.name));
    let members = (0..masters.len())
        .map(|i| LibCellId::new(u32::try_from(i).unwrap()))
        .collect();
    let library = Library {
        route: sc_db::library::RouteRules::default(),
        name: "built".into(),
        dbu_per_micron: 1000,
        manufacturing_grid: 5,
        delay: DelayKind::Liberty,
        ref_slew: None,
        thresholds: sc_db::library::Thresholds::default(),
        design_rules: sc_db::library::DesignRules::default(),
        wire_loads: sc_db::library::WireLoads::default(),
        nom_voltage_v: None,
        operating_conditions: Vec::new(),
        default_operating_conditions: None,
        source_units: None,
        inputs: Vec::new(),
        layers: Vec::new(),
        sites: Vec::new(),
        masters,
        families: Vec::new(),
        footprints: vec![Footprint { members }],
    };
    LibSet::from_libraries(
        "tt",
        vec![LoadedLib {
            path: "built.sclib".into(),
            digest: [0; 32],
            library: Arc::new(library),
        }],
    )
    .unwrap()
}

const AND2: u64 = 0b1000;
const NAND2: u64 = 0b0111;
const NOR2: u64 = 0b0001;
const OR2: u64 = 0b1110;
const XOR2: u64 = 0b0110;
const INV: u64 = 0b01;

/// A multiplexer `S ? A1 : A0` with inputs `A0`, `A1`, `S` (variables 0, 1, 2).
fn mux_bits() -> u64 {
    (0..8u64).fold(0, |t, r| {
        let out = if r >> 2 & 1 == 1 { r >> 1 & 1 } else { r & 1 };
        t | out << r
    })
}

fn cell_named(libs: &LibSet, name: &str) -> LibCellId {
    (0..libs.cell_count())
        .map(LibCellId::new)
        .find(|c| libs.master(*c).name == name)
        .unwrap_or_else(|| panic!("no cell {name}"))
}

fn names(libs: &LibSet, c: &Cover) -> Vec<String> {
    c.gates
        .iter()
        .map(|g| libs.master(g.cell).name.clone())
        .collect()
}

// ---- the equivalence check --------------------------------------------------------------------

/// The module `top` rebuilt from the cover: one input per input of the cut, one output per
/// output, and every gate the sum of products of the truth table of its cell.
struct Rebuilt {
    ir: BitIr,
    m: BModuleId,
}

fn rebuild(ir: &BitIr, m: BModuleId, cover: &Cover, libs: &LibSet) -> Rebuilt {
    let cut = comb_cut(ir, m);
    let mut new = BitIr::new();
    let mm = new.add_module("top");
    let mut src: BTreeMap<u32, Lit> = BTreeMap::new();
    for (i, (_, l)) in cut.inputs.iter().enumerate() {
        src.insert(l.node().raw(), new.add_input(mm, "in", i as u32).unwrap());
    }
    let gates: BTreeMap<u32, usize> = cover
        .gates
        .iter()
        .enumerate()
        .map(|(i, g)| (g.root.raw(), i))
        .collect();
    assert_eq!(gates.len(), cover.gates.len(), "a root appears once");
    let mut memo: BTreeMap<u32, Lit> = BTreeMap::new();
    for (j, (_, l)) in cut.outputs.iter().enumerate() {
        let d = cover.driver(*l);
        let s = signal(&mut new, mm, cover, libs, &gates, &src, &mut memo, d);
        new.add_output(mm, "out", j as u32, s).unwrap();
    }
    Rebuilt { ir: new, m: mm }
}

#[allow(
    clippy::too_many_arguments,
    reason = "one recursion over shared tables"
)]
fn signal(
    new: &mut BitIr,
    mm: BModuleId,
    cover: &Cover,
    libs: &LibSet,
    gates: &BTreeMap<u32, usize>,
    src: &BTreeMap<u32, Lit>,
    memo: &mut BTreeMap<u32, Lit>,
    l: Lit,
) -> Lit {
    if let Some(&x) = memo.get(&l.raw()) {
        return x;
    }
    let r = if let Some(&gi) = gates.get(&l.raw()) {
        let g = &cover.gates[gi];
        let m = libs.master(g.cell);
        let out = m
            .pins
            .iter()
            .find(|p| p.direction == PinDirection::Output)
            .unwrap();
        let (vars, bits) = match &out.function {
            Some(Function::TruthTable { vars, bits }) => (vars.clone(), *bits),
            f => panic!("cell {} has no table: {f:?}", m.name),
        };
        {
            let mut pins: Vec<u16> = vars
                .iter()
                .map(|v| match v {
                    FnVar::Pin(p) => *p,
                    v @ FnVar::State(_) => panic!("{v:?}"),
                })
                .collect();
            let by_var = pins.clone();
            pins.sort_unstable();
            assert_eq!(g.inputs.len(), vars.len(), "{}: one input per pin", m.name);
            let ins: Vec<Lit> = by_var
                .iter()
                .map(|p| {
                    let rank = pins.iter().position(|q| q == p).unwrap();
                    signal(new, mm, cover, libs, gates, src, memo, g.inputs[rank])
                })
                .collect();
            let mut sum: Option<Lit> = None;
            for r in 0..1u64 << ins.len() {
                if bits >> r & 1 == 0 {
                    continue;
                }
                let mut term: Option<Lit> = None;
                for (i, x) in ins.iter().enumerate() {
                    let lit = if r >> i & 1 == 1 { *x } else { x.not() };
                    term = Some(term.map_or(lit, |t| new.and(mm, t, lit, None).unwrap()));
                }
                let t = term.unwrap();
                sum = Some(sum.map_or(t, |s| new.and(mm, s.not(), t.not(), None).unwrap().not()));
            }
            sum.unwrap()
        }
    } else if l.node().raw() == 0 {
        // A constant stays a constant.
        l
    } else if !l.is_compl() && src.contains_key(&l.node().raw()) {
        src[&l.node().raw()]
    } else {
        panic!("the signal {l:?} is neither a source nor the root of a gate");
    };
    memo.insert(l.raw(), r);
    r
}

/// Whether the rebuilt cover and the module are equal at every output, by `check_comb`.
fn equivalent(ir: &BitIr, m: BModuleId, cover: &Cover, libs: &LibSet) -> bool {
    // The area of the cover is the area of its cells, and nothing else: no tie cell.
    let area = |c: LibCellId| libs.master(c).area_um2.unwrap();
    let sum: f64 = cover.gates.iter().map(|g| area(g.cell)).sum();
    assert!((sum - cover.area).abs() < 1e-6, "{sum} {}", cover.area);
    let re = rebuild(ir, m, cover, libs);
    let (a, b) = (comb_cut(ir, m), comb_cut(&re.ir, re.m));
    let key_a = |p: &CutPoint| {
        a.inputs
            .iter()
            .position(|x| x.0 == *p)
            .map(|i| format!("in[{i}]"))
            .or_else(|| {
                a.outputs
                    .iter()
                    .position(|x| x.0 == *p)
                    .map(|j| format!("out[{j}]"))
            })
    };
    let key_b = name_key(&re.ir, re.m);
    let pairs = pair(&a, &b, &key_a, &key_b).unwrap();
    let opts = CheckOpts {
        sim_words: 4,
        budget: Budget::UNLIMITED,
        escalation: 0,
        members: 1,
        local: false,
        seed: 3,
    };
    check_comb(
        (ir, m),
        (&re.ir, re.m),
        &pairs,
        &opts,
        &mut BatSolver::new(),
        &Job::default(),
    )
    .unwrap()
    .all_equal()
}

/// Covers module `m` with priced cuts of at most 6 leaves.
fn run(ir: &BitIr, m: BModuleId, lib: &MatchLib) -> Cover {
    let cuts = enumerate_priced(ir, m, 6, 8, lib);
    cover(ir, m, &cuts, lib).unwrap_or_else(|d| panic!("{d:#?}"))
}

// ---- circuits ---------------------------------------------------------------------------------

/// Six inputs, two flops, `gates` AND and XOR gates over everything made so far, the last
/// gates as outputs and random data inputs of the flops.
fn random_circuit(seed: u64, gates: usize) -> (BitIr, BModuleId) {
    random_circuit_with(seed, gates, false)
}

/// As `random_circuit`; with `degenerate` a gate sometimes reads one node twice, which makes a
/// wire (`x & x`), a constant (`x & !x`, `x ^ x`) or the complement of a wire.
fn random_circuit_with(seed: u64, gates: usize, degenerate: bool) -> (BitIr, BModuleId) {
    let mut rng = Rng(seed);
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let mut pool: Vec<Lit> = (0..6).map(|i| ir.add_input(m, "i", i).unwrap()).collect();
    let clk = ir.add_input(m, "clk", 0).unwrap();
    let mut seqs = Vec::new();
    for name in ["r0", "r1"] {
        let spec = DffSpec {
            clk,
            d: pool[0],
            en: None,
            async_ctrl: None,
            sync_ctrl: None,
        };
        let (s, q) = ir.dff(m, spec, name, None).unwrap();
        seqs.push(s);
        pool.push(q);
    }
    for _ in 0..gates {
        let a = pool[rng.below(pool.len())];
        let mut b = pool[rng.below(pool.len())];
        let same = degenerate && rng.below(5) == 0;
        if same {
            b = a;
        }
        while !same && b.node() == a.node() {
            b = pool[rng.below(pool.len())];
        }
        let a = if rng.next() & 1 == 1 { a.not() } else { a };
        let b = if rng.next() & 1 == 1 { b.not() } else { b };
        let g = if rng.next().is_multiple_of(3) {
            ir.xor(m, a, b, None).unwrap()
        } else {
            ir.and(m, a, b, None).unwrap()
        };
        pool.push(g);
    }
    for s in seqs {
        let d = pool[rng.below(pool.len())];
        ir.set_seq_data(s, d).unwrap();
    }
    let n = pool.len();
    for (bit, l) in pool[n.saturating_sub(4)..].iter().enumerate() {
        ir.add_output(m, "o", bit as u32, *l).unwrap();
    }
    (ir, m)
}

/// A module with inputs `a`, `b`, `c` and the outputs `o[k]` given by `f`.
fn small(f: impl FnOnce(&mut BitIr, BModuleId, [Lit; 3]) -> Vec<Lit>) -> (BitIr, BModuleId) {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let ins = [0, 1, 2].map(|i| ir.add_input(m, "i", i).unwrap());
    let outs = f(&mut ir, m, ins);
    for (k, l) in outs.into_iter().enumerate() {
        ir.add_output(m, "o", k as u32, l).unwrap();
    }
    (ir, m)
}

fn value(ir: &WordIr, op: OpId) -> ValueId {
    ValueId::new(ir.op_results(op).start)
}

/// The 16-bit adder of the lowering: `y = a + b`.
fn lowered_adder(width: u32) -> (BitIr, BModuleId) {
    let mut w = WordIr::new();
    let m = w.add_module("top").unwrap();
    let mut inp = |name: &str| {
        let op = w
            .add_op(m, OpSpec::Input { name, width }, None, None)
            .unwrap();
        value(&w, op)
    };
    let a = inp("a");
    let b = inp("b");
    let op = w
        .add_op(
            m,
            OpSpec::Nary {
                kind: OpKind::Add,
                args: &[a, b],
            },
            None,
            None,
        )
        .unwrap();
    let y = value(&w, op);
    w.add_op(
        m,
        OpSpec::Output {
            name: "y",
            value: y,
        },
        None,
        None,
    )
    .unwrap();
    let mut db = Db::new();
    let mut t = db.begin();
    t.add_dp_region("r0");
    let _ = t.commit("regions");
    let table = db.snapshot().design.dp_regions.clone();
    let report = verify(&w, &table, &VerifyOptions::structural(1000));
    assert!(report.diags.is_empty(), "{:#?}", report.diags);
    let l = lower(&w, sky130(), sky_lib(), &LowerOpts::default()).unwrap();
    let top = l
        .bit
        .modules()
        .into_iter()
        .find(|x| l.bit.module_name(*x) == "top")
        .unwrap();
    (l.bit, top)
}

// ---- tests ------------------------------------------------------------------------------------

#[test]
fn cover_is_equivalent() {
    let libs = sky130();
    let lib = sky_lib();
    let mut gates = 0;
    for seed in 0..200 {
        let (ir, m) = random_circuit(seed, 12 + (seed as usize % 30));
        let c = run(&ir, m, lib);
        assert!(equivalent(&ir, m, &c, libs), "seed {seed}");
        gates += c.gates.len();
    }
    assert!(gates > 1000, "{gates}");
    // Wires, constants and their complements feeding gates and inverters.
    let mut wires = 0;
    for seed in 0..100 {
        let (ir, m) = random_circuit_with(seed, 30, true);
        let c = run(&ir, m, lib);
        assert!(equivalent(&ir, m, &c, libs), "degenerate seed {seed}");
        wires += c.wires.len();
    }
    assert!(wires > 20, "{wires}");
    let (ir, m) = lowered_adder(16);
    let c = run(&ir, m, lib);
    assert!(equivalent(&ir, m, &c, libs), "the lowered 16-bit adder");
    assert!(c.gates.len() > 30, "{}", c.gates.len());
}

#[test]
fn exact_area_never_worse_than_area_flow() {
    let lib = sky_lib();
    let mut better = 0.0;
    let mut circuits = vec![lowered_adder(16)];
    circuits.extend((0..40).map(|s| random_circuit(s, 80)));
    for (ir, m) in &circuits {
        let cuts = enumerate_priced(ir, *m, 6, 8, lib);
        let c = cover(ir, *m, &cuts, lib).unwrap();
        assert_eq!(c.objective_passes.len(), 3);
        let flow = cover_passes(ir, *m, &cuts, lib, 0).unwrap();
        assert_eq!(flow.objective_passes.len(), 1);
        assert_eq!(
            flow.objective_passes[0], c.objective_passes[0],
            "the first pass is the same"
        );
        // The constant pins of the cover are folded after the passes, which can only make the
        // cells smaller than the objective the passes counted.
        assert!(flow.area <= c.objective_passes[0] + 1e-6);
        for w in c.objective_passes.windows(2) {
            assert!(w[1] <= w[0] + 1e-6, "{:?}", c.objective_passes);
        }
        assert!(c.area <= c.objective_passes[2] + 1e-6);
        better += c.objective_passes[0] - c.area;
    }
    // The exact passes find savings that area flow misses.
    assert!(better > 1.0, "{better}");
}

#[test]
fn cover_area_is_the_sum_of_its_cells() {
    let libs = sky130();
    let (ir, m) = lowered_adder(16);
    let c = run(&ir, m, sky_lib());
    let by_cell: f64 = c
        .gates
        .iter()
        .map(|g| libs.master(g.cell).area_um2.unwrap())
        .sum();
    assert!((by_cell - c.area).abs() < 1e-6, "{by_cell} {}", c.area);
}

#[test]
fn mux_maps_to_mux2_when_cheaper() {
    // out = s ? a : b, written as OR(AND(s, a), AND(!s, b)).
    let mux = |ir: &mut BitIr, m, [s, a, b]: [Lit; 3]| {
        let x = ir.and(m, s, a, None).unwrap();
        let y = ir.and(m, s.not(), b, None).unwrap();
        vec![ir.and(m, x.not(), y.not(), None).unwrap().not()]
    };
    let cells = |mux_area: f64| {
        vec![
            comb("inv_1", 3.0, 1, INV),
            comb("nand2_1", 4.0, 2, NAND2),
            comb("mux2_1", mux_area, 3, mux_bits()),
        ]
    };
    // Cheaper than three NANDs and an inverter (15): one mux cell.
    let libs = libset(cells(7.0));
    let lib = MatchLib::new(&libs, &DontUse::none()).unwrap();
    let (ir, m) = small(mux);
    let c = run(&ir, m, &lib);
    assert_eq!(names(&libs, &c), ["mux2_1"]);
    assert_eq!(c.area, 7.0);
    assert!(equivalent(&ir, m, &c, &libs));
    // Dearer than 15: three NAND2 and an inverter on the select.
    let libs = libset(cells(20.0));
    let lib = MatchLib::new(&libs, &DontUse::none()).unwrap();
    let c = run(&ir, m, &lib);
    let mut got = names(&libs, &c);
    got.sort();
    assert_eq!(got, ["inv_1", "nand2_1", "nand2_1", "nand2_1"]);
    assert_eq!(c.area, 15.0);
    assert!(equivalent(&ir, m, &c, &libs));
    // sky130: the mux is one mux2 cell, and without mux cells it costs more.
    let sky = sky130();
    let c = run(&ir, m, sky_lib());
    assert_eq!(names(sky, &c), ["sky130_fd_sc_hd__mux2_1"]);
    assert_eq!(
        c.area,
        sky.master(cell_named(sky, "sky130_fd_sc_hd__mux2_1"))
            .area_um2
            .unwrap()
    );
    let d = DontUse::new(&["*mux*".to_owned()]).unwrap();
    let no_mux = MatchLib::new(sky, &d).unwrap();
    let c2 = run(&ir, m, &no_mux);
    assert!(c2.area > c.area, "{} {}", c2.area, c.area);
    assert!(names(sky, &c2).iter().all(|n| !n.contains("mux")));
    assert!(equivalent(&ir, m, &c2, sky));
}

#[test]
fn phase_is_the_cheaper_of_direct_and_complement() {
    // Library: and2 6, nand2 4, nor2 4, inv 3.
    let libs = libset(vec![
        comb("inv_1", 3.0, 1, INV),
        comb("nand2_1", 4.0, 2, NAND2),
        comb("nor2_1", 4.0, 2, NOR2),
        comb("and2_1", 6.0, 2, AND2),
    ]);
    let lib = MatchLib::new(&libs, &DontUse::none()).unwrap();
    // x = a & b used as x: and2 (6) beats nand2 and an inverter (7).
    let (ir, m) = small(|ir, m, [a, b, _]| vec![ir.and(m, a, b, None).unwrap()]);
    let c = run(&ir, m, &lib);
    assert_eq!(names(&libs, &c), ["and2_1"]);
    assert_eq!(c.area, 6.0);
    // !x: nand2 (4) beats and2 and an inverter (9).
    let (ir, m) = small(|ir, m, [a, b, _]| vec![ir.and(m, a, b, None).unwrap().not()]);
    let c = run(&ir, m, &lib);
    assert_eq!(names(&libs, &c), ["nand2_1"]);
    assert_eq!(c.area, 4.0);
    assert!(equivalent(&ir, m, &c, &libs));
    // Both x and !x: nand2 and the inverter of its output (7), not and2 and nand2 (10) and
    // not and2 and an inverter (9). One inverter.
    let (ir, m) = small(|ir, m, [a, b, _]| {
        let x = ir.and(m, a, b, None).unwrap();
        vec![x, x.not()]
    });
    let c = run(&ir, m, &lib);
    let mut got = names(&libs, &c);
    got.sort();
    assert_eq!(got, ["inv_1", "nand2_1"]);
    assert_eq!(c.area, 7.0);
    let x = c
        .gates
        .iter()
        .find(|g| libs.master(g.cell).name == "inv_1")
        .unwrap();
    let nand = c
        .gates
        .iter()
        .find(|g| libs.master(g.cell).name == "nand2_1")
        .unwrap();
    assert_eq!(x.inputs, [nand.root], "the inverter reads the NAND");
    assert_eq!(x.root, nand.root.not());
    assert!(equivalent(&ir, m, &c, &libs));
}

#[test]
fn input_phase_is_priced_and_the_inverter_is_shared() {
    // No NOR: and2 6, nand2 4, or2 6, inv 3.
    let libs = libset(vec![
        comb("inv_1", 3.0, 1, INV),
        comb("nand2_1", 4.0, 2, NAND2),
        comb("or2_1", 6.0, 2, OR2),
        comb("and2_1", 6.0, 2, AND2),
    ]);
    let lib = MatchLib::new(&libs, &DontUse::none()).unwrap();
    // !a & b: the cheapest is an inverter on a and and2 (9).
    let (ir, m) = small(|ir, m, [a, b, _]| vec![ir.and(m, a.not(), b, None).unwrap()]);
    let c = run(&ir, m, &lib);
    assert_eq!(c.area, 9.0);
    assert!(equivalent(&ir, m, &c, &libs));
    // Two users of !a share one inverter: 3 + 6 + 6, not 3 + 6 + 3 + 6.
    let (ir, m) = small(|ir, m, [a, b, c]| {
        vec![
            ir.and(m, a.not(), b, None).unwrap(),
            ir.and(m, a.not(), c, None).unwrap(),
        ]
    });
    let cv = run(&ir, m, &lib);
    assert_eq!(cv.area, 15.0, "{:?}", names(&libs, &cv));
    let invs: Vec<_> = cv
        .gates
        .iter()
        .filter(|g| libs.master(g.cell).name == "inv_1")
        .collect();
    assert_eq!(invs.len(), 1);
    assert!(equivalent(&ir, m, &cv, &libs));
}

#[test]
fn constants_and_wires_need_no_cell() {
    let libs = libset(vec![
        comb("inv_1", 3.0, 1, INV),
        comb("and2_1", 6.0, 2, AND2),
        comb("xor2_1", 9.0, 2, XOR2),
    ]);
    let lib = MatchLib::new(&libs, &DontUse::none()).unwrap();
    // o0 = a & a (a wire), o1 = a & !a (0), o2 = a ^ !a (1), o3 = a ^ a (0), o4 = a & !a again.
    let (ir, m) = small(|ir, m, [a, _, _]| {
        vec![
            ir.and(m, a, a, None).unwrap(),
            ir.and(m, a, a.not(), None).unwrap(),
            ir.xor(m, a, a.not(), None).unwrap(),
            ir.xor(m, a, a, None).unwrap(),
            ir.and(m, a, a.not(), None).unwrap(),
        ]
    });
    let c = run(&ir, m, &lib);
    // The library has no tie cell and the cover needs none: a constant is a constant.
    assert_eq!(c.gates.len(), 0, "{:?}", c.gates);
    assert_eq!(c.area, 0.0);
    // The outputs o1 to o4 read the constants 0, 1, 0, 0.
    let outs: Vec<Lit> = comb_cut(&ir, m)
        .outputs
        .iter()
        .map(|o| c.driver(o.1))
        .collect();
    assert_eq!(outs[1..], [Lit::FALSE, Lit::TRUE, Lit::FALSE, Lit::FALSE]);
    // The wire: the node `a & a` is connected to the input.
    let a = ir
        .nodes_of(m)
        .into_iter()
        .find(|n| ir.node_kind(*n) == sc_bit::NodeKind::Input)
        .unwrap();
    let wire_node = ir
        .nodes_of(m)
        .into_iter()
        .find(|n| ir.node_kind(*n) == sc_bit::NodeKind::And)
        .unwrap();
    assert_eq!(
        c.driver(Lit::new(wire_node, false)),
        Lit::new(a, false),
        "{:?}",
        c.wires
    );
    assert_eq!(c.driver(Lit::new(a, false)), Lit::new(a, false));
    assert!(equivalent(&ir, m, &c, &libs));
}

#[test]
fn a_wire_to_a_complement_is_an_inverter() {
    let libs = libset(vec![
        comb("inv_1", 3.0, 1, INV),
        comb("and2_1", 6.0, 2, AND2),
    ]);
    let lib = MatchLib::new(&libs, &DontUse::none()).unwrap();
    // o = !(a & a) is the complement of a wire: one inverter.
    let (ir, m) = small(|ir, m, [a, _, _]| vec![ir.and(m, a, a, None).unwrap().not()]);
    let c = run(&ir, m, &lib);
    assert_eq!(names(&libs, &c), ["inv_1"]);
    assert_eq!(c.area, 3.0);
    assert!(equivalent(&ir, m, &c, &libs));
}

#[test]
fn only_dont_use_cover_is_syn0405() {
    let (ir, m) = small(|ir, m, [a, b, _]| vec![ir.xor(m, a, b, None).unwrap()]);
    let sky = sky130();
    let d = DontUse::new(&[
        "sky130_fd_sc_hd__xor2_*".to_owned(),
        "sky130_fd_sc_hd__xnor2_*".to_owned(),
    ])
    .unwrap();
    let lib = MatchLib::new(sky, &d).unwrap();
    let cuts = enumerate_priced(&ir, m, 6, 8, &lib);
    let e = cover(&ir, m, &cuts, &lib).unwrap_err();
    assert_eq!(e.code(), SYN0405);
    assert_eq!(e.severity(), Severity::Error);
    for want in [
        "module `top`",
        "sky130_fd_sc_hd__xor2_1",
        "sky130_fd_sc_hd__xnor2_4",
        "a pattern of `synth.dont_use` matches it",
        "0x6 of 2 inputs",
    ] {
        assert!(e.message.contains(want), "{want}: {}", e.message);
    }
    // The payload names the cells.
    let payload = e.payload.to_string();
    assert!(payload.contains("sky130_fd_sc_hd__xor2_2"), "{payload}");
    // With the cells usable the same module is covered by one of them.
    let c = run(&ir, m, sky_lib());
    assert_eq!(c.gates.len(), 1);
    assert!(
        sky.master(c.gates[0].cell).name.contains("xor2_1")
            || sky.master(c.gates[0].cell).name.contains("xnor2_1")
    );
}

#[test]
fn a_flagged_cell_alone_is_syn0405_and_is_named_with_its_reason() {
    let mut x = comb("xor2_1", 9.0, 2, XOR2);
    x.dont_use = true;
    let libs = libset(vec![
        comb("inv_1", 3.0, 1, INV),
        comb("and2_1", 6.0, 2, AND2),
        x,
    ]);
    let lib = MatchLib::new(&libs, &DontUse::none()).unwrap();
    let (ir, m) = small(|ir, m, [a, b, _]| vec![ir.xor(m, a, b, None).unwrap()]);
    let cuts = enumerate_priced(&ir, m, 6, 8, &lib);
    let e = cover(&ir, m, &cuts, &lib).unwrap_err();
    assert_eq!(e.code(), SYN0405);
    assert!(
        e.message
            .contains("`xor2_1` (its Liberty `dont_use` flag is set)"),
        "{}",
        e.message
    );
}

#[test]
fn a_special_purpose_cell_alone_is_syn0407_and_a_mix_stays_syn0405() {
    use sc_db::library::SpecialRole;
    let build = |flagged: bool| {
        let mut x = comb("xor2_1", 9.0, 2, XOR2);
        x.special = vec![SpecialRole::Isolation];
        let mut y = comb("xor2_2", 10.0, 2, XOR2);
        y.dont_use = flagged;
        y.special = vec![SpecialRole::AlwaysOn];
        let libs = libset(vec![
            comb("inv_1", 3.0, 1, INV),
            comb("and2_1", 6.0, 2, AND2),
            x,
            y,
        ]);
        let lib = MatchLib::new(&libs, &DontUse::none()).unwrap();
        let (ir, m) = small(|ir, m, [a, b, _]| vec![ir.xor(m, a, b, None).unwrap()]);
        let cuts = enumerate_priced(&ir, m, 6, 8, &lib);
        cover(&ir, m, &cuts, &lib).unwrap_err()
    };
    // Every cell that would cover the node is kept out for its purpose.
    let e = build(false);
    assert_eq!(e.code(), SYN0407);
    assert_eq!(e.severity(), Severity::Error);
    for want in [
        "module `top`",
        "`xor2_1`",
        "`xor2_2`",
        "special-purpose cell",
        "0x6 of 2 inputs",
    ] {
        assert!(e.message.contains(want), "{want}: {}", e.message);
    }
    // One of them also flagged: the flag is the older condition and stays SYN0405.
    let e = build(true);
    assert_eq!(e.code(), SYN0405);
    assert!(
        e.message
            .contains("`xor2_2` (its Liberty `dont_use` flag is set)"),
        "{}",
        e.message
    );
}

#[test]
fn dont_use_cells_are_never_chosen() {
    let sky = sky130();
    let pats = ["*nand2*", "*nor2*", "*a21oi*", "*inv_1"].map(str::to_owned);
    let d = DontUse::new(&pats).unwrap();
    let lib = MatchLib::new(sky, &d).unwrap();
    for seed in 0..30 {
        let (ir, m) = random_circuit(seed, 60);
        let c = run(&ir, m, &lib);
        for g in &c.gates {
            let n = &sky.master(g.cell).name;
            assert!(
                !n.contains("nand2")
                    && !n.contains("nor2")
                    && !n.contains("a21oi")
                    && !n.ends_with("inv_1"),
                "{n}"
            );
        }
        assert!(equivalent(&ir, m, &c, sky));
    }
}

#[test]
fn no_cover_is_syn0401() {
    // No XOR cell at all: not usable, not excluded.
    let libs = libset(vec![
        comb("inv_1", 3.0, 1, INV),
        comb("and2_1", 6.0, 2, AND2),
    ]);
    let lib = MatchLib::new(&libs, &DontUse::none()).unwrap();
    let (ir, m) = small(|ir, m, [a, b, _]| vec![ir.xor(m, a, b, None).unwrap()]);
    let cuts = enumerate_priced(&ir, m, 6, 8, &lib);
    let e = cover(&ir, m, &cuts, &lib).unwrap_err();
    assert_eq!(e.code(), SYN0401);
    assert_eq!(e.severity(), Severity::Error);
    for want in ["module `top`", "usable or not", "0x6 of 2 inputs"] {
        assert!(e.message.contains(want), "{want}: {}", e.message);
    }
}

#[test]
fn a_dead_node_that_no_cell_covers_is_not_an_error() {
    // The XOR is not read by anything: no demand reaches it.
    let libs = libset(vec![
        comb("inv_1", 3.0, 1, INV),
        comb("and2_1", 6.0, 2, AND2),
    ]);
    let lib = MatchLib::new(&libs, &DontUse::none()).unwrap();
    let (ir, m) = small(|ir, m, [a, b, _]| {
        let _dead = ir.xor(m, a, b, None).unwrap();
        vec![ir.and(m, a, b, None).unwrap()]
    });
    let c = run(&ir, m, &lib);
    assert_eq!(names(&libs, &c), ["and2_1"]);
}

#[test]
fn every_wiring_of_matches_all_reproduces_the_function() {
    let libs = sky130();
    let lib = sky_lib();
    let mut rng = Rng(77);
    let mut extra = 0;
    for k in 2..=4u8 {
        for _ in 0..40 {
            let tt = rng.next() & ((1u64 << (1u32 << k)) - 1);
            let all = lib.matches_all(tt, k);
            let first = lib.matches(tt, k);
            assert!(all.len() >= first.len());
            extra += all.len() - first.len();
            for mt in &all {
                let out = libs
                    .master(mt.cell)
                    .pins
                    .iter()
                    .find(|p| p.direction == PinDirection::Output)
                    .unwrap();
                let Some(Function::TruthTable { vars, bits }) = &out.function else {
                    panic!()
                };
                assert_eq!(vars.len(), usize::from(k));
                for r in 0..1usize << k {
                    let z = (0..usize::from(k)).fold(0usize, |z, i| {
                        z | ((r >> mt.perm[i] & 1) ^ (usize::from(mt.in_neg) >> i & 1)) << i
                    });
                    let got = ((*bits >> z & 1) == 1) ^ mt.out_neg;
                    assert_eq!(
                        u64::from(got),
                        tt >> r & 1,
                        "tt {tt:#x} k {k} {mt:?} row {r}"
                    );
                }
            }
            // The first match of `matches` is among them.
            for f in &first {
                assert!(all.iter().any(|a| a == f), "{f:?}");
            }
        }
    }
    // Symmetric cells have more than one wiring.
    assert!(extra > 0);
    // The multiplexer: a wiring with no negated input and no output negation exists.
    let all = lib.matches_all(mux_bits(), 3);
    assert!(
        all.iter()
            .any(|a| a.in_neg == 0 && !a.out_neg && libs.master(a.cell).name.contains("mux2_1"))
    );
}

#[test]
fn cover_is_deterministic() {
    let lib = sky_lib();
    for (ir, m) in [lowered_adder(16), random_circuit(9, 150)] {
        let first = run(&ir, m, lib);
        for _ in 0..3 {
            let again = run(&ir, m, lib);
            assert_eq!(format!("{first:?}"), format!("{again:?}"));
        }
    }
}

/// Cell counts and areas of the passes on the lowered 16-bit adder and, when `SC_COVER_AIG`
/// names an AIGER file (the EPFL adder), on that file. It measures and does not assert.
///
/// Run: `SC_COVER_AIG=adder.aig nix develop -c cargo test -p sc-synth --release --test cover
/// -- --ignored --nocapture measure`.
#[test]
#[ignore = "measures; the numbers are in technology-mapping.md"]
fn measure() {
    let libs = sky130();
    let lib = sky_lib();
    let mut circuits = vec![("lowered 16-bit adder".to_owned(), lowered_adder(16))];
    if let Ok(path) = std::env::var("SC_COVER_AIG") {
        let bytes = std::fs::read(&path).unwrap();
        let aig = sc_bit::aiger::read(&bytes, &path).unwrap();
        let mut ir = BitIr::new();
        let (m, _) = sc_bit::aiger::aig_to_module(&aig, &mut ir, "top").unwrap();
        circuits.push((format!("AIGER {path}"), (ir, m)));
    }
    for (name, (ir, m)) in circuits {
        let ands = ir
            .nodes_of(m)
            .into_iter()
            .filter(|n| {
                matches!(
                    ir.node_kind(*n),
                    sc_bit::NodeKind::And | sc_bit::NodeKind::Xor
                )
            })
            .count();
        let cuts = enumerate_priced(&ir, m, 6, 8, lib);
        let c = cover(&ir, m, &cuts, lib).unwrap();
        let mut by_cell: BTreeMap<&str, usize> = BTreeMap::new();
        for g in &c.gates {
            *by_cell.entry(&libs.master(g.cell).name).or_default() += 1;
        }
        let inv = lib.inverter().0;
        println!(
            "{name}: {ands} AND/XOR nodes, {} cells ({} inverters), passes {:?}, area {:.4} um2",
            c.gates.len(),
            c.gates.iter().filter(|g| g.cell == inv).count(),
            c.objective_passes,
            c.area
        );
        for (n, k) in by_cell {
            println!("  {k:5} {n}");
        }
    }
}

#[test]
fn a_wire_feeds_a_gate_and_an_inverter() {
    let libs = libset(vec![
        comb("inv_1", 3.0, 1, INV),
        comb("and2_1", 6.0, 2, AND2),
        comb("nand2_1", 4.0, 2, NAND2),
    ]);
    let lib = MatchLib::new(&libs, &DontUse::none()).unwrap();
    // w = a & a is a wire; o0 = w & b reads it through the wire, o1 = !w & c needs its
    // complement, an inverter on a.
    let (ir, m) = small(|ir, m, [a, b, c]| {
        let w = ir.and(m, a, a, None).unwrap();
        vec![
            ir.and(m, w, b, None).unwrap(),
            ir.and(m, w.not(), c, None).unwrap(),
        ]
    });
    let cv = run(&ir, m, &lib);
    assert_ne!(cv.wires.len(), 0);
    assert!(equivalent(&ir, m, &cv, &libs));
    // The gates read the input, never the wire node.
    let a = ir
        .nodes_of(m)
        .into_iter()
        .find(|n| ir.node_kind(*n) == sc_bit::NodeKind::Input)
        .unwrap();
    let w = ir
        .nodes_of(m)
        .into_iter()
        .find(|n| ir.node_kind(*n) == sc_bit::NodeKind::And)
        .unwrap();
    for g in &cv.gates {
        assert!(g.inputs.iter().all(|l| l.node() != w), "{g:?}");
        assert_ne!(g.root.node(), w);
    }
    assert!(
        cv.gates
            .iter()
            .any(|g| g.inputs.contains(&Lit::new(a, true)))
    );
}

/// A module `top` with `o = (a ^ b) & c` and the XOR node.
fn xor_below_and() -> (BitIr, BModuleId, sc_bit::NodeId) {
    let (ir, m) = small(|ir, m, [a, b, c]| {
        let x = ir.xor(m, a, b, None).unwrap();
        vec![ir.and(m, x, c, None).unwrap()]
    });
    let x = ir
        .nodes_of(m)
        .into_iter()
        .find(|n| ir.node_kind(*n) == sc_bit::NodeKind::Xor)
        .unwrap();
    (ir, m, x)
}

#[test]
fn the_culprit_below_the_demand_is_named() {
    let (ir, m, x) = xor_below_and();
    // No XOR cell at all: SYN0401 names the XOR node, not the AND that is demanded.
    let libs = libset(vec![
        comb("inv_1", 3.0, 1, INV),
        comb("and2_1", 6.0, 2, AND2),
    ]);
    let lib = MatchLib::new(&libs, &DontUse::none()).unwrap();
    let cuts = enumerate_priced(&ir, m, 6, 8, &lib);
    let e = cover(&ir, m, &cuts, &lib).unwrap_err();
    assert_eq!(e.code(), SYN0401);
    assert!(
        e.message.contains(&format!("node {},", x.raw())),
        "{}",
        e.message
    );
    assert!(e.message.contains("0x6 of 2 inputs"), "{}", e.message);
    // A flagged XOR: SYN0405 names the node and the cell.
    let mut flagged = comb("xor2_1", 9.0, 2, XOR2);
    flagged.dont_use = true;
    let libs = libset(vec![
        comb("inv_1", 3.0, 1, INV),
        comb("and2_1", 6.0, 2, AND2),
        flagged,
    ]);
    let lib = MatchLib::new(&libs, &DontUse::none()).unwrap();
    let cuts = enumerate_priced(&ir, m, 6, 8, &lib);
    let e = cover(&ir, m, &cuts, &lib).unwrap_err();
    assert_eq!(e.code(), SYN0405);
    assert!(
        e.message.contains(&format!("node {},", x.raw())),
        "{}",
        e.message
    );
    assert!(e.message.contains("`xor2_1`"), "{}", e.message);
}

#[test]
fn a_cell_with_variables_out_of_pin_order_gets_its_inputs_by_pin() {
    // Pins A, B, C; the function is v0 & (v1 | v2) with v0 = C, v1 = A, v2 = B.
    let bits = (0..8u64).fold(0, |t, r| t | u64::from(r & 1 == 1 && r >> 1 & 3 != 0) << r);
    let mut cell = comb("x_1", 5.0, 3, bits);
    let out = cell.pins.last_mut().unwrap();
    out.function = Some(Function::TruthTable {
        vars: vec![FnVar::Pin(2), FnVar::Pin(0), FnVar::Pin(1)],
        bits,
    });
    let libs = libset(vec![
        comb("inv_1", 3.0, 1, INV),
        comb("and2_1", 6.0, 2, AND2),
        comb("or2_1", 6.0, 2, OR2),
        cell,
    ]);
    let lib = MatchLib::new(&libs, &DontUse::none()).unwrap();
    // o = c & (a | b): pin C is the third input of the gate.
    let (ir, m) = small(|ir, m, [a, b, c]| {
        let or = ir.and(m, a.not(), b.not(), None).unwrap().not();
        vec![ir.and(m, c, or, None).unwrap()]
    });
    let cv = run(&ir, m, &lib);
    assert_eq!(names(&libs, &cv), ["x_1"]);
    let c_lit = ir
        .nodes_of(m)
        .into_iter()
        .filter(|n| ir.node_kind(*n) == sc_bit::NodeKind::Input)
        .nth(2)
        .map(|n| Lit::new(n, false))
        .unwrap();
    assert_eq!(cv.gates[0].inputs.len(), 3);
    assert_eq!(cv.gates[0].inputs[2], c_lit, "pin C is the third input");
    assert!(equivalent(&ir, m, &cv, &libs));
}

#[test]
fn a_cell_with_an_unused_signal_input_is_not_a_candidate() {
    // Pins A, B, C; the function uses A and B only: C would float.
    let mut cell = comb("and2c_1", 1.0, 2, AND2);
    cell.pins.insert(2, pin("C", PinDirection::Input, None));
    let libs = libset(vec![
        comb("inv_1", 3.0, 1, INV),
        comb("and2_1", 6.0, 2, AND2),
        cell,
    ]);
    let lib = MatchLib::new(&libs, &DontUse::none()).unwrap();
    assert_eq!(lib.estimate().and2_um2, Some(6.0));
    let (ir, m) = small(|ir, m, [a, b, _]| vec![ir.and(m, a, b, None).unwrap()]);
    let cv = run(&ir, m, &lib);
    assert_eq!(names(&libs, &cv), ["and2_1"]);
}

#[test]
fn matches_all_at_five_and_six_inputs_is_right() {
    let parity =
        |k: u32| (0..1u64 << k).fold(0u64, |t, r| t | u64::from(r.count_ones() % 2 == 1) << r);
    let and = |k: u32| 1u64 << ((1u64 << k) - 1);
    let libs = libset(vec![
        comb("inv_1", 5.0, 1, INV),
        comb("xor5_1", 9.0, 5, parity(5)),
        comb("xor6_1", 9.0, 6, parity(6)),
        comb("and5_1", 9.0, 5, and(5)),
        comb("and6_1", 9.0, 6, and(6)),
    ]);
    let lib = MatchLib::new(&libs, &DontUse::none()).unwrap();
    for (k, f, name) in [
        (5u8, parity(5), "xor5_1"),
        (6, parity(6), "xor6_1"),
        (5, and(5), "and5_1"),
        (6, and(6), "and6_1"),
    ] {
        let all = lib.matches_all(f, k);
        let mine: Vec<_> = all
            .iter()
            .filter(|m| libs.master(m.cell).name == name)
            .collect();
        assert!(!mine.is_empty(), "{name}");
        // Parity: input negations and the output negation cancel in pairs, so half of the
        // 2^(k+1) combinations are wirings.
        if name.starts_with("xor") {
            assert_eq!(mine.len(), 1usize << k, "{name}");
        }
        for m in &mine {
            let bits = match &libs.master(m.cell).pins.last().unwrap().function {
                Some(Function::TruthTable { bits, .. }) => *bits,
                _ => panic!(),
            };
            for r in 0..1usize << k {
                let z = (0..usize::from(k)).fold(0usize, |z, i| {
                    z | ((r >> m.perm[i] & 1) ^ (usize::from(m.in_neg) >> i & 1)) << i
                });
                assert_eq!(u64::from(((bits >> z & 1) == 1) ^ m.out_neg), f >> r & 1);
            }
        }
        let mut keys: Vec<_> = mine
            .iter()
            .map(|m| {
                let mut w: Vec<(u8, bool)> = (0..usize::from(k))
                    .map(|i| (m.perm[i], m.in_neg >> i & 1 == 1))
                    .collect();
                w.sort_unstable();
                (m.out_neg, w)
            })
            .collect();
        let n = keys.len();
        keys.sort();
        keys.dedup();
        assert_eq!(keys.len(), n, "no repeated wiring");
    }
}

/// #659: a node of a low ID whose second fanin reads its first fanin (`n = x & !y`,
/// `y = x & c`, `x` and `y` made after `n`, as the splices of the logic optimisation make
/// them). The cover visits the nodes fanins first whatever the IDs; a node visited before its
/// fanin found that fanin not implementable and the cover failed with `SYN0405`.
#[test]
fn a_fanin_that_reads_the_other_fanin_is_covered() {
    for variant in 0..3 {
        let (ir, m) = small(|ir, m, [a, b, c]| {
            let n = ir.and(m, a, b, None).unwrap();
            let x = ir.and(m, a, c, None).unwrap();
            let y = ir.and(m, x, c, None).unwrap();
            let (l0, l1) = match variant {
                0 => (x, y.not()),
                1 => (x.not(), y),
                _ => (x, y),
            };
            // `set_fanin` keeps the fanins sorted: the second one first leaves the leaf `a` at
            // index 0 for the next call, which replaces it.
            ir.set_fanin(n.node(), 1, l1).unwrap();
            ir.set_fanin(n.node(), 0, l0).unwrap();
            vec![n]
        });
        // One cut of at most two leaves per node: `n` has only the cut of its fanins, `y` only
        // the cut `{x, c}`.
        let lib = sky_lib();
        let cuts = enumerate_priced(&ir, m, 2, 1, lib);
        let c = cover(&ir, m, &cuts, lib).unwrap_or_else(|d| panic!("variant {variant}: {d:#?}"));
        assert!(equivalent(&ir, m, &c, sky130()), "variant {variant}");
    }
}

/// #659: cuts that were enumerated before the IR was edited read nodes that the visit order
/// of the edited IR reaches later. That is `SYN0408` with the node and the node it reads, not
/// a statement about the library.
#[test]
fn cuts_of_another_ir_are_syn0408_and_name_the_nodes() {
    let (mut ir, m) = small(|ir, m, [a, b, c]| {
        let n = ir.and(m, a, b, None).unwrap();
        let x = ir.and(m, a, c, None).unwrap();
        let y = ir.and(m, x, c, None).unwrap();
        ir.set_fanin(n.node(), 1, y).unwrap();
        ir.set_fanin(n.node(), 0, x).unwrap();
        vec![n]
    });
    let lib = sky_lib();
    // Cuts of the node 4 over `x` and `y` only.
    let cuts = enumerate_priced(&ir, m, 2, 1, lib);
    // The edit: node 4 reads the inputs again, so the visit reaches it before `x` and `y`.
    ir.set_fanin(
        sc_bit::NodeId::new(4),
        1,
        Lit::new(sc_bit::NodeId::new(2), false),
    )
    .unwrap();
    ir.set_fanin(
        sc_bit::NodeId::new(4),
        0,
        Lit::new(sc_bit::NodeId::new(1), false),
    )
    .unwrap();
    let e = cover(&ir, m, &cuts, lib).unwrap_err();
    assert_eq!(e.code(), SYN0408);
    for want in [
        "module `top`",
        "node 4 has cuts that read node",
        "visits after node 4",
    ] {
        assert!(e.message.contains(want), "{want}: {}", e.message);
    }
}

#[test]
fn two_input_andnot_and_xnor_are_covered_with_the_reference_dont_use() {
    // #659: the `dont_use` of the reference flow keeps the lpflow and probe cells out.
    let d = DontUse::new(&[
        "sky130_fd_sc_hd__lpflow_*".to_owned(),
        "sky130_fd_sc_hd__probe*".to_owned(),
    ])
    .unwrap();
    let lib = MatchLib::new(sky130(), &d).unwrap();
    let (ir, m) = small(|ir, m, [a, b, _]| {
        let xnor = ir.xor(m, a, b.not(), None).unwrap();
        vec![
            ir.and(m, a, b.not(), None).unwrap(),
            ir.and(m, a.not(), b, None).unwrap(),
            xnor,
        ]
    });
    let c = run(&ir, m, &lib);
    assert!(equivalent(&ir, m, &c, sky130()));
}

// ---- origins ----------------------------------------------------------------------------------

fn is_gate(ir: &BitIr, n: sc_bit::NodeId) -> bool {
    matches!(
        ir.node_kind(n),
        sc_bit::NodeKind::And | sc_bit::NodeKind::Xor
    )
}

/// The origin of the root of every cell, in cover order.
fn gate_origins(ir: &BitIr, c: &Cover) -> Vec<u32> {
    c.gates.iter().map(|g| g.origin(ir)).collect()
}

#[test]
fn a_cell_has_the_origin_of_the_root_of_its_cut() {
    let (mut ir, m) = small(|ir, m, [a, b, c]| {
        vec![
            ir.and(m, a, b, None).unwrap(),
            ir.xor(m, a, c, None).unwrap(),
            ir.and(m, b, c, None).unwrap(),
        ]
    });
    ir.set_module_scopes(m, 4).unwrap();
    let gates: Vec<_> = ir
        .nodes_of(m)
        .into_iter()
        .filter(|n| is_gate(&ir, *n))
        .collect();
    assert_eq!(gates.len(), 3);
    for (k, g) in gates.iter().enumerate() {
        ir.set_node_origin(*g, k as u32 + 1).unwrap();
    }
    let c = run(&ir, m, sky_lib());
    assert_eq!(c.gates.len(), 3);
    for g in &c.gates {
        assert_eq!(g.origin(&ir), ir.node_origin(g.deciding_root().node()));
    }
    let mut got = gate_origins(&ir, &c);
    got.sort_unstable();
    assert_eq!(got, [1, 2, 3]);
}

/// `((a & b) & c) & d` with the origins 3, 4 and 5 of a tree in which 3 and 4 hang on 1.
fn origin_chain() -> (BitIr, BModuleId, Vec<Lit>) {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    ir.set_module_scopes(m, 6).unwrap();
    let ins: Vec<Lit> = (0..4).map(|i| ir.add_input(m, "i", i).unwrap()).collect();
    let g1 = ir.and(m, ins[0], ins[1], None).unwrap();
    let g2 = ir.and(m, g1, ins[2], None).unwrap();
    let g3 = ir.and(m, g2, ins[3], None).unwrap();
    for (g, o) in [(g1, 3), (g2, 4), (g3, 5)] {
        ir.set_node_origin(g.node(), o).unwrap();
    }
    ir.add_output(m, "o", 0, g3).unwrap();
    (ir, m, ins)
}

#[test]
fn three_rounds_of_splice_and_cover_move_no_origin() {
    use sc_bit::ParentRows;
    use sc_bit::aiger::{JobSpec, export_job, splice_job_scoped};
    const TREE: [u32; 6] = [u32::MAX, 0, 0, 1, 1, 2];
    let (mut ir, m, ins) = origin_chain();
    let first = gate_origins(&ir, &run(&ir, m, sky_lib()));
    assert_ne!(first.len(), 0);
    for round in 0..3 {
        let out = Lit::new(
            ir.nodes_of(m)
                .into_iter()
                .rfind(|n| ir.is_alive(*n) && is_gate(&ir, *n))
                .unwrap(),
            false,
        );
        let job = JobSpec {
            module: m,
            region: None,
            inputs: ins.clone(),
            outputs: vec![out],
        };
        let (aig, _) = export_job(&ir, &job).unwrap();
        splice_job_scoped(&mut ir, &job, &aig, &ParentRows(&TREE)).unwrap();
        assert_eq!(
            gate_origins(&ir, &run(&ir, m, sky_lib())),
            first,
            "round {round}"
        );
    }
    // The cover reads the origin of the root of the cut: the output cell has the top origin.
    assert!(first.contains(&5));
}

// ---- the two phases of a node chosen together -------------------------------------------------

/// Library of the joint-phase tests: inv 3, nand3 6, nor3 5 and nothing else.
fn nand3_nor3() -> LibSet {
    libset(vec![
        comb("inv_1", 3.0, 1, INV),
        comb("nand3_1", 6.0, 3, 0x7F),
        comb("nor3_1", 5.0, 3, 0x01),
    ])
}

/// `x = a & b & c` needed as `x` and `!x`, and `!a`, `!b`, `!c` needed by other outputs.
fn and3_both_phases() -> (BitIr, BModuleId) {
    small(|ir, m, [a, b, c]| {
        let ab = ir.and(m, a, b, None).unwrap();
        let x = ir.and(m, ab, c, None).unwrap();
        vec![x, x.not(), a.not(), b.not(), c.not()]
    })
}

#[test]
fn both_phases_of_a_node_swap_to_the_direct_cell_that_reads_phases_in_use() {
    let libs = nand3_nor3();
    let lib = MatchLib::new(&libs, &DontUse::none()).unwrap();
    let (ir, m) = and3_both_phases();
    let c = run(&ir, m, &lib);
    // `!a`, `!b`, `!c` exist for their own outputs, so nor3(!a, !b, !c) is `x` for 5 and the
    // inverter of it gives `!x` for 3: 5 + 3 + 9 = 17. The pair nand3 for `!x` and an inverter
    // for `x` costs 6 + 3 + 9 = 18; the two cells together 5 + 6 + 9 = 20.
    let mut got = names(&libs, &c);
    got.sort();
    assert_eq!(got, ["inv_1", "inv_1", "inv_1", "inv_1", "nor3_1"]);
    assert_eq!(c.area, 17.0);
    let nor = c
        .gates
        .iter()
        .find(|g| libs.master(g.cell).name == "nor3_1")
        .unwrap();
    let inv = c.gates.iter().find(|g| g.inputs == [nor.root]).unwrap();
    assert_eq!(inv.root, nor.root.not());
    assert!(equivalent(&ir, m, &c, &libs));
}

/// As [`nand3_nor3`], with the nor3 cheaper than the nand3 by 5e-10 um2, half the tie tolerance.
fn nand3_nor3_near_tie() -> LibSet {
    libset(vec![
        comb("inv_1", 3.0, 1, INV),
        comb("nand3_1", 5.0, 3, 0x7F),
        comb("nor3_1", 5.0 - 5e-10, 3, 0x01),
    ])
}

#[test]
fn a_swap_that_saves_less_than_the_tie_tolerance_is_not_taken() {
    let libs = nand3_nor3_near_tie();
    let lib = MatchLib::new(&libs, &DontUse::none()).unwrap();
    let (ir, m) = and3_both_phases();
    let c = run(&ir, m, &lib);
    let mut got = names(&libs, &c);
    got.sort();
    // The nor3 route (nor3 for `x`, an inverter for `!x`) is cheaper than the nand3 route by
    // 5e-10 um2, below the tolerance 1e-9: the cover keeps the nand3 route and its area is
    // exactly 5 + 4 * 3.
    assert_eq!(got, ["inv_1", "inv_1", "inv_1", "inv_1", "nand3_1"]);
    assert_eq!(c.area, 17.0);
    assert!(equivalent(&ir, m, &c, &libs));
}
