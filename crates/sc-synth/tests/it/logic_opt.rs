//! The logic optimisation: the jobs of a module, the `abc` exchange, and the pass with the fake
//! worker `sc-fake-abc` (CI never runs ABC). The modes of the fake are listed in its source.

#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    clippy::similar_names,
    reason = "tests; a, b, c are signals"
)]

use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Duration;

use sc_api::diag::{Diagnostic, Severity};
use sc_bit::aiger::export_job;
use sc_bit::{BModuleId, BitIr, DffSpec, Lit, NodeKind};
use sc_check::{CheckOpts, check_comb, comb_cut, id_key, pair};
use sc_core::id::DpRegionId;
use sc_db::{LibSet, LoadedLib};
use sc_kernel::{Job, determinism_check, run_at};
use sc_libbuild::{LibInputs, SourceFile, build};
use sc_sat::{BatSolver, Budget};
use sc_synth::logic_opt::abc::{AbcExchange, AbcInput, RECIPE_A, sat_sweep, script_of};
use sc_synth::logic_opt::{
    AnswerCheck, CheckStats, Claim, Context, JobStatus, LogicOptOpts, OptReport, ResultCache,
    census, job_name, job_parts, jobs, logic_opt, part_name,
};
use sc_synth::{DontUse, MatchLib};
use sc_worker::{Budgets, Exchange, Limits, Response, WorkerEnv, Workers};

const FAKE: &str = env!("CARGO_BIN_EXE_sc-fake-abc");

// ---- the library and the worker rig -----------------------------------------------------------

fn file(path: &Path) -> SourceFile {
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
            library: std::sync::Arc::new(built.library),
        };
        LibSet::from_libraries("tt", vec![lib]).unwrap()
    })
}

pub(crate) fn match_lib() -> &'static MatchLib {
    static M: OnceLock<MatchLib> = OnceLock::new();
    M.get_or_init(|| MatchLib::new(sky130(), &DontUse::none()).unwrap())
}

/// A copy of the fake worker in a folder of its own, with the mode file next to it, and the
/// manifest that pins the copy.
pub(crate) struct Rig {
    folder: tempfile::TempDir,
    workers: Workers,
    scratch: PathBuf,
    job: Job,
}

impl Rig {
    pub(crate) fn new(mode: &str) -> Rig {
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("abc");
        std::fs::copy(FAKE, &bin).unwrap();
        std::fs::write(dir.path().join("abc.mode"), mode).unwrap();
        let digest = blake3::hash(&std::fs::read(&bin).unwrap())
            .to_hex()
            .to_string();
        let manifest = dir.path().join("workers.json");
        std::fs::write(
            &manifest,
            serde_json::json!({
                "format": 1,
                "workers": {"abc": {"path": bin.display().to_string(), "version": "fake", "blake3": digest}}
            })
            .to_string(),
        )
        .unwrap();
        let scratch = dir.path().join("scratch");
        std::fs::create_dir(&scratch).unwrap();
        Rig {
            workers: Workers::from_manifest(&manifest).unwrap(),
            folder: dir,
            scratch,
            job: Job::default(),
        }
    }

    /// The folder of the worker, where its mode file is.
    pub(crate) fn dir(&self) -> &Path {
        self.folder.path()
    }

    pub(crate) fn env(&self) -> WorkerEnv<'_> {
        WorkerEnv {
            workers: &self.workers,
            job: &self.job,
            scratch: &self.scratch,
            limits: Limits {
                hang_guard: Duration::from_secs(120),
            },
        }
    }

    /// The scratch folder holds no job directory: every job succeeded or none was started.
    pub(crate) fn scratch_is_empty(&self) -> bool {
        std::fs::read_dir(&self.scratch).unwrap().next().is_none()
    }
}

pub(crate) fn opts() -> LogicOptOpts {
    LogicOptOpts {
        recipes: 1,
        accept_gain: 0.001,
        region_cuts: true,
        keep_mux: true,
        check: AnswerCheck::Prove,
        sim_words: 4,
        conflicts: 1000,
        seed: 7,
        reuse: true,
        engine: sc_synth::Engine::Worker,
    }
}

/// Runs the `hard` fake worker on the one job of module `m`. The worker gets the canonical form
/// of the job, so the file `abc.perm` tells it the order of the job's inputs and outputs in it.
fn run_hard(ir: &mut BitIr, m: BModuleId, o: &LogicOptOpts) -> Result<OptReport, Vec<Diagnostic>> {
    let rig = Rig::new("hard");
    let spec = &jobs(ir, m, true)[0];
    let canon = sc_synth::logic_opt::cache::canonical(&export_job(ir, spec).unwrap().0);
    let line = |p: &[u32]| p.iter().map(u32::to_string).collect::<Vec<_>>().join(" ");
    std::fs::write(
        rig.dir().join("abc.perm"),
        format!("{}\n{}\n", line(&canon.in_perm), line(&canon.out_perm)),
    )
    .unwrap();
    logic_opt(ir, &rig.env(), match_lib(), o)
}

fn run(mode: &str, ir: &mut BitIr, o: &LogicOptOpts) -> Result<OptReport, Vec<Diagnostic>> {
    let rig = Rig::new(mode);
    logic_opt(ir, &rig.env(), match_lib(), o)
}

// ---- circuits ---------------------------------------------------------------------------------

struct Sample {
    ir: BitIr,
    m: BModuleId,
    /// `a b c d` and the nodes `g1 g2 g3 q g4`.
    n: Vec<Lit>,
}

/// Region 0 holds `g1 = a & b` and `g2 = g1 ^ c`. The rest holds `g3 = g2 & d`, a flop `q`
/// with data `g3`, and `g4 = q & a`. The outputs are `o0 = g4` and `o1 = g2`.
fn sample() -> Sample {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let a = ir.add_input(m, "a", 0).unwrap();
    let b = ir.add_input(m, "b", 0).unwrap();
    let c = ir.add_input(m, "c", 0).unwrap();
    let d = ir.add_input(m, "d", 0).unwrap();
    let clk = ir.add_input(m, "clk", 0).unwrap();
    let r0 = Some(DpRegionId::new(0));
    let g1 = ir.and(m, a, b, r0).unwrap();
    let g2 = ir.xor(m, g1, c, r0).unwrap();
    let g3 = ir.and(m, g2, d, None).unwrap();
    let spec = DffSpec {
        clk,
        d: g3,
        en: None,
        async_ctrl: None,
        sync_ctrl: None,
    };
    let (_, q) = ir.dff(m, spec, "q", None).unwrap();
    let g4 = ir.and(m, q, a, None).unwrap();
    ir.add_output(m, "o0", 0, g4).unwrap();
    ir.add_output(m, "o1", 0, g2).unwrap();
    Sample {
        ir,
        m,
        n: vec![a, b, c, d, g1, g2, g3, q, g4],
    }
}

/// Two copies of `(a & b) & c`, each built on its own, in the region `r`.
fn doubled(ir: &mut BitIr, m: BModuleId, ins: [Lit; 3], r: Option<DpRegionId>) -> [Lit; 2] {
    let [a, b, c] = ins;
    let x1 = ir.and(m, a, b, r).unwrap();
    let x2 = ir.and(m, a, b, r).unwrap();
    let y1 = ir.and(m, x1, c, r).unwrap();
    let y2 = ir.and(m, x2, c, r).unwrap();
    [y1, y2]
}

/// One module without regions: `o0` and `o1` are the same function built twice.
fn duplicated() -> (BitIr, BModuleId) {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let a = ir.add_input(m, "a", 0).unwrap();
    let b = ir.add_input(m, "b", 0).unwrap();
    let c = ir.add_input(m, "c", 0).unwrap();
    let [y1, y2] = doubled(&mut ir, m, [a, b, c], None);
    ir.add_output(m, "o0", 0, y1).unwrap();
    ir.add_output(m, "o1", 0, y2).unwrap();
    (ir, m)
}

/// A region `r0` of duplicated logic that feeds duplicated logic outside it, so two jobs
/// exist and the later one reads the output of the earlier one.
fn two_stage() -> (BitIr, BModuleId) {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let a = ir.add_input(m, "a", 0).unwrap();
    let b = ir.add_input(m, "b", 0).unwrap();
    let c = ir.add_input(m, "c", 0).unwrap();
    let d = ir.add_input(m, "d", 0).unwrap();
    let [z1, z2] = doubled(&mut ir, m, [a, b, c], Some(DpRegionId::new(0)));
    let [w1, w2] = doubled(&mut ir, m, [z1, z2, d], None);
    ir.add_output(m, "o0", 0, w1).unwrap();
    ir.add_output(m, "o1", 0, w2).unwrap();
    (ir, m)
}

/// An `n` by `n` array multiplier of the inputs `a` and `b` of ripple adders, in AND and XOR
/// nodes of positive literals only, so that the node of each product bit is the product bit.
/// Returns the product bits, least significant first.
fn multiplier(ir: &mut BitIr, m: BModuleId, n: u32) -> Vec<Lit> {
    let a: Vec<Lit> = (0..n).map(|k| ir.add_input(m, "a", k).unwrap()).collect();
    let b: Vec<Lit> = (0..n).map(|k| ir.add_input(m, "b", k).unwrap()).collect();
    let product = product(ir, m, &a, &b);
    for (k, &p) in product.iter().enumerate() {
        ir.add_output(m, "p", u32::try_from(k).unwrap(), p).unwrap();
    }
    product
}

/// The product bits of the array multiplier of `a` and `b`, least significant first.
fn product(ir: &mut BitIr, m: BModuleId, a: &[Lit], b: &[Lit]) -> Vec<Lit> {
    let n = a.len();
    let row = |ir: &mut BitIr, i: usize| -> Vec<Lit> {
        a.iter()
            .map(|&x| ir.and(m, x, b[i], None).unwrap())
            .collect()
    };
    let mut product = Vec::new();
    let mut cur = row(ir, 0);
    for i in 1..n {
        product.push(cur[0]);
        let pp = row(ir, i);
        let rest = cur[1..].to_vec();
        let mut next = Vec::new();
        let mut carry: Option<Lit> = None;
        for (k, &bit) in pp.iter().enumerate() {
            let x = rest.get(k).copied();
            let (sum, cout) = adder(ir, m, bit, x, carry);
            next.push(sum);
            carry = cout;
        }
        next.extend(carry);
        cur = next;
    }
    product.extend(cur);
    product
}

/// A full adder of up to three bits; a missing bit is left out. Returns the sum and the carry.
fn adder(
    ir: &mut BitIr,
    m: BModuleId,
    a: Lit,
    b: Option<Lit>,
    c: Option<Lit>,
) -> (Lit, Option<Lit>) {
    match (b, c) {
        (None, None) => (a, None),
        (Some(b), None) | (None, Some(b)) => {
            let s = ir.xor(m, a, b, None).unwrap();
            let k = ir.and(m, a, b, None).unwrap();
            (s, Some(k))
        }
        (Some(b), Some(c)) => {
            let s1 = ir.xor(m, a, b, None).unwrap();
            let s = ir.xor(m, s1, c, None).unwrap();
            let g = ir.and(m, a, b, None).unwrap();
            let t = ir.and(m, c, s1, None).unwrap();
            let k = ir.xor(m, g, t, None).unwrap();
            (s, Some(k))
        }
    }
}

fn multiplier_ir(n: u32) -> (BitIr, BModuleId, Vec<Lit>) {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let product = multiplier(&mut ir, m, n);
    (ir, m, product)
}

/// Whether module `m` of `x` and of `y` are equal at their cut points, by `id_key`.
pub(crate) fn equal(x: &BitIr, y: &BitIr, m: BModuleId) -> bool {
    let key_x = id_key(x);
    let key_y = id_key(y);
    let pairs = pair(&comb_cut(x, m), &comb_cut(y, m), &key_x, &key_y).unwrap();
    let opts = CheckOpts {
        sim_words: 4,
        budget: Budget::UNLIMITED,
        escalation: 0,
        members: 1,
        local: false,
        seed: 1,
    };
    check_comb(
        (x, m),
        (y, m),
        &pairs,
        &opts,
        &mut BatSolver::new(),
        &Job::default(),
    )
    .unwrap()
    .all_equal()
}

pub(crate) fn gates(ir: &BitIr, m: BModuleId) -> usize {
    ir.nodes_of(m)
        .into_iter()
        .filter(|&n| matches!(ir.node_kind(n), NodeKind::And | NodeKind::Xor))
        .count()
}

fn nodes(v: &[Lit]) -> Vec<u32> {
    v.iter().map(|l| l.node().raw()).collect()
}

// ---- jobs -------------------------------------------------------------------------------------

#[test]
fn jobs_cut_at_regions_and_seq() {
    let s = sample();
    let [a, b, c, d, _g1, g2, g3, q, g4] = s.n[..] else {
        unreachable!()
    };
    let j = jobs(&s.ir, s.m, true);
    assert_eq!(j.len(), 2);
    // The job outside the region reads the output of the region, so it goes first.
    assert_eq!(j[0].region, None);
    assert_eq!(nodes(&j[0].inputs), nodes(&[a, d, g2, q]));
    assert_eq!(nodes(&j[0].outputs), nodes(&[g3, g4]));
    assert_eq!(j[1].region, Some(DpRegionId::new(0)));
    assert_eq!(nodes(&j[1].inputs), nodes(&[a, b, c]));
    assert_eq!(nodes(&j[1].outputs), nodes(&[g2]));
    assert_eq!(job_name(&s.ir, &j[0]), "top/rest");
    assert_eq!(job_name(&s.ir, &j[1]), "top/dp0");
    // Every job exports: the flop is a source for one job and a sink for the other.
    for spec in &j {
        export_job(&s.ir, spec).unwrap();
    }
}

#[test]
fn region_cuts_off_merges_jobs() {
    let s = sample();
    let [a, b, c, d, _g1, g2, g3, q, g4] = s.n[..] else {
        unreachable!()
    };
    let j = jobs(&s.ir, s.m, false);
    assert_eq!(j.len(), 1);
    assert_eq!(j[0].region, None);
    assert_eq!(nodes(&j[0].inputs), nodes(&[a, b, c, d, q]));
    // `g2` still drives the port `o1`, so it is an output of the one job.
    assert_eq!(nodes(&j[0].outputs), nodes(&[g2, g3, g4]));
}

#[test]
fn regions_that_read_each_other_are_one_job() {
    // r0 -> rest -> r0: the region is entered, left and entered again.
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let a = ir.add_input(m, "a", 0).unwrap();
    let b = ir.add_input(m, "b", 0).unwrap();
    let r0 = Some(DpRegionId::new(0));
    let x = ir.and(m, a, b, r0).unwrap();
    let y = ir.xor(m, x, a, None).unwrap();
    let z = ir.and(m, y, b, r0).unwrap();
    ir.add_output(m, "o", 0, z).unwrap();
    let j = jobs(&ir, m, true);
    assert_eq!(j.len(), 1);
    assert_eq!(j[0].region, None);
    assert_eq!(nodes(&j[0].outputs), nodes(&[z]));
    assert_eq!(nodes(&j[0].inputs), nodes(&[a, b]));
}

#[test]
fn a_module_without_logic_has_no_job() {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let a = ir.add_input(m, "a", 0).unwrap();
    ir.add_output(m, "o", 0, a.not()).unwrap();
    assert_eq!(jobs(&ir, m, true).len(), 0);
}

// ---- components and parts ---------------------------------------------------------------------

/// `k` cones of two gates each, `(a_i & b_i) & c_i`, on inputs of their own. Returns the root of
/// each cone.
fn cones(k: u32) -> (BitIr, BModuleId, Vec<Lit>) {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let mut roots = Vec::new();
    for i in 0..k {
        let a = ir.add_input(m, "a", i).unwrap();
        let b = ir.add_input(m, "b", i).unwrap();
        let c = ir.add_input(m, "c", i).unwrap();
        let x = ir.and(m, a, b, None).unwrap();
        let y = ir.and(m, x, c, None).unwrap();
        ir.add_output(m, "o", i, y).unwrap();
        roots.push(y);
    }
    (ir, m, roots)
}

#[test]
fn disjoint_cones_are_split_into_parts() {
    let (ir, m, roots) = cones(6);
    // Target 2: one cone for each part.
    let p = job_parts(&ir, m, true, 2);
    assert_eq!(p.len(), 6);
    for (i, part) in p.iter().enumerate() {
        assert_eq!(part.part, Some(u32::try_from(i).unwrap()));
        assert_eq!(part.gates, 2);
        assert_eq!(nodes(&part.spec.outputs), nodes(&roots[i..=i]));
        assert_eq!(part.spec.inputs.len(), 3);
        export_job(&ir, &part.spec).unwrap();
    }
    assert_eq!(part_name(&ir, &p[3]), "top/rest.g3");
    // Within the target the job is one part and keeps its name.
    let one = job_parts(&ir, m, true, 12);
    assert_eq!(one.len(), 1);
    assert_eq!(one[0].part, None);
    assert_eq!(part_name(&ir, &one[0]), "top/rest");
    assert_eq!(jobs(&ir, m, true).len(), 1);
}

#[test]
fn cones_that_share_a_gate_stay_together() {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let [a, b, c, d, e, f] = [0, 1, 2, 3, 4, 5].map(|i| ir.add_input(m, "i", i).unwrap());
    let x = ir.and(m, a, b, None).unwrap();
    let y1 = ir.and(m, x, c, None).unwrap();
    let y2 = ir.and(m, x, d, None).unwrap();
    let z = ir.and(m, e, f, None).unwrap();
    for (i, l) in [y1, y2, z].into_iter().enumerate() {
        ir.add_output(m, "o", u32::try_from(i).unwrap(), l).unwrap();
    }
    let p = job_parts(&ir, m, true, 3);
    assert_eq!(p.len(), 2);
    assert_eq!(nodes(&p[0].spec.outputs), nodes(&[y1, y2]));
    assert_eq!(p[0].gates, 3);
    assert_eq!(nodes(&p[1].spec.outputs), nodes(&[z]));
    assert_eq!(p[1].gates, 1);
}

#[test]
fn small_components_are_packed_to_the_target() {
    let (ir, m, roots) = cones(6);
    let p = job_parts(&ir, m, true, 4);
    assert_eq!(p.len(), 3);
    for (i, part) in p.iter().enumerate() {
        assert_eq!(part.gates, 4);
        assert_eq!(nodes(&part.spec.outputs), nodes(&roots[2 * i..2 * i + 2]));
        export_job(&ir, &part.spec).unwrap();
    }
    // A component above the target is a part of its own.
    assert_eq!(job_parts(&ir, m, true, 1).len(), 6);
}

#[test]
fn parts_are_packed_largest_first_in_a_fixed_order() {
    // Cones of 3, 1, 6 and 5 gates, target 10: best fit puts the 3 into the part with the least
    // room that holds it ([6, 3, 1]), where worst fit would put it with the 5.
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let mut roots = Vec::new();
    for (i, n) in [3u32, 1, 6, 5].into_iter().enumerate() {
        let i = u32::try_from(i).unwrap();
        let mut x = ir.add_input(m, "s", i * 10).unwrap();
        for k in 1..=n {
            let y = ir.add_input(m, "s", i * 10 + k).unwrap();
            x = ir.and(m, x, y, None).unwrap();
        }
        ir.add_output(m, "o", i, x).unwrap();
        roots.push(x);
    }
    let p = job_parts(&ir, m, true, 10);
    let got: Vec<(Vec<u32>, usize)> = p
        .iter()
        .map(|q| (nodes(&q.spec.outputs), q.gates))
        .collect();
    assert_eq!(
        got,
        [
            (nodes(&[roots[0], roots[1], roots[2]]), 10),
            (nodes(&[roots[3]]), 5)
        ]
    );
    assert_eq!(job_parts(&ir.clone(), m, true, 10), p);
}

/// `k` outputs, each `(T & T') & shared` where `T` and `T'` are equal balanced trees of `n`
/// gates over inputs of their own (so ABC removes `T'`) and `shared` is one input that all
/// outputs read.
fn doubled_trees(k: u32, n: u32) -> (BitIr, BModuleId) {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let shared = ir.add_input(m, "shared", 0).unwrap();
    for i in 0..k {
        let leaves: Vec<Lit> = (0..=n)
            .map(|j| ir.add_input(m, "s", i * (n + 1) + j).unwrap())
            .collect();
        let tree = |ir: &mut BitIr| {
            let mut level = leaves.clone();
            while level.len() > 1 {
                level = level
                    .chunks(2)
                    .map(|c| match c {
                        [x, y] => ir.and(m, *x, *y, None).unwrap(),
                        [x] => *x,
                        _ => unreachable!(),
                    })
                    .collect();
            }
            level[0]
        };
        let t1 = tree(&mut ir);
        let t2 = tree(&mut ir);
        let both = ir.and(m, t1, t2, None).unwrap();
        let root = ir.and(m, both, shared, None).unwrap();
        ir.add_output(m, "o", i, root).unwrap();
    }
    (ir, m)
}

#[test]
fn a_big_job_runs_as_parts_with_stable_names() {
    // Two outputs of 6,500 + 6,500 + 2 gates: together above the target, so two parts. They
    // share the input `shared`; ABC removes the second tree of each, so both are spliced.
    let (ir0, m) = doubled_trees(2, 6_500);
    let rig = Rig::new("strash");
    let snap = determinism_check(|| {
        let mut ir = ir0.clone();
        let r = logic_opt(&mut ir, &rig.env(), match_lib(), &opts()).unwrap();
        let names = r.jobs.iter().map(|j| j.name.clone()).collect();
        let status = format!(
            "{:?} removed {}",
            r.jobs.iter().map(|j| j.status).collect::<Vec<_>>(),
            r.splice.removed
        );
        Snap(ir, names, status)
    });
    assert_eq!(snap.1, ["top/rest.g0", "top/rest.g1"]);
    assert!(
        snap.2.starts_with("[Accepted, Accepted] removed "),
        "{}",
        snap.2
    );
    assert!(!snap.2.ends_with("removed 0"), "{}", snap.2);
    assert!(gates(&snap.0, m) < gates(&ir0, m) / 2 + 10);
    assert!(equal(&ir0, &snap.0, m));
}

// ---- the exchange and the estimate ------------------------------------------------------------

#[test]
fn request_has_the_command_line_of_the_pinned_package() {
    let ex = AbcExchange::recipe_a();
    let r = ex
        .request(&AbcInput { aig: vec![1, 2, 3] }, Budgets { conflicts: 0 })
        .unwrap();
    assert_eq!(ex.worker(), "abc");
    assert_eq!(
        r.args,
        [
            "-q".to_owned(),
            format!("read_aiger in.aig; {RECIPE_A}; write_aiger out.aig")
        ]
    );
    assert_eq!(r.files, [("in.aig".to_owned(), vec![1, 2, 3])]);
    assert_eq!(r.outputs, ["out.aig".to_owned()]);
    assert!(RECIPE_A.starts_with("strash; balance; rewrite; refactor;"));
    assert!(RECIPE_A.ends_with("balance; resub -K 6 -N 2"));
    assert!(!RECIPE_A.contains("fraig") && !RECIPE_A.contains("dc2"));
}

#[test]
fn recipe_two_runs_the_sweeping_script_after_the_current_script_in_one_script() {
    // The sweep is bounded by the conflicts of our own check (`logic_opt.conflicts`).
    assert_eq!(sat_sweep(3000), "&get -n; &fraig -x -C 3000; &dc2; &put");
    assert_eq!(sat_sweep(0), "&get -n; &fraig -x -C 1; &dc2; &put");
    assert_eq!(script_of(0, 3000), None);
    assert_eq!(script_of(1, 3000).as_deref(), Some(RECIPE_A));
    assert_eq!(
        script_of(2, 3000).unwrap(),
        format!("{RECIPE_A}; write_aiger first.aig; &get -n; &fraig -x -C 3000; &dc2; &put")
    );
    assert_eq!(
        script_of(2, 77).unwrap(),
        format!("{RECIPE_A}; write_aiger first.aig; &get -n; &fraig -x -C 77; &dc2; &put")
    );
    assert_eq!(script_of(3, 3000), None);
    let ex = AbcExchange::of_recipes(2, 3000).unwrap();
    let r = ex
        .request(&AbcInput { aig: vec![1] }, Budgets { conflicts: 0 })
        .unwrap();
    // The gia commands sit between the classic network of the current script and the write.
    assert_eq!(
        r.args[1],
        format!(
            "read_aiger in.aig; {RECIPE_A}; write_aiger first.aig; {}; write_aiger out.aig",
            sat_sweep(3000)
        )
    );
    // The result of the current script alone is a second output, read only for recipe 2.
    assert_eq!(r.outputs, ["out.aig".to_owned()]);
    assert_eq!(r.optional_outputs, ["first.aig".to_owned()]);
}

#[test]
fn a_failed_exit_is_syn0201_with_the_output_of_the_worker() {
    let ex = AbcExchange::recipe_a();
    let resp = Response {
        exit: 1,
        stdout: b"Error: unknown command".to_vec(),
        ..Response::default()
    };
    let d = ex.response(&AbcInput { aig: vec![] }, resp).unwrap_err();
    assert_eq!(d.code().as_str(), "SYN0201");
    assert!(d.message.contains("code 1"), "{}", d.message);
    assert!(d.message.contains("unknown command"), "{}", d.message);
}

#[test]
fn census_counts_an_xor_as_one_gate() {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let a = ir.add_input(m, "a", 0).unwrap();
    let b = ir.add_input(m, "b", 0).unwrap();
    let c = ir.add_input(m, "c", 0).unwrap();
    let x = ir.xor(m, a, b, None).unwrap();
    let y = ir.and(m, x, c, None).unwrap();
    ir.add_output(m, "o", 0, y).unwrap();
    let spec = &jobs(&ir, m, true)[0];
    let (aig, _) = export_job(&ir, spec).unwrap();
    assert_eq!(aig.ands.len(), 4);
    let c = census(&aig);
    assert_eq!((c.ands, c.xors), (1, 1));
}

#[test]
fn census_keeps_a_shared_child_as_an_and() {
    // One child of the shape, `a & !b`, is also an output, so it stays an AND: one XOR and one
    // AND, the other child goes with the XOR.
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let a = ir.add_input(m, "a", 0).unwrap();
    let b = ir.add_input(m, "b", 0).unwrap();
    let p = ir.and(m, a, b.not(), None).unwrap();
    let q = ir.and(m, a.not(), b, None).unwrap();
    let x = ir.and(m, p.not(), q.not(), None).unwrap();
    ir.add_output(m, "x", 0, x).unwrap();
    ir.add_output(m, "p", 0, p).unwrap();
    let spec = &jobs(&ir, m, true)[0];
    let (aig, _) = export_job(&ir, spec).unwrap();
    let c = census(&aig);
    assert_eq!((c.ands, c.xors), (1, 1));
}

#[test]
fn a_library_without_xor_cannot_price_a_job() {
    let d = DontUse::new(&["*xor*".to_owned(), "*xnor*".to_owned()]).unwrap();
    let lib = MatchLib::new(sky130(), &d).unwrap();
    let (mut ir, _) = duplicated();
    let rig = Rig::new("");
    let e = logic_opt(&mut ir, &rig.env(), &lib, &opts()).unwrap_err();
    assert_eq!(e.len(), 1);
    assert_eq!(e[0].code().as_str(), "SYN0301");
    assert!(e[0].message.contains("XOR"), "{}", e[0].message);
    assert!(rig.scratch_is_empty());
}

// ---- the pass ---------------------------------------------------------------------------------

#[test]
fn identity_job_is_syn0202() {
    let s = sample();
    let before = s.ir.clone();
    let mut ir = s.ir;
    let r = run("", &mut ir, &opts()).unwrap();
    assert!(ir.content_eq(&before));
    assert_eq!(r.jobs.len(), 2);
    assert_eq!(r.count(JobStatus::BelowGain), 2);
    let codes: Vec<&str> = r.diags.iter().map(|d| d.code().as_str()).collect();
    assert_eq!(codes, ["SYN0202", "SYN0202"]);
    assert_eq!(r.diags[0].severity(), Severity::Note);
    assert!(
        r.diags[0].message.contains("`top/rest`"),
        "{}",
        r.diags[0].message
    );
    assert!(
        r.diags[1].message.contains("`top/dp0`"),
        "{}",
        r.diags[1].message
    );
    assert!(
        r.diags[0].message.contains("gain of 0.0000"),
        "{}",
        r.diags[0].message
    );
    assert_eq!(r.area_before, r.area_after);
    assert_eq!(r.splice, sc_bit::aiger::SpliceStats::default());
}

#[test]
fn a_smaller_equal_answer_is_spliced() {
    let (ir0, m) = duplicated();
    let mut ir = ir0.clone();
    assert_eq!(gates(&ir, m), 4);
    let r = run("strash", &mut ir, &opts()).unwrap();
    assert!(r.diags.is_empty(), "{:?}", r.diags);
    assert_eq!(r.count(JobStatus::Accepted), 1);
    assert_eq!(gates(&ir, m), 2);
    assert_eq!(r.before.ands, 4);
    assert_eq!(r.after.ands, 2);
    assert!(r.area_after < r.area_before);
    assert_eq!(r.splice.removed, 4);
    assert_eq!(r.splice.added, 2);
    assert!(equal(&ir0, &ir, m));
    assert!(sc_bit::verify(&ir, &sc_db::DpRegionTable::default()).is_ok());
}

#[test]
fn a_gain_below_the_threshold_keeps_the_logic() {
    let (ir0, _) = duplicated();
    let mut ir = ir0.clone();
    let o = LogicOptOpts {
        accept_gain: 0.9,
        ..opts()
    };
    let r = run("strash", &mut ir, &o).unwrap();
    assert!(ir.content_eq(&ir0));
    assert_eq!(r.count(JobStatus::BelowGain), 1);
    assert_eq!(r.diags[0].code().as_str(), "SYN0202");
    assert!(
        r.diags[0].message.contains("gain of 0.5000"),
        "{}",
        r.diags[0].message
    );
    assert!(
        r.diags[0].message.contains("threshold 0.9000"),
        "{}",
        r.diags[0].message
    );
}

#[test]
fn jobs_that_read_each_other_are_spliced_in_order() {
    let (ir0, m) = two_stage();
    let mut ir = ir0.clone();
    assert_eq!(jobs(&ir, m, true).len(), 2);
    let r = run("strash", &mut ir, &opts()).unwrap();
    assert!(r.diags.is_empty(), "{:?}", r.diags);
    assert_eq!(r.count(JobStatus::Accepted), 2);
    // Both stages lose their duplicate: 8 gates become 4.
    assert_eq!(gates(&ir, m), 4);
    assert!(equal(&ir0, &ir, m));
}

#[test]
fn a_diamond_of_regions_is_spliced_in_order() {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let a = ir.add_input(m, "a", 0).unwrap();
    let b = ir.add_input(m, "b", 0).unwrap();
    let c = ir.add_input(m, "c", 0).unwrap();
    let d = ir.add_input(m, "d", 0).unwrap();
    let r = |k| Some(DpRegionId::new(k));
    let [z1, z2] = doubled(&mut ir, m, [a, b, c], r(0));
    let [p1, _] = doubled(&mut ir, m, [z1, z2, d], r(1));
    let [q1, _] = doubled(&mut ir, m, [z1, z2, c], r(2));
    let [w1, w2] = doubled(&mut ir, m, [p1, q1, d], r(3));
    ir.add_output(m, "o0", 0, w1).unwrap();
    ir.add_output(m, "o1", 0, w2).unwrap();
    let ir0 = ir.clone();
    assert_eq!(jobs(&ir, m, true).len(), 4);
    let rep = run("strash", &mut ir, &opts()).unwrap();
    assert!(rep.count(JobStatus::Accepted) >= 2, "{:?}", rep.diags);
    assert!(rep.jobs.iter().all(|j| j.status != JobStatus::Refused));
    assert!(gates(&ir, m) < gates(&ir0, m));
    assert!(equal(&ir0, &ir, m));
}

#[test]
fn a_loop_job_and_a_region_below_it_are_spliced() {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let a = ir.add_input(m, "a", 0).unwrap();
    let b = ir.add_input(m, "b", 0).unwrap();
    let c = ir.add_input(m, "c", 0).unwrap();
    let r0 = Some(DpRegionId::new(0));
    // Region 0, the rest, region 0 again: one job. Built twice, so strash has work.
    let mut z = Vec::new();
    for _ in 0..2 {
        let x = ir.and(m, a, b, r0).unwrap();
        let y = ir.xor(m, x, a, None).unwrap();
        z.push(ir.and(m, y, b, r0).unwrap());
    }
    let [w1, w2] = doubled(&mut ir, m, [z[0], z[1], c], Some(DpRegionId::new(1)));
    ir.add_output(m, "o0", 0, w1).unwrap();
    ir.add_output(m, "o1", 0, w2).unwrap();
    let ir0 = ir.clone();
    assert_eq!(jobs(&ir, m, true).len(), 2);
    let rep = run("strash", &mut ir, &opts()).unwrap();
    assert_eq!(rep.count(JobStatus::Accepted), 2, "{:?}", rep.diags);
    assert!(gates(&ir, m) < gates(&ir0, m));
    assert!(equal(&ir0, &ir, m));
}

#[test]
fn every_job_of_a_random_module_exports_and_splices_in_order() {
    // A small generator with a fixed seed: gates over earlier nodes, random region tags and
    // polarities, random outputs. Each job is exported on the original and spliced back as
    // exported, in job order, on a copy; the copy must equal the original.
    let mut state = 0x9E37_79B9_7F4A_7C15_u64;
    let mut next = move |n: u64| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state % n
    };
    for round in 0..200 {
        let mut ir = BitIr::new();
        let m = ir.add_module("top");
        let mut lits: Vec<Lit> = (0..4).map(|k| ir.add_input(m, "i", k).unwrap()).collect();
        for _ in 0..(5 + next(40)) {
            let pick = |next: &mut dyn FnMut(u64) -> u64, lits: &[Lit]| {
                let l = lits[usize::try_from(next(lits.len() as u64)).unwrap()];
                if next(2) == 1 { l.not() } else { l }
            };
            let (x, y) = (pick(&mut next, &lits), pick(&mut next, &lits));
            let region = match next(4) {
                0 => None,
                k => Some(DpRegionId::new(u32::try_from(k).unwrap())),
            };
            let g = if next(3) == 0 {
                ir.xor(m, x, y, region)
            } else {
                ir.and(m, x, y, region)
            };
            lits.push(g.unwrap());
        }
        for k in 0..3 {
            let l = lits[lits.len() - 1 - usize::try_from(next(6)).unwrap().min(lits.len() - 1)];
            ir.add_output(m, "o", k, l).unwrap();
        }
        for cuts in [true, false] {
            let list = jobs(&ir, m, cuts);
            let mut work = ir.clone();
            let exported: Vec<_> = list
                .iter()
                .map(|s| {
                    export_job(&ir, s)
                        .unwrap_or_else(|e| panic!("round {round}: {e:?}"))
                        .0
                })
                .collect();
            for (s, aig) in list.iter().zip(&exported) {
                sc_bit::aiger::splice_job(&mut work, s, aig)
                    .unwrap_or_else(|e| panic!("round {round} cuts {cuts}: {}", e.message));
            }
            assert!(equal(&ir, &work, m), "round {round} cuts {cuts}");
        }
    }
}

#[test]
fn recipes_zero_runs_nothing() {
    let (ir0, _) = duplicated();
    let mut ir = ir0.clone();
    let rig = Rig::new("strash");
    let o = LogicOptOpts {
        recipes: 0,
        ..opts()
    };
    let r = logic_opt(&mut ir, &rig.env(), match_lib(), &o).unwrap();
    assert_eq!(r.jobs.len(), 0);
    assert!(ir.content_eq(&ir0));
    assert!(rig.scratch_is_empty());
}

#[test]
fn recipes_two_runs_the_pass_and_splices() {
    let (ir0, m) = duplicated();
    let mut ir = ir0.clone();
    let o = LogicOptOpts {
        recipes: 2,
        ..opts()
    };
    // The `sweep` mode of the fake worker answers only a script of the current one followed by the SAT
    // sweeping script.
    let r = run("sweep", &mut ir, &o).unwrap();
    assert!(r.diags.is_empty(), "{:?}", r.diags);
    assert_eq!(r.count(JobStatus::Accepted), 1);
    assert_eq!(gates(&ir, m), 2);
    assert!(equal(&ir0, &ir, m));
}

/// The jobs of `ir0` with the `late_` mode `mode` at recipe 2, and the same at recipe 1.
fn late(mode: &str, ir0: &BitIr, o: &LogicOptOpts) -> (BitIr, OptReport, BitIr, OptReport) {
    let mut two = ir0.clone();
    let r2 = run(mode, &mut two, &LogicOptOpts { recipes: 2, ..*o }).unwrap();
    let mut one = ir0.clone();
    let r1 = run(mode, &mut one, &LogicOptOpts { recipes: 1, ..*o }).unwrap();
    (two, r2, one, r1)
}

#[test]
fn a_refused_answer_of_the_whole_script_falls_back_to_the_current_script() {
    // The whole run answers `zero` (another function, refused SYN0204) and the current script
    // alone gives `strash` (half the gates). The job ends as with the current script alone.
    let (ir0, m) = duplicated();
    let o = LogicOptOpts {
        accept_gain: 0.5,
        ..opts()
    };
    let (two, r2, one, r1) = late("late_zero", &ir0, &o);
    assert!(r1.diags.is_empty(), "{:?}", r1.diags);
    assert_eq!(r1.refusals(), sc_synth::RefusalStats::default());
    assert_eq!(gates(&one, m), 2);
    assert!(two.content_eq(&one), "the fallback is the current script");
    assert!(equal(&ir0, &two, m));
    assert_eq!(r2.count(JobStatus::Accepted), 1);
    assert_eq!(r2.diags.len(), 1, "{:?}", r2.diags);
    assert_eq!(r2.diags[0].code().as_str(), "SYN0204");
    assert!(
        r2.diags[0]
            .message
            .contains("the job takes the proved result of the current script alone"),
        "{}",
        r2.diags[0].message
    );
    // 4 ANDs, the answer `zero` has none, the fallback keeps 2: the refused answer would have
    // saved 2 more.
    let s = r2.refusals();
    assert_eq!(
        (s.refused, s.fell_back, s.ands_kept, s.ands_lost),
        (1, 1, 2, 2)
    );
    assert_eq!(r2.jobs[0].refused.as_ref().and_then(|r| r.ands), Some(0));
}

#[test]
fn an_unproved_answer_of_the_whole_script_is_used_and_does_not_fall_back() {
    // The answer of the whole run is the hard multiplier, not decided in one conflict: with
    // `prove` it is used with the warning `SYN0216`, so the current script alone is not needed.
    let (ir0, m, _) = multiplier_ir(6);
    let o = LogicOptOpts {
        conflicts: 1,
        accept_gain: f64::NEG_INFINITY,
        ..opts()
    };
    let mut ir = ir0.clone();
    let rig = Rig::new("late_hard");
    let spec = &jobs(&ir, m, true)[0];
    let canon = sc_synth::logic_opt::cache::canonical(&export_job(&ir, spec).unwrap().0);
    let line = |p: &[u32]| p.iter().map(u32::to_string).collect::<Vec<_>>().join(" ");
    std::fs::write(
        rig.dir().join("abc.perm"),
        format!("{}\n{}\n", line(&canon.in_perm), line(&canon.out_perm)),
    )
    .unwrap();
    let o2 = LogicOptOpts { recipes: 2, ..o };
    let r = logic_opt(&mut ir, &rig.env(), match_lib(), &o2).unwrap();
    assert_eq!(r.diags[0].code().as_str(), "SYN0216", "{:?}", r.diags);
    assert_eq!(r.jobs[0].status, JobStatus::Accepted);
    let s = r.refusals();
    assert_eq!((s.refused, s.fell_back), (0, 0));
    assert_eq!(r.checks().unproved, 1);
    assert!(equal(&ir0, &ir, m));
}

#[test]
fn a_refusal_of_both_answers_keeps_the_job_and_is_counted() {
    // `zero` is the answer of both the whole script and the first (mode `zero` writes the same
    // to both files): both are refused and the job keeps its logic.
    let (ir0, _) = duplicated();
    let o = LogicOptOpts {
        recipes: 2,
        accept_gain: 0.5,
        ..opts()
    };
    let mut ir = ir0.clone();
    let r = run("zero", &mut ir, &o).unwrap();
    assert!(ir.content_eq(&ir0));
    assert_eq!(r.jobs[0].status, JobStatus::Refused);
    let s = r.refusals();
    assert_eq!((s.refused, s.fell_back, s.ands_kept), (1, 0, 4));
    // The refusal of the whole script and, on its own, the refusal of the first answer.
    let codes: Vec<&str> = r.diags.iter().map(|d| d.code().as_str()).collect();
    assert_eq!(codes, ["SYN0204", "SYN0212"], "{:?}", r.diags);
    assert!(
        r.diags[0].message.contains("`top/rest` refused"),
        "{}",
        r.diags[0].message
    );
    assert!(
        r.diags[1]
            .message
            .contains("the result of the current script alone differs from the job"),
        "{}",
        r.diags[1].message
    );
}

#[test]
fn the_fallback_is_the_same_at_1_and_8_threads() {
    let (ir0, _) = doubled_trees(6, 120);
    let o = LogicOptOpts {
        recipes: 2,
        accept_gain: 0.2,
        ..opts()
    };
    let rig = Rig::new("late_zero");
    let run_with = |threads: usize| {
        run_at(threads, || {
            let mut ir = ir0.clone();
            let r = logic_opt(&mut ir, &rig.env(), match_lib(), &o).unwrap();
            let names = r.jobs.iter().map(|j| j.name.clone()).collect();
            Snap(
                ir,
                names,
                format!(
                    "{:?} {:?} {:?}",
                    r.splice,
                    r.refusals(),
                    r.diags
                        .iter()
                        .map(|d| d.message.clone())
                        .collect::<Vec<_>>()
                ),
            )
        })
        .unwrap()
    };
    let one = run_with(1);
    assert!(one.2.contains("refused: 1, fell_back: 1"), "{}", one.2);
    assert_eq!(one, run_with(8));
}

/// Two modules with the same logic: the same key, so the second window replays the verdict.
fn twin_modules() -> BitIr {
    let mut ir = BitIr::new();
    for name in ["m1", "m2"] {
        let m = ir.add_module(name);
        let a = ir.add_input(m, "a", 0).unwrap();
        let b = ir.add_input(m, "b", 0).unwrap();
        let c = ir.add_input(m, "c", 0).unwrap();
        let [y1, y2] = doubled(&mut ir, m, [a, b, c], None);
        ir.add_output(m, "o0", 0, y1).unwrap();
        ir.add_output(m, "o1", 0, y2).unwrap();
    }
    ir
}

#[test]
fn a_cached_refusal_with_its_fallback_is_replayed_to_a_window_with_the_same_key() {
    let ir0 = twin_modules();
    let mut ir = ir0.clone();
    let o = LogicOptOpts {
        recipes: 2,
        accept_gain: 0.5,
        ..opts()
    };
    let r = run("late_zero", &mut ir, &o).unwrap();
    assert_eq!(r.jobs.len(), 2);
    assert_eq!(r.reuse.runs, 1, "one worker run for the two windows");
    // Both windows fell back, the refusal is reported once, for both.
    let s = r.refusals();
    assert_eq!((s.refused, s.fell_back), (2, 2));
    assert_eq!(r.diags.len(), 1, "{:?}", r.diags);
    assert_eq!(r.diags[0].code().as_str(), "SYN0204");
    assert!(
        r.diags[0].message.contains("(the same for 2 windows"),
        "{}",
        r.diags[0].message
    );
    for m in ir.modules() {
        assert_eq!(gates(&ir, m), 2);
    }
}

#[test]
fn a_whole_script_answer_priced_higher_than_the_first_is_not_taken() {
    // The whole run gives the job unchanged (4 gates), the current script alone 2 gates. With
    // a threshold of minus infinity both reach the gain; the cheaper one is taken.
    let (ir0, m) = duplicated();
    let o = LogicOptOpts {
        recipes: 2,
        accept_gain: f64::NEG_INFINITY,
        ..opts()
    };
    let mut ir = ir0.clone();
    let r = run("late_copy", &mut ir, &o).unwrap();
    assert!(r.diags.is_empty(), "{:?}", r.diags);
    assert_eq!(gates(&ir, m), 2);
    assert!(equal(&ir0, &ir, m));
    let s = r.refusals();
    assert_eq!((s.refused, s.first_won), (0, 1));
}

#[test]
fn a_whole_script_answer_below_the_gain_does_not_hide_the_first() {
    let (ir0, m) = duplicated();
    let o = LogicOptOpts {
        recipes: 2,
        accept_gain: 0.5,
        ..opts()
    };
    let mut ir = ir0.clone();
    let r = run("late_copy", &mut ir, &o).unwrap();
    assert_eq!(r.jobs[0].status, JobStatus::Accepted);
    assert_eq!(gates(&ir, m), 2);
    assert_eq!(r.refusals().first_won, 1);
}

#[test]
fn the_intermediate_file_is_optional_and_its_problem_is_reported_on_its_own() {
    let (ir0, m) = duplicated();
    let o = LogicOptOpts {
        recipes: 2,
        accept_gain: 0.5,
        ..opts()
    };
    for (mode, what) in [
        ("first_missing", "was not written"),
        ("first_garbage", "is not valid AIGER"),
        ("first_huge", "bytes, above the limit of"),
    ] {
        let mut ir = ir0.clone();
        let r = run(mode, &mut ir, &o).unwrap();
        // The main answer is judged as usual.
        assert_eq!(r.jobs[0].status, JobStatus::Accepted, "{mode}");
        assert_eq!(gates(&ir, m), 2, "{mode}");
        assert_eq!(r.diags.len(), 1, "{mode}: {:?}", r.diags);
        assert_eq!(r.diags[0].code().as_str(), "SYN0211", "{mode}");
        assert!(
            r.diags[0].message.contains("`first.aig`"),
            "{mode}: {}",
            r.diags[0].message
        );
        assert!(
            r.diags[0].message.contains(what),
            "{mode}: {}",
            r.diags[0].message
        );
    }
}

#[test]
fn the_self_check_budget_is_the_option_of_the_run() {
    // The hard multiplier is left open at one conflict (`undecided_is_accepted_with_a_warning_under_prove`)
    // and proved at a larger budget; both are used.
    let (ir0, m, _) = multiplier_ir(4);
    for (conflicts, proved) in [(1u64, false), (1_000_000, true)] {
        let o = LogicOptOpts {
            conflicts,
            accept_gain: f64::NEG_INFINITY,
            ..opts()
        };
        let mut ir = ir0.clone();
        let r = run_hard(&mut ir, m, &o).unwrap();
        assert_eq!(
            r.count(JobStatus::Accepted),
            1,
            "{conflicts}: {:?}",
            r.diags
        );
        assert_eq!(r.checks().proved == 1, proved, "{conflicts}: {:?}", r.diags);
        assert_eq!(
            r.checks().unproved == 1,
            !proved,
            "{conflicts}: {:?}",
            r.diags
        );
        assert!(equal(&ir0, &ir, m));
    }
}

#[test]
fn recipes_one_does_not_run_the_sweeping_script() {
    let (ir0, _) = duplicated();
    let mut ir = ir0.clone();
    let o = LogicOptOpts {
        recipes: 1,
        ..opts()
    };
    let e = run("sweep", &mut ir, &o).unwrap_err();
    assert_eq!(e[0].code().as_str(), "SYN0201", "{e:?}");
    assert!(ir.content_eq(&ir0));
}

#[test]
fn recipes_above_two_is_syn0210() {
    let (ir0, _) = duplicated();
    let mut ir = ir0.clone();
    let rig = Rig::new("strash");
    let o = LogicOptOpts {
        recipes: 3,
        ..opts()
    };
    let e = logic_opt(&mut ir, &rig.env(), match_lib(), &o).unwrap_err();
    assert_eq!(e.len(), 1);
    assert_eq!(e[0].code().as_str(), "SYN0210");
    assert!(e[0].message.contains("recipes 3"), "{}", e[0].message);
    assert!(ir.content_eq(&ir0));
    assert!(rig.scratch_is_empty());
}

#[test]
fn hostile_worker_answers() {
    for (mode, detail) in [
        (
            "extra_input",
            "the job has 3 inputs and 2 outputs, the answer has 4 and 2",
        ),
        ("garbage", "not valid AIGER"),
    ] {
        let (ir0, _) = duplicated();
        let mut ir = ir0.clone();
        let r = run(mode, &mut ir, &opts()).unwrap();
        assert!(ir.content_eq(&ir0), "{mode}");
        assert_eq!(r.count(JobStatus::Refused), 1, "{mode}");
        assert_eq!(r.diags.len(), 1, "{mode}");
        let d = &r.diags[0];
        assert_eq!(d.code().as_str(), "SYN0203", "{mode}");
        assert_eq!(d.severity(), Severity::Warning);
        assert!(d.message.contains("`top/rest`"), "{mode}: {}", d.message);
        assert!(d.message.contains(detail), "{mode}: {}", d.message);
    }
}

#[test]
fn a_refused_job_does_not_stop_the_others() {
    // Both jobs of the sample get a wrong answer, and both are reported.
    let s = sample();
    let before = s.ir.clone();
    let mut ir = s.ir;
    let r = run("extra_input", &mut ir, &opts()).unwrap();
    assert!(ir.content_eq(&before));
    assert_eq!(r.count(JobStatus::Refused), 2);
    let names: Vec<bool> = r
        .diags
        .iter()
        .zip(["`top/rest`", "`top/dp0`"])
        .map(|(d, n)| d.code().as_str() == "SYN0203" && d.message.contains(n))
        .collect();
    assert_eq!(names, [true, true]);
}

#[test]
fn wrong_function_is_refused() {
    let s = sample();
    let before = s.ir.clone();
    let mut ir = s.ir;
    // The answer has no gain; a threshold below zero lets it reach the self-check.
    let o = LogicOptOpts {
        accept_gain: f64::NEG_INFINITY,
        ..opts()
    };
    let r = run("swap", &mut ir, &o).unwrap();
    let d = &r.diags[0];
    assert_eq!(d.code().as_str(), "SYN0204");
    assert_eq!(d.severity(), Severity::Warning);
    assert!(d.message.contains("`top/rest`"), "{}", d.message);
    assert!(
        d.message.contains("output `o0[0]` differs"),
        "{}",
        d.message
    );
    assert!(d.message.contains("counterexample"), "{}", d.message);
    // The region has one output only, so the swap changes nothing there: same function, accepted.
    assert_eq!(r.jobs[0].status, JobStatus::Refused);
    assert_eq!(r.jobs[1].status, JobStatus::Accepted);
    // The refused job kept its logic and the accepted one is the same function.
    assert!(equal(&before, &ir, s.m));
}

#[test]
fn undecided_is_accepted_with_a_warning_under_prove() {
    let (ir0, m, product) = multiplier_ir(6);
    let mut ir = ir0.clone();
    let spec = &jobs(&ir, m, true)[0];
    assert_eq!(nodes(&spec.outputs), nodes(&product));
    let o = LogicOptOpts {
        conflicts: 1,
        accept_gain: f64::NEG_INFINITY,
        ..opts()
    };
    let r = run_hard(&mut ir, m, &o).unwrap();
    let d = &r.diags[0];
    assert_eq!(d.code().as_str(), "SYN0216");
    assert_eq!(d.severity(), Severity::Warning);
    assert!(d.message.contains("`top/rest`"), "{}", d.message);
    assert!(
        d.message.contains("within a budget of 1 conflicts"),
        "{}",
        d.message
    );
    // Every output is asked; the hard product bits are open at one conflict.
    assert!(
        d.message.contains(" of 12 outputs are open, the first is"),
        "{}",
        d.message
    );
    assert_eq!(r.jobs[0].status, JobStatus::Accepted);
    assert_eq!(
        (r.checks().proved, r.checks().unproved),
        (0, 1),
        "{:?}",
        r.checks()
    );
    assert!(equal(&ir0, &ir, m));
}

#[test]
fn simulate_accepts_what_it_does_not_prove_and_asks_no_solver() {
    // The hard multiplier at no conflict: `prove` leaves it open, `simulate` finds no difference
    // and accepts it without a warning; a budget of 0 would make any solver call exhausted, so
    // the verdict does not come from one.
    let (ir0, m, _) = multiplier_ir(6);
    let mut ir = ir0.clone();
    let o = LogicOptOpts {
        check: AnswerCheck::Simulate,
        conflicts: 0,
        accept_gain: f64::NEG_INFINITY,
        ..opts()
    };
    let r = run_hard(&mut ir, m, &o).unwrap();
    assert!(r.diags.is_empty(), "{:?}", r.diags);
    assert_eq!(r.jobs[0].status, JobStatus::Accepted);
    let c = r.checks();
    assert_eq!(
        (c.simulated, c.proved, c.unproved, c.unchecked),
        (1, 0, 0, 0)
    );
    assert!(equal(&ir0, &ir, m));
}

#[test]
fn simulate_refuses_a_wrong_answer_and_off_does_not() {
    // `zero` drops every gate and changes the function: random patterns show it and the answer
    // is refused with `SYN0204`; with the check off the same answer is spliced in.
    let (ir0, m) = duplicated();
    let o = LogicOptOpts {
        check: AnswerCheck::Simulate,
        accept_gain: 0.5,
        ..opts()
    };
    let mut ir = ir0.clone();
    let r = run("zero", &mut ir, &o).unwrap();
    assert!(ir.content_eq(&ir0));
    assert_eq!(r.diags[0].code().as_str(), "SYN0204", "{:?}", r.diags);
    assert!(
        r.diags[0].message.contains("counterexample"),
        "{}",
        r.diags[0].message
    );
    assert_eq!(r.jobs[0].status, JobStatus::Refused);
    assert_eq!(r.checks(), CheckStats::default());
    let mut ir = ir0.clone();
    let off = LogicOptOpts {
        check: AnswerCheck::Off,
        ..o
    };
    let r = run("zero", &mut ir, &off).unwrap();
    assert_eq!(r.jobs[0].status, JobStatus::Accepted);
    assert_eq!(r.checks().unchecked, 1);
    assert!(!equal(&ir0, &ir, m));
}

#[test]
fn a_verdict_of_simulation_is_not_served_as_a_proof() {
    // The key of a window stands for its check: the same form and recipes under `simulate`
    // and under `prove` are two keys, and a cache that holds one claims the other as vacant.
    let form = sc_synth::logic_opt::cache::Form {
        inputs: 2,
        ands: vec![[4, 2]],
        outputs: vec![6],
    };
    let parts = |check| {
        std::sync::Arc::new(sc_synth::logic_opt::cache::Parts {
            form: form.clone(),
            context: Context::empty().with_recipes(2).with_check(check),
        })
    };
    let cache = ResultCache::new();
    let sim = parts(AnswerCheck::Simulate);
    let prove = parts(AnswerCheck::Prove);
    let (ks, kp) = (cache.key(&sim), cache.key(&prove));
    assert_ne!(ks, kp);
    assert_eq!(cache.claim(ks, &sim), Claim::Vacant);
    assert_eq!(cache.claim(kp, &prove), Claim::Vacant);
    assert_eq!(cache.claim(ks, &sim), Claim::Hit);
    // The same check hits.
    assert_eq!(cache.key(&parts(AnswerCheck::Simulate)), ks);
}

#[test]
fn simulate_is_the_same_at_1_2_and_8_threads() {
    let (ir0, _) = doubled_trees(6, 120);
    let o = LogicOptOpts {
        check: AnswerCheck::Simulate,
        recipes: 2,
        accept_gain: 0.2,
        ..opts()
    };
    let rig = Rig::new("late_zero");
    let run_with = |threads: usize| {
        run_at(threads, || {
            let mut ir = ir0.clone();
            let r = logic_opt(&mut ir, &rig.env(), match_lib(), &o).unwrap();
            let names = r.jobs.iter().map(|j| j.name.clone()).collect();
            Snap(
                ir,
                names,
                format!(
                    "{:?} {:?} {:?} {:?}",
                    r.splice,
                    r.refusals(),
                    r.checks(),
                    r.diags
                        .iter()
                        .map(|d| d.message.clone())
                        .collect::<Vec<_>>()
                ),
            )
        })
        .unwrap()
    };
    let one = run_with(1);
    // The trees are wide ANDs, 0 on nearly every random pattern: the answer `zero` is not
    // shown different by simulation and is accepted, the same at any thread count.
    assert!(one.2.contains("simulated: 1"), "{}", one.2);
    assert_eq!(one, run_with(2));
    assert_eq!(one, run_with(8));
}

#[test]
fn an_answer_below_the_gain_is_not_self_checked() {
    // `hard` is left open (SYN0216) at one conflict and `swap` is refused
    // SYN0204 when the gain is reached; with the gain out of reach neither is checked.
    for (mode, ir0) in [("hard", multiplier_ir(6).0), ("swap", sample().ir)] {
        let o = LogicOptOpts {
            conflicts: 1,
            accept_gain: 0.99,
            ..opts()
        };
        let mut ir = ir0.clone();
        let r = run(mode, &mut ir, &o).unwrap();
        assert!(ir.content_eq(&ir0), "{mode}");
        assert_eq!(r.count(JobStatus::Refused), 0, "{mode}: {:?}", r.diags);
        assert_eq!(r.count(JobStatus::BelowGain), r.jobs.len(), "{mode}");
        assert!(
            r.diags.iter().all(|d| d.code().as_str() == "SYN0202"),
            "{mode}: {:?}",
            r.diags
        );
    }
}

#[test]
fn a_differing_answer_that_clears_the_threshold_is_refused() {
    // `zero` drops every gate (gain 1.0) and changes the function. At a positive threshold it
    // clears, so it is checked and refused; at one above its gain it is dropped unchecked.
    let (ir0, _) = duplicated();
    let mut ir = ir0.clone();
    let o = LogicOptOpts {
        accept_gain: 0.5,
        ..opts()
    };
    let r = run("zero", &mut ir, &o).unwrap();
    assert!(ir.content_eq(&ir0));
    assert_eq!(r.diags[0].code().as_str(), "SYN0204");
    assert_eq!(r.jobs[0].status, JobStatus::Refused);
    let mut ir = ir0.clone();
    let o = LogicOptOpts {
        accept_gain: 1.0001,
        ..opts()
    };
    let r = run("zero", &mut ir, &o).unwrap();
    assert_eq!(r.diags[0].code().as_str(), "SYN0202");
    assert_eq!(r.jobs[0].status, JobStatus::BelowGain);
}

#[test]
fn a_gain_exactly_at_the_threshold_is_accepted() {
    // `strash` halves the four gates of `duplicated`: a gain of exactly 0.5.
    let (ir0, m) = duplicated();
    let mut ir = ir0.clone();
    let o = LogicOptOpts {
        accept_gain: 0.5,
        ..opts()
    };
    let r = run("strash", &mut ir, &o).unwrap();
    assert!(r.diags.is_empty(), "{:?}", r.diags);
    assert_eq!(r.count(JobStatus::Accepted), 1);
    assert!(equal(&ir0, &ir, m));
    let mut ir = ir0.clone();
    let o = LogicOptOpts {
        accept_gain: 0.5001,
        ..opts()
    };
    let r = run("strash", &mut ir, &o).unwrap();
    assert_eq!(r.diags[0].code().as_str(), "SYN0202");
    assert_eq!(r.count(JobStatus::BelowGain), 1);
}

#[test]
fn the_hard_answer_is_the_same_function() {
    // The same fake answer on a multiplier of 3 bits, which the solver decides: the answer is
    // equal, so it is not refused. This keeps the unproved case honest.
    let (ir0, m, _) = multiplier_ir(3);
    let mut ir = ir0.clone();
    let o = LogicOptOpts {
        conflicts: 100_000,
        ..opts()
    };
    let r = run_hard(&mut ir, m, &o).unwrap();
    assert_eq!(r.jobs.len(), 1);
    assert_ne!(r.jobs[0].status, JobStatus::Refused, "{:?}", r.diags);
    assert!(equal(&ir0, &ir, m));
}

/// Outputs the ANDs of the first 10 to 16 inputs, a chain. On one word of patterns every wide
/// AND reads 0, so these nodes share the class of the constant, whose first member is the
/// representative.
fn wide_chain() -> (BitIr, BModuleId) {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let xs: Vec<Lit> = (0..16).map(|i| ir.add_input(m, "x", i).unwrap()).collect();
    let mut acc = xs[0];
    let mut outs = Vec::new();
    for &x in &xs[1..] {
        acc = ir.and(m, acc, x, None).unwrap();
        outs.push(acc);
    }
    for (k, &o) in outs[8..].iter().enumerate() {
        ir.add_output(m, "y", u32::try_from(k).unwrap(), o).unwrap();
    }
    (ir, m)
}

#[test]
fn local_matching_closes_an_answer_that_is_the_job() {
    // The answer is the job. Its wide ANDs are refuted against the representative of the
    // class of the constant; each is matched locally to the job node over merged points, so
    // no SAT call has to decide the rest at a budget of one conflict.
    let (ir0, _) = wide_chain();
    let mut ir = ir0.clone();
    let o = LogicOptOpts {
        sim_words: 1,
        conflicts: 1,
        ..opts()
    };
    let r = run("copy", &mut ir, &o).unwrap();
    assert_eq!(r.jobs[0].status, JobStatus::BelowGain, "{:?}", r.diags);
    assert!(
        r.diags.iter().all(|d| d.code().as_str() == "SYN0202"),
        "{:?}",
        r.diags
    );
}

/// Two multipliers of the same operands, built apart, with the outputs `p` of the first and
/// `q` of the second.
fn twin_multipliers(n: u32) -> (BitIr, BModuleId) {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let a: Vec<Lit> = (0..n).map(|k| ir.add_input(m, "a", k).unwrap()).collect();
    let b: Vec<Lit> = (0..n).map(|k| ir.add_input(m, "b", k).unwrap()).collect();
    for name in ["p", "q"] {
        let prod = product(&mut ir, m, &a, &b);
        for (k, &x) in prod.iter().enumerate() {
            ir.add_output(m, name, u32::try_from(k).unwrap(), x)
                .unwrap();
        }
    }
    (ir, m)
}

#[test]
fn equal_nodes_of_the_job_are_merged_before_the_answer_is_asked() {
    // The job holds two equal multipliers; the answer holds one. The second multiplier of
    // the job closes on the answer only when its gates are merged with the first.
    let (ir0, m) = twin_multipliers(5);
    let mut ir = ir0.clone();
    let o = LogicOptOpts {
        conflicts: 50,
        ..opts()
    };
    let r = run("strash", &mut ir, &o).unwrap();
    assert!(r.diags.is_empty(), "{:?}", r.diags);
    assert_eq!(r.count(JobStatus::Accepted), 1);
    assert!(equal(&ir0, &ir, m));
}

#[test]
fn a_worker_that_fails_is_syn0201() {
    let (ir0, _) = duplicated();
    for (mode, detail) in [
        ("fail", "exited with code 3"),
        ("no_output", "did not write the declared output `out.aig`"),
    ] {
        let mut ir = ir0.clone();
        let rig = Rig::new(mode);
        let e = logic_opt(&mut ir, &rig.env(), match_lib(), &opts()).unwrap_err();
        assert_eq!(e.len(), 1, "{mode}");
        assert_eq!(e[0].code().as_str(), "SYN0201", "{mode}");
        assert_eq!(e[0].severity(), Severity::Error);
        assert!(
            e[0].message.contains("job `top/rest`"),
            "{mode}: {}",
            e[0].message
        );
        assert!(e[0].message.contains(detail), "{mode}: {}", e[0].message);
        assert!(ir.content_eq(&ir0), "{mode}");
        // The job directory of the failed job stays.
        assert!(!rig.scratch_is_empty(), "{mode}");
    }
}

#[test]
fn a_missing_worker_passes_through() {
    let (mut ir, _) = duplicated();
    let rig = Rig::new("");
    let none = Workers::default();
    let env = WorkerEnv {
        workers: &none,
        ..rig.env()
    };
    let e = logic_opt(&mut ir, &env, match_lib(), &opts()).unwrap_err();
    assert_eq!(e[0].code().as_str(), "WRK0001");
}

#[test]
fn a_cancelled_run_is_not_a_worker_failure() {
    let (mut ir, _) = duplicated();
    let rig = Rig::new("");
    rig.job.cancel();
    let e = logic_opt(&mut ir, &rig.env(), match_lib(), &opts()).unwrap_err();
    assert_eq!(e[0].code().as_str(), "KRN0003");
}

/// A Bit IR, the job names and the counts of a run, compared by content.
#[derive(Debug)]
struct Snap(BitIr, Vec<String>, String);

impl PartialEq for Snap {
    fn eq(&self, o: &Snap) -> bool {
        self.0.content_eq(&o.0) && self.1 == o.1 && self.2 == o.2
    }
}

#[test]
fn logic_opt_is_deterministic() {
    let (ir0, _) = two_stage();
    let rig = Rig::new("strash");
    let snap = determinism_check(|| {
        let mut ir = ir0.clone();
        let r = logic_opt(&mut ir, &rig.env(), match_lib(), &opts()).unwrap();
        let names = r.jobs.iter().map(|j| j.name.clone()).collect();
        Snap(ir, names, format!("{:?} {:?}", r.splice, r.after))
    });
    assert_eq!(snap.1, ["top/rest", "top/dp0"]);
    assert_eq!(gates(&snap.0, snap.0.modules()[0]), 4);
}

/// Several jobs whose splices are prepared in parallel and applied in job order give the same
/// Bit IR, names and counts at 1, 8 and 16 threads.
#[test]
fn the_splice_of_many_jobs_is_the_same_at_1_8_and_16_threads() {
    let (ir0, m) = doubled_trees(6, 120);
    let rig = Rig::new("strash");
    let run_with = |threads: usize| {
        run_at(threads, || {
            let mut ir = ir0.clone();
            let r = logic_opt(&mut ir, &rig.env(), match_lib(), &opts()).unwrap();
            let names = r.jobs.iter().map(|j| j.name.clone()).collect();
            Snap(ir, names, format!("{:?} {:?}", r.splice, r.after))
        })
        .unwrap()
    };
    let one = run_with(1);
    assert!(one.2.contains("removed"), "{}", one.2);
    assert!(gates(&one.0, m) < gates(&ir0, m), "nothing was spliced");
    for threads in [8, 16] {
        assert_eq!(one, run_with(threads), "{threads} threads");
    }
}

#[test]
fn jobs_of_every_module_are_run() {
    let mut ir = BitIr::new();
    for name in ["m1", "m2"] {
        let m = ir.add_module(name);
        let a = ir.add_input(m, "a", 0).unwrap();
        let b = ir.add_input(m, "b", 0).unwrap();
        let c = ir.add_input(m, "c", 0).unwrap();
        let [y1, y2] = doubled(&mut ir, m, [a, b, c], None);
        ir.add_output(m, "o0", 0, y1).unwrap();
        ir.add_output(m, "o1", 0, y2).unwrap();
    }
    let ir0 = ir.clone();
    let r = run("strash", &mut ir, &opts()).unwrap();
    let names: Vec<&str> = r.jobs.iter().map(|j| j.name.as_str()).collect();
    assert_eq!(names, ["m1/rest", "m2/rest"]);
    for m in ir.modules() {
        assert_eq!(gates(&ir, m), 2);
        assert!(equal(&ir0, &ir, m));
    }
}

// ---- the spans --------------------------------------------------------------------------------

/// Records the name of every span that is opened, with its fields as text.
#[derive(Clone, Default)]
struct Spans(std::sync::Arc<std::sync::Mutex<Vec<(String, String)>>>);

struct Fields(String);

impl tracing::field::Visit for Fields {
    fn record_debug(&mut self, f: &tracing::field::Field, v: &dyn std::fmt::Debug) {
        use std::fmt::Write as _;
        let _ = write!(self.0, "{}={v:?} ", f.name());
    }
}

impl<S: tracing::Subscriber> tracing_subscriber::Layer<S> for Spans {
    fn on_record(
        &self,
        _: &tracing::span::Id,
        values: &tracing::span::Record<'_>,
        _: tracing_subscriber::layer::Context<'_, S>,
    ) {
        let mut f = Fields(String::new());
        values.record(&mut f);
        self.0.lock().unwrap().push(("record".to_owned(), f.0));
    }

    fn on_new_span(
        &self,
        attrs: &tracing::span::Attributes<'_>,
        _: &tracing::span::Id,
        _: tracing_subscriber::layer::Context<'_, S>,
    ) {
        let mut f = Fields(String::new());
        attrs.record(&mut f);
        self.0
            .lock()
            .unwrap()
            .push((attrs.metadata().name().to_owned(), f.0));
    }
}

#[test]
fn a_job_kept_for_its_gain_still_records_the_answer_size_and_opens_no_self_check() {
    use tracing_subscriber::layer::SubscriberExt;
    let (mut ir, _) = duplicated();
    let spans = Spans::default();
    let sub = tracing_subscriber::registry().with(spans.clone());
    let r = tracing::subscriber::with_default(sub, || run("", &mut ir, &opts())).unwrap();
    assert_eq!(r.jobs.len(), 1);
    assert_eq!(r.count(JobStatus::BelowGain), 1);
    let seen = spans.0.lock().unwrap();
    let count = |n: &str| seen.iter().filter(|(s, _)| s == n).count();
    assert_eq!(count("job"), 1);
    assert_eq!(count("self_check"), 0);
    let recorded = seen
        .iter()
        .filter(|(s, f)| s == "record" && f.contains("and_after="))
        .count();
    assert_eq!(recorded, 3, "worker, job and top");
}

#[test]
fn the_passes_open_spans_and_the_result_does_not_change() {
    use tracing_subscriber::layer::SubscriberExt;
    let (mut plain, _) = duplicated();
    let want = run("strash", &mut plain, &opts()).unwrap();
    let spans = Spans::default();
    let sub = tracing_subscriber::registry().with(spans.clone());
    let (mut traced, m) = duplicated();
    let got =
        tracing::subscriber::with_default(sub, || run("strash", &mut traced, &opts())).unwrap();
    assert_eq!(got, want);
    assert!(equal(&plain, &traced, m));
    let seen = spans.0.lock().unwrap();
    let count = |n: &str| seen.iter().filter(|(s, _)| s == n).count();
    let jobs = want.jobs.len();
    assert!(jobs > 0);
    for once in [
        "logic_opt",
        "cut_jobs",
        "run_jobs",
        "splice_all",
        "splice_prepare",
        "splice_index",
    ] {
        assert_eq!(count(once), 1, "span {once}");
    }
    for per_job in [
        "job",
        "export",
        "worker",
        "self_check",
        "check_simulate",
        "check_sweep",
        "reduce_first",
        "check_outputs",
    ] {
        assert_eq!(count(per_job), jobs, "span {per_job}");
    }
    assert_eq!(count("splice"), want.count(JobStatus::Accepted));
    let recorded = |field: &str| {
        seen.iter()
            .filter(|(s, f)| s == "record" && f.contains(&format!("{field}=")))
            .count()
    };
    assert_eq!(recorded("and_after"), 2 * jobs + 1, "worker, job and top");
    assert_eq!(recorded("sat_calls"), jobs, "one sweep per job");
    let worker = seen.iter().find(|(s, _)| s == "worker").unwrap();
    assert!(worker.1.contains("and_before="), "{}", worker.1);
}

// ---- four-way multiplexers kept out of the jobs ------------------------------------------------

/// `s ? a : b` as `!(!(s & a) & !(!s & b))`: three gates.
fn mux2(ir: &mut BitIr, m: BModuleId, s: Lit, a: Lit, b: Lit) -> Lit {
    let x = ir.and(m, s, a, None).unwrap();
    let y = ir.and(m, s.not(), b, None).unwrap();
    ir.and(m, x.not(), y.not(), None).unwrap().not()
}

/// A four-way multiplexer of `d0..d3` (each the AND of two inputs) with the selects `s0` and
/// `s1`, the nodes of its nine gates and the data literals.
fn mux4_design() -> (BitIr, BModuleId, Vec<u32>, Vec<Lit>) {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let s0 = ir.add_input(m, "s0", 0).unwrap();
    let s1 = ir.add_input(m, "s1", 0).unwrap();
    let mut d = Vec::new();
    for k in 0..4 {
        let a = ir.add_input(m, "a", k).unwrap();
        let b = ir.add_input(m, "b", k).unwrap();
        d.push(ir.and(m, a, b, None).unwrap());
    }
    let before = ir.nodes_of(m).len();
    let lo = mux2(&mut ir, m, s0, d[1], d[0]);
    let hi = mux2(&mut ir, m, s0, d[3], d[2]);
    let root = mux2(&mut ir, m, s1, hi, lo);
    let cone: Vec<u32> = ir.nodes_of(m)[before..].iter().map(|n| n.raw()).collect();
    ir.add_output(m, "o", 0, root).unwrap();
    (ir, m, cone, d)
}

#[test]
fn a_mux4_shape_is_frozen_when_the_library_has_the_cell() {
    let (ir, m, cone, _) = mux4_design();
    assert_eq!(cone.len(), 9);
    let frozen = sc_synth::logic_opt::frozen_cones(&ir, m, match_lib()).unwrap();
    assert_eq!(frozen.into_iter().collect::<Vec<_>>(), cone);
    // Without a cell for the function nothing is frozen.
    let d = DontUse::new(&["*mux4*".to_owned()]).unwrap();
    let no_mux4 = MatchLib::new(sky130(), &d).unwrap();
    assert!(
        sc_synth::logic_opt::frozen_cones(&ir, m, &no_mux4)
            .unwrap()
            .is_empty()
    );
}

#[test]
fn a_shared_interior_is_not_frozen() {
    let (mut ir, m, cone, _) = mux4_design();
    // Another output reads a gate inside the shape (not its root).
    ir.add_output(m, "x", 0, Lit::new(sc_bit::NodeId::new(cone[0]), false))
        .unwrap();
    assert!(
        sc_synth::logic_opt::frozen_cones(&ir, m, match_lib())
            .unwrap()
            .is_empty()
    );
}

#[test]
fn frozen_gates_are_in_no_job_and_their_sources_are_outputs() {
    use sc_synth::logic_opt::{Cutter, JOB_TARGET, job_parts_frozen};
    let (ir, m, _, d) = mux4_design();
    let frozen = sc_synth::logic_opt::frozen_cones(&ir, m, match_lib()).unwrap();
    let (parts, _) = job_parts_frozen(&ir, m, true, Cutter::Packed(JOB_TARGET), &frozen).unwrap();
    assert_eq!(parts.len(), 1);
    let outs: Vec<u32> = parts[0]
        .spec
        .outputs
        .iter()
        .map(|l| l.node().raw())
        .collect();
    let mut want: Vec<u32> = d.iter().map(|l| l.node().raw()).collect();
    want.sort_unstable();
    assert_eq!(outs, want);
    assert_eq!(parts[0].gates, 4);
    // Without the freeze the root is the one output and all thirteen gates are in the job.
    let plain = job_parts(&ir, m, true, sc_synth::logic_opt::JOB_TARGET);
    assert_eq!(plain[0].gates, 13);
    assert_eq!(plain[0].spec.outputs.len(), 1);
}

#[test]
fn logic_behind_a_frozen_shape_is_another_job_than_the_logic_before_it() {
    use sc_synth::logic_opt::{Cutter, JOB_TARGET, job_parts_frozen};
    let (mut ir, m, cone, d) = mux4_design();
    // `y` reads the root, which reads the data gates: one job would read its own output.
    let root = Lit::new(sc_bit::NodeId::new(*cone.last().unwrap()), false);
    let y = ir.and(m, root, d[0], None).unwrap();
    ir.add_output(m, "y", 0, y).unwrap();
    let frozen = sc_synth::logic_opt::frozen_cones(&ir, m, match_lib()).unwrap();
    assert_eq!(frozen.len(), 9);
    let (parts, _) = job_parts_frozen(&ir, m, true, Cutter::Packed(JOB_TARGET), &frozen).unwrap();
    assert_eq!(parts.len(), 2, "{parts:?}");
    let before = ir.clone();
    // The worker exports every job: a job that reads its own output is refused there.
    run("strash", &mut ir, &opts()).unwrap();
    assert!(equal(&before, &ir, m));
}

#[test]
fn a_shape_fed_by_cut_points_does_not_split_the_logic_behind_it() {
    use sc_synth::logic_opt::{Cutter, JOB_TARGET, job_parts_frozen};
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let s0 = ir.add_input(m, "s0", 0).unwrap();
    let s1 = ir.add_input(m, "s1", 0).unwrap();
    let d: Vec<Lit> = (0..4).map(|k| ir.add_input(m, "d", k).unwrap()).collect();
    let lo = mux2(&mut ir, m, s0, d[1], d[0]);
    let hi = mux2(&mut ir, m, s0, d[3], d[2]);
    let root = mux2(&mut ir, m, s1, hi, lo);
    // Two gates behind the shape and one beside it: one job, epoch 0.
    let y = ir.and(m, root, s0, None).unwrap();
    let z = ir.and(m, s0, s1, None).unwrap();
    ir.add_output(m, "y", 0, y).unwrap();
    ir.add_output(m, "z", 0, z).unwrap();
    let frozen = sc_synth::logic_opt::frozen_cones(&ir, m, match_lib()).unwrap();
    assert_eq!(frozen.len(), 9);
    let (parts, _) = job_parts_frozen(&ir, m, true, Cutter::Packed(JOB_TARGET), &frozen).unwrap();
    assert_eq!(parts.len(), 1, "{parts:?}");
    assert_eq!(parts[0].epoch, 0);
    assert_eq!(parts[0].gates, 2);
}

#[test]
fn a_mux4_shape_maps_to_one_mux4_cell_and_logic_opt_keeps_the_function() {
    // The data are inputs (a cover that merges data gates into a cheaper cone is not the
    // question here); duplicated logic elsewhere gives the worker something to change. An
    // accepted job is spliced as new nodes and its old gates die, so the gates of the shape
    // are alive after the run only when they were left out of the jobs: that is what the
    // mapper's match depends on (the fake worker does not rebuild multiplexers itself).
    let build = || {
        let mut ir = BitIr::new();
        let m = ir.add_module("top");
        let s0 = ir.add_input(m, "s0", 0).unwrap();
        let s1 = ir.add_input(m, "s1", 0).unwrap();
        let d: Vec<Lit> = (0..4).map(|k| ir.add_input(m, "d", k).unwrap()).collect();
        let first = ir.nodes_of(m).len();
        let lo = mux2(&mut ir, m, s0, d[1], d[0]);
        let hi = mux2(&mut ir, m, s0, d[3], d[2]);
        let root = mux2(&mut ir, m, s1, hi, lo);
        let cone: Vec<sc_bit::NodeId> = ir.nodes_of(m)[first..].to_vec();
        ir.add_output(m, "o", 0, root).unwrap();
        let a = ir.add_input(m, "a", 0).unwrap();
        let b = ir.add_input(m, "b", 0).unwrap();
        let c = ir.add_input(m, "c", 0).unwrap();
        let [y1, y2] = doubled(&mut ir, m, [a, b, c], None);
        ir.add_output(m, "o0", 0, y1).unwrap();
        ir.add_output(m, "o1", 0, y2).unwrap();
        (ir, m, cone)
    };
    // Without the freeze the shape is in the job and its gates are replaced.
    let (mut off, _, cone_off) = build();
    let o = LogicOptOpts {
        keep_mux: false,
        ..opts()
    };
    run("strash", &mut off, &o).unwrap();
    assert!(
        cone_off.iter().any(|&n| !off.is_alive(n)),
        "the job rebuilds the shape"
    );
    let (mut ir, m, cone) = build();
    let before = ir.clone();
    run("strash", &mut ir, &opts()).unwrap();
    assert!(equal(&before, &ir, m));
    assert!(
        cone.iter().all(|&n| ir.is_alive(n)),
        "the gates of the shape were left out of the jobs"
    );
    let cuts = sc_synth::enumerate_priced(&ir, m, 6, 8, match_lib());
    let cover = sc_synth::cover(&ir, m, &cuts, match_lib()).unwrap();
    let libs = sky130();
    let mux4 = cover
        .gates
        .iter()
        .filter(|g| libs.master(g.cell).name.contains("mux4"))
        .count();
    let names: Vec<_> = cover
        .gates
        .iter()
        .map(|g| libs.master(g.cell).name.clone())
        .collect();
    assert_eq!(mux4, 1, "{names:?}");
}

// ---- the sweeping script with the real ABC ---------------------------------------------------------------

/// An AIG of two array multipliers of the same operands, the second adding the partial
/// products in the reverse order. Rewriting on small cuts does not see that the products are
/// equal, SAT sweeping does.
fn two_multipliers(bits: u32) -> sc_bit::aiger::Aig {
    use sc_bit::aiger::{Aig, AigAnd};
    struct B {
        inputs: u32,
        ands: Vec<AigAnd>,
    }
    impl B {
        fn and(&mut self, a: u32, b: u32) -> u32 {
            let lhs = 2 * (self.inputs + 1 + u32::try_from(self.ands.len()).unwrap());
            self.ands.push(AigAnd {
                lhs,
                rhs0: a.max(b),
                rhs1: a.min(b),
            });
            lhs
        }
        fn or(&mut self, a: u32, b: u32) -> u32 {
            self.and(a ^ 1, b ^ 1) ^ 1
        }
        fn xor(&mut self, a: u32, b: u32) -> u32 {
            let x = self.and(a, b ^ 1);
            let y = self.and(a ^ 1, b);
            self.or(x, y)
        }
        /// Ripple-carry sum of two words of the same width, the carry out dropped.
        fn add(&mut self, x: &[u32], y: &[u32]) -> Vec<u32> {
            let mut carry = 0;
            let mut out = Vec::new();
            for (&a, &b) in x.iter().zip(y) {
                let p = self.xor(a, b);
                out.push(self.xor(p, carry));
                let g = self.and(a, b);
                let t = self.and(p, carry);
                carry = self.or(g, t);
            }
            out
        }
    }
    let n = bits as usize;
    let mut b = B {
        inputs: 2 * bits,
        ands: Vec::new(),
    };
    let a: Vec<u32> = (0..bits).map(|k| 2 * (k + 1)).collect();
    let c: Vec<u32> = (0..bits).map(|k| 2 * (bits + k + 1)).collect();
    // Row i: a & c[i], shifted by i, as a word of 2n bits.
    let mut rows = Vec::new();
    for i in 0..n {
        let mut w = vec![0u32; 2 * n];
        for j in 0..n {
            w[i + j] = b.and(a[j], c[i]);
        }
        rows.push(w);
    }
    let mut outs = Vec::new();
    for order in [rows.clone(), rows.into_iter().rev().collect()] {
        let mut acc = order[0].clone();
        for r in &order[1..] {
            acc = b.add(&acc, r);
        }
        outs.extend(acc);
    }
    let max_var = b.inputs + u32::try_from(b.ands.len()).unwrap();
    Aig {
        max_var,
        inputs: (0..b.inputs).map(|k| 2 * (k + 1)).collect(),
        outputs: outs,
        ands: b.ands,
        ..Aig::default()
    }
}

/// The number of ANDs that the real `abc` of `$SC_ABC` leaves after `script`.
fn real_abc_ands(aig: &sc_bit::aiger::Aig, script: &str) -> usize {
    let Ok(root) = std::env::var("SC_ABC") else {
        panic!("SC_ABC is not set (`nix develop .#ref`)");
    };
    let dir = tempfile::tempdir().unwrap();
    let bytes = sc_bit::aiger::write(aig, sc_bit::aiger::Format::Binary).unwrap();
    std::fs::write(dir.path().join("in.aig"), bytes).unwrap();
    let ex = AbcExchange {
        script: script.to_owned(),
        writes_first: false,
    };
    let out = std::process::Command::new(Path::new(&root).join("bin/abc"))
        .current_dir(dir.path())
        .args(["-q", &ex.command()])
        .output()
        .unwrap();
    assert!(out.status.success());
    let got = std::fs::read(dir.path().join("out.aig")).unwrap_or_else(|_| {
        panic!("no out.aig: {}", String::from_utf8_lossy(&out.stdout));
    });
    sc_bit::aiger::read(&got, "out.aig").unwrap().ands.len()
}

#[test]
#[ignore = "runs the real abc: needs SC_ABC (`nix develop .#ref`)"]
fn recipe_two_is_smaller_than_recipe_one_with_the_real_abc() {
    let aig = two_multipliers(5);
    let one = real_abc_ands(&aig, &script_of(1, 3000).unwrap());
    let two = real_abc_ands(&aig, &script_of(2, 3000).unwrap());
    assert!(
        two < one,
        "recipe 1 leaves {one} ANDs, recipe 2 leaves {two}"
    );
}

// ---- the arithmetic mark ----------------------------------------------------------------------

/// `two_stage` with the region 0 marked as an adder: `a` and `b` are the operand bits 0 and 1
/// and the two copies `z1` and `z2` of the result are the sum bits 0 and 1. Returns the
/// module and the sum literals.
fn marked_stage() -> (BitIr, BModuleId, [Lit; 2]) {
    let (mut ir, m) = two_stage();
    let r0 = DpRegionId::new(0);
    // The region-0 gates in node order: x1, x2, y1, y2 (z1 and z2 are y1 and y2).
    let gates: Vec<Lit> = ir
        .nodes_of(m)
        .into_iter()
        .filter(|&n| ir.node_dp_region(n) == Some(r0))
        .map(|n| Lit::new(n, false))
        .collect();
    let (z1, z2) = (gates[2], gates[3]);
    let ins: Vec<Lit> = ir
        .nodes_of(m)
        .into_iter()
        .filter(|&n| ir.node_kind(n) == NodeKind::Input)
        .map(|n| Lit::new(n, false))
        .collect();
    ir.set_arith_ports(
        m,
        r0,
        vec![
            (sc_db::Role::A(0), ins[0]),
            (sc_db::Role::B(0), ins[1]),
            (sc_db::Role::Sum(0), z1),
            (sc_db::Role::Sum(1), z2),
        ],
    );
    (ir, m, [z1, z2])
}

#[test]
fn logic_opt_keeps_role_literals_and_tags_the_answer() {
    let (ir0, m, _) = marked_stage();
    let mut ir = ir0.clone();
    let r = run("strash", &mut ir, &opts()).unwrap();
    assert!(r.diags.is_empty(), "{:?}", r.diags);
    // The region is still marked; both sums are live, and the merged copy follows its twin.
    let r0 = DpRegionId::new(0);
    let ports = ir.arith_ports(m, r0).to_vec();
    assert_eq!(ports.len(), 4);
    assert!(ports.iter().all(|(_, l)| ir.is_alive(l.node())));
    let sum = |k: u32| ports.iter().find(|p| p.0 == sc_db::Role::Sum(k)).unwrap().1;
    assert_eq!(sum(0), sum(1), "the equal copies became one node");
    // The gates of the answer carry the region tag, the roles are boundaries.
    assert_eq!(ir.node_dp_region(sum(0).node()), Some(r0));
    assert_eq!(sc_synth::arith::lost_regions(&ir).len(), 0);
    assert!(equal(&ir0, &ir, m));
}

/// The gates of the region 0 of `ir` in module `m`.
fn region_gates(ir: &BitIr, m: BModuleId) -> usize {
    ir.nodes_of(m)
        .into_iter()
        .filter(|&n| ir.node_dp_region(n) == Some(DpRegionId::new(0)))
        .count()
}

/// `marked_stage` with the region 0 marked as the read of a memory: the operand roles are the
/// rows 0 and 1 and the sum roles the data bits 0 and 1.
fn array_stage() -> (BitIr, BModuleId) {
    let (mut ir, m, _) = marked_stage();
    let r0 = DpRegionId::new(0);
    let roles: Vec<(sc_db::Role, Lit)> = ir
        .arith_ports(m, r0)
        .iter()
        .map(|(r, l)| {
            let role = match r {
                sc_db::Role::A(i) => sc_db::Role::Row(0, *i),
                sc_db::Role::B(i) => sc_db::Role::Row(0, 1 + *i),
                sc_db::Role::Sum(i) => sc_db::Role::RData(*i),
                other => *other,
            };
            (role, *l)
        })
        .collect();
    ir.set_arith_ports(m, r0, roles);
    (ir, m)
}

#[test]
fn the_job_of_an_array_region_is_not_run() {
    // The same region with the roles of an adder: its equal copies are merged.
    let (arith, m, _) = marked_stage();
    let mut merged = arith.clone();
    run("strash", &mut merged, &opts()).unwrap();
    assert!(region_gates(&merged, m) < region_gates(&arith, m));
    // As the read of a memory it keeps its four gates, and the note names them.
    let (ir0, m) = array_stage();
    assert_eq!(region_gates(&ir0, m), 4);
    let mut ir = ir0.clone();
    let r = run("strash", &mut ir, &opts()).unwrap();
    assert_eq!(region_gates(&ir, m), 4);
    let notes: Vec<_> = r
        .diags
        .iter()
        .filter(|d| d.code().as_str() == "SYN0920")
        .collect();
    assert_eq!(notes.len(), 1, "{:?}", r.diags);
    assert_eq!(
        notes[0].message,
        "1 array region (4 gates) keep their logic"
    );
    // The gates and their fanins are as they were: the region is identical in both Bit IRs.
    let before: Vec<_> = ir0
        .nodes_of(m)
        .into_iter()
        .filter(|&n| ir0.node_dp_region(n) == Some(DpRegionId::new(0)))
        .map(|n| (n.raw(), ir0.fanins(n)))
        .collect();
    let after: Vec<_> = ir
        .nodes_of(m)
        .into_iter()
        .filter(|&n| ir.node_dp_region(n) == Some(DpRegionId::new(0)))
        .map(|n| (n.raw(), ir.fanins(n)))
        .collect();
    assert_eq!(before, after);
    assert!(equal(&ir0, &ir, m));
}

#[test]
fn an_array_region_with_untagged_logic_on_both_sides_is_still_held() {
    // Untagged duplicated logic feeds the region (its row selects) and reads it (its data
    // bits), so the region sits between two groups of the rest: the epochs keep it a job of
    // its own, which is not run, while the logic around it is optimised.
    let mut ir0 = BitIr::new();
    let m = ir0.add_module("top");
    let ins: Vec<Lit> = ["a", "b", "c", "d"]
        .iter()
        .map(|n| ir0.add_input(m, n, 0).unwrap())
        .collect();
    let r0 = Some(DpRegionId::new(0));
    let [z1, z2] = doubled(&mut ir0, m, [ins[0], ins[1], ins[2]], None);
    let [y1, y2] = doubled(&mut ir0, m, [z1, z2, ins[3]], r0);
    let [w1, w2] = doubled(&mut ir0, m, [y1, y2, ins[0]], None);
    ir0.add_output(m, "o0", 0, w1).unwrap();
    ir0.add_output(m, "o1", 0, w2).unwrap();
    ir0.set_arith_ports(
        m,
        DpRegionId::new(0),
        vec![
            (sc_db::Role::Row(0, 0), z1),
            (sc_db::Role::Row(0, 1), z2),
            (sc_db::Role::RData(0), y1),
            (sc_db::Role::RData(1), y2),
        ],
    );
    let mut ir = ir0.clone();
    let r = run("strash", &mut ir, &opts()).unwrap();
    assert_eq!(region_gates(&ir, m), 4);
    assert!(
        gates(&ir, m) < gates(&ir0, m),
        "the logic around it is optimised"
    );
    assert!(
        r.diags.iter().any(|d| d.code().as_str() == "SYN0920"
            && d.message == "1 array region (4 gates) keep their logic"),
        "{:?}",
        r.diags
    );
    assert!(equal(&ir0, &ir, m));
}

#[test]
fn without_region_cuts_an_array_region_has_its_own_note() {
    let (ir0, m) = array_stage();
    let (arith, _, _) = marked_stage();
    let o = LogicOptOpts {
        region_cuts: false,
        ..opts()
    };
    let mut ir = ir0.clone();
    let r = run("strash", &mut ir, &o).unwrap();
    let codes: Vec<&str> = r.diags.iter().map(|d| d.code().as_str()).collect();
    assert!(codes.contains(&"SYN0922"), "{codes:?}");
    assert!(!codes.contains(&"SYN0919"), "{codes:?}");
    // The array jobs run here, so the note that they keep their logic would be false.
    assert!(!codes.contains(&"SYN0920"), "{codes:?}");
    let msg = r
        .diags
        .iter()
        .find(|d| d.code().as_str() == "SYN0922")
        .unwrap();
    assert!(
        msg.message.contains("module top has array regions"),
        "{}",
        msg.message
    );
    // The same module marked as an adder keeps the note of the adders.
    let mut ir2 = arith;
    let r2 = run("strash", &mut ir2, &o).unwrap();
    let codes2: Vec<&str> = r2.diags.iter().map(|d| d.code().as_str()).collect();
    assert!(
        codes2.contains(&"SYN0919") && !codes2.contains(&"SYN0922"),
        "{codes2:?}"
    );
    let _ = m;
}

#[test]
fn role_literals_are_job_boundaries_without_region_cuts() {
    // Without region cuts the whole module is one job. The sum nodes feed other gates of the
    // job only through `w1` and `w2`, so only the role makes the second copy an output.
    let (ir, m, [z1, z2]) = marked_stage();
    let parts = sc_synth::logic_opt::job_parts(&ir, m, false, 1_000);
    assert_eq!(parts.len(), 1);
    let outs: Vec<u32> = parts[0]
        .spec
        .outputs
        .iter()
        .map(|l| l.node().raw())
        .collect();
    assert!(outs.contains(&z1.node().raw()) && outs.contains(&z2.node().raw()));
    // Without the roles the sums are inner gates of the one job.
    let (mut plain, _) = two_stage();
    plain.set_arith_ports(m, DpRegionId::new(0), Vec::new());
    let parts = sc_synth::logic_opt::job_parts(&plain, m, false, 1_000);
    let outs: Vec<u32> = parts[0]
        .spec
        .outputs
        .iter()
        .map(|l| l.node().raw())
        .collect();
    assert!(!outs.contains(&z1.node().raw()));
    // The roles of `ir` make the cut keep them, so no job holds one as an inner gate.
    let marked = sc_synth::logic_opt::job_parts(&ir, m, false, 1_000);
    assert!(sc_synth::logic_opt::jobs::dropped_role(&ir, &marked[0]).is_none());
}

#[test]
fn a_job_that_holds_a_role_as_an_inner_gate_is_refused_with_syn0917() {
    let (ir, m, [z1, _]) = marked_stage();
    let mut parts = sc_synth::logic_opt::job_parts(&ir, m, false, 1_000);
    assert!(sc_synth::logic_opt::jobs::dropped_role(&ir, &parts[0]).is_none());
    // A cut that lost the role as an output leaves the signal inside the job.
    parts[0].spec.outputs.retain(|l| l.node() != z1.node());
    // `z1` still feeds `w1`, so it is inner, not an input.
    let d = sc_synth::logic_opt::jobs::dropped_role(&ir, &parts[0]).expect("a refusal");
    assert_eq!(d.code().as_str(), "SYN0917");
    assert!(d.message.contains("Sum(0)"), "{}", d.message);
    assert_eq!(
        d.message,
        format!(
            "a job of module {} holds the Sum(0) signal of the arithmetic region {} as an inner gate; the job keeps its logic",
            ir.module_name(m),
            DpRegionId::new(0)
        )
    );
}

#[test]
fn the_marked_job_runs_the_current_script_alone() {
    let (ir0, ..) = marked_stage();
    // The `sweep` worker answers only the current script followed by the sweeping script. The
    // marked job asks for the current script alone, whatever `recipes` says, which it refuses.
    let o = LogicOptOpts {
        recipes: 2,
        ..opts()
    };
    let mut ir = ir0.clone();
    let err = run("sweep", &mut ir, &o).unwrap_err();
    assert!(
        err.iter().any(|d| d.code().as_str() == "SYN0201"),
        "{err:?}"
    );
    // A design without marks gets both scripts.
    let (plain, _) = two_stage();
    let mut ir = plain.clone();
    assert!(run("sweep", &mut ir, &o).is_ok());
}

#[test]
fn a_marked_module_gives_the_same_result_at_any_thread_count() {
    // The jobs of the regions, the epochs around them, the own-job script and the splice of
    // their answers do not depend on the thread count; the roles and the tags come out the same.
    let (ir0, m, _) = marked_stage();
    let rig = Rig::new("strash");
    let snap = determinism_check(|| {
        let mut ir = ir0.clone();
        let r = logic_opt(&mut ir, &rig.env(), match_lib(), &opts()).unwrap();
        let names = r.jobs.iter().map(|j| j.name.clone()).collect();
        let tags: Vec<_> = ir
            .nodes_of(m)
            .into_iter()
            .map(|n| ir.node_dp_region(n))
            .collect();
        let roles = ir.arith_ports(m, DpRegionId::new(0)).to_vec();
        Snap(ir, names, format!("{tags:?} {roles:?} {:?}", r.splice))
    });
    assert_ne!(snap.1.len(), 0);
    assert!(snap.2.contains("Sum(1)"), "{}", snap.2);
}

#[test]
fn without_region_cuts_the_marked_gates_lose_their_tag_with_a_note() {
    let (ir0, m, _) = marked_stage();
    let off = LogicOptOpts {
        region_cuts: false,
        ..opts()
    };
    let mut ir = ir0.clone();
    let r = run("strash", &mut ir, &off).unwrap();
    let notes: Vec<_> = r
        .diags
        .iter()
        .filter(|d| d.code().as_str() == "SYN0919")
        .collect();
    assert_eq!(notes.len(), 1, "{:?}", r.diags);
    assert_eq!(
        notes[0].message,
        format!(
            "module {} has arithmetic regions and logic_opt.region_cuts is off: the gates that the jobs rebuild lose their region tag",
            ir.module_name(m)
        )
    );
    // The roles stay; the rebuilt gates carry no tag.
    assert_eq!(ir.arith_ports(m, DpRegionId::new(0)).len(), 4);
    let tagged = ir
        .nodes_of(m)
        .into_iter()
        .filter(|&n| ir.node_dp_region(n) == Some(DpRegionId::new(0)) && ir.is_alive(n))
        .count();
    let before = ir0
        .nodes_of(m)
        .into_iter()
        .filter(|&n| ir0.node_dp_region(n) == Some(DpRegionId::new(0)))
        .count();
    assert!(tagged < before, "{tagged} tagged of {before}");
    // With the region cuts on there is no note and the tag stays.
    let mut ir = ir0.clone();
    let r = run("strash", &mut ir, &opts()).unwrap();
    assert!(r.diags.iter().all(|d| d.code().as_str() != "SYN0919"));
    let keep = LogicOptOpts {
        keep_mux: true,
        ..opts()
    };
    let mut ir = ir0;
    let r = run("strash", &mut ir, &keep).unwrap();
    assert!(r.diags.iter().all(|d| d.code().as_str() != "SYN0919"));
    assert!(
        ir.nodes_of(m)
            .into_iter()
            .any(|n| ir.node_dp_region(n) == Some(DpRegionId::new(0)) && ir.is_alive(n))
    );
}

#[test]
fn a_role_on_an_input_or_register_is_never_a_dropped_role() {
    // The operand roles of `marked_stage` are primary inputs: even when a window lists no
    // inputs for its job, an answer cannot drop them, so the cut is not refused for them.
    let (ir, m, _) = marked_stage();
    let mut parts = sc_synth::logic_opt::job_parts(&ir, m, false, 1_000);
    parts[0].spec.inputs.clear();
    assert!(sc_synth::logic_opt::jobs::dropped_role(&ir, &parts[0]).is_none());
}

/// The untagged logic feeds the marked region and reads it: `t = a & b` (untagged), the region
/// `u = t & c`, `w = u ^ a`, and `z = w & b` (untagged). Without the epochs the untagged gates
/// and the region read each other and make one job.
fn sandwich(marked: bool) -> (BitIr, BModuleId, DpRegionId) {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let a = ir.add_input(m, "a", 0).unwrap();
    let b = ir.add_input(m, "b", 0).unwrap();
    let c = ir.add_input(m, "c", 0).unwrap();
    let r0 = DpRegionId::new(0);
    let t = ir.and(m, a, b, None).unwrap();
    let u = ir.and(m, t, c, Some(r0)).unwrap();
    let w = ir.xor(m, u, a, Some(r0)).unwrap();
    let z = ir.and(m, w, b, None).unwrap();
    ir.add_output(m, "z", 0, z).unwrap();
    if marked {
        ir.set_arith_ports(
            m,
            r0,
            vec![(sc_db::Role::A(0), t), (sc_db::Role::Sum(0), w)],
        );
    }
    (ir, m, r0)
}

#[test]
fn a_marked_region_that_the_untagged_logic_feeds_and_reads_is_a_job_of_its_own() {
    let (ir, m, r0) = sandwich(true);
    let parts = sc_synth::logic_opt::job_parts(&ir, m, true, 1_000);
    let own: Vec<_> = parts.iter().filter(|p| p.spec.region == Some(r0)).collect();
    assert_eq!(own.len(), 1, "{parts:#?}");
    // The untagged gates before and after are two other jobs, in epochs 0 and 1.
    assert_eq!(parts.len(), 3, "{parts:#?}");
    assert!(sc_synth::logic_opt::jobs::is_marked(&ir, &own[0].spec));
    // The jobs splice in order: the consumer of the region first.
    let epochs: Vec<u32> = parts.iter().map(|p| p.epoch).collect();
    assert_eq!(epochs, vec![1, 1, 0], "{parts:#?}");
    // An unmarked region is not cut out: the loop makes one job without a tag.
    let (plain, m2, r) = sandwich(false);
    let parts = sc_synth::logic_opt::job_parts(&plain, m2, true, 1_000);
    assert!(parts.iter().all(|p| p.spec.region != Some(r)), "{parts:#?}");
    assert_eq!(parts.len(), 1);
}

#[test]
fn the_answers_of_the_jobs_of_a_sandwiched_region_equal_the_circuit() {
    let (ir0, m, _) = sandwich(true);
    let mut ir = ir0.clone();
    let r = run("strash", &mut ir, &opts()).unwrap();
    assert!(
        r.diags.iter().all(|d| d.severity() == Severity::Note),
        "{:?}",
        r.diags
    );
    assert!(equal(&ir0, &ir, m));
    assert_eq!(sc_synth::arith::lost_regions(&ir).len(), 0);
}

// ---- the native engine --------------------------------------------------------------------------

fn native_opts(recipes: u32) -> LogicOptOpts {
    LogicOptOpts {
        recipes,
        engine: sc_synth::Engine::Native,
        ..opts()
    }
}

#[test]
fn the_native_steps_are_the_script_of_the_worker() {
    use sc_synth::logic_opt::native::STEPS;
    let text: Vec<&str> = STEPS.iter().map(|s| s.command()).collect();
    assert_eq!(format!("strash; {}", text.join("; ")), RECIPE_A);
}

#[test]
fn the_native_engine_splices_a_job_equal_to_the_original() {
    let (ir0, m) = duplicated();
    let mut ir = ir0.clone();
    let r = run("copy", &mut ir, &native_opts(1)).unwrap();
    assert!(r.diags.is_empty(), "{:?}", r.diags);
    assert_eq!(r.count(JobStatus::Accepted), 1);
    assert_eq!(gates(&ir, m), 2);
    assert!(equal(&ir0, &ir, m));
}

#[test]
fn the_native_engine_names_the_command_it_leaves_out() {
    let (ir0, m, _) = multiplier_ir(4);
    let mut ir = ir0.clone();
    let o = LogicOptOpts {
        check: AnswerCheck::Prove,
        ..native_opts(2)
    };
    let r = run("copy", &mut ir, &o).unwrap();
    let note = r.diags.iter().find(|d| d.code().as_str() == "SYN0224");
    assert!(
        note.is_some_and(|d| d.message.contains("&dc2")),
        "{:?}",
        r.diags
    );
    assert!(equal(&ir0, &ir, m));
    let mut ir = ir0.clone();
    let w = LogicOptOpts {
        recipes: 2,
        ..opts()
    };
    let r = run("sweep", &mut ir, &w).unwrap();
    assert!(r.diags.iter().all(|d| d.code().as_str() != "SYN0224"));
}

#[test]
fn the_native_engine_is_the_same_at_1_8_and_16_threads() {
    let (ir0, m) = doubled_trees(6, 120);
    let rig = Rig::new("copy");
    let run_with = |threads: usize| {
        run_at(threads, || {
            let mut ir = ir0.clone();
            let r = logic_opt(&mut ir, &rig.env(), match_lib(), &native_opts(2)).unwrap();
            let names = r.jobs.iter().map(|j| j.name.clone()).collect();
            Snap(ir, names, format!("{:?} {:?}", r.splice, r.after))
        })
        .unwrap()
    };
    let one = run_with(1);
    assert!(gates(&one.0, m) < gates(&ir0, m), "nothing was spliced");
    for threads in [8, 16] {
        assert_eq!(one, run_with(threads), "{threads} threads");
    }
}

/// The conversion keeps every output, complemented or not, and every input.
#[test]
fn the_conversion_keeps_the_function_of_every_output() {
    use sc_synth::logic_opt::native::{job_of_xag, xag_of_job};
    let (ir, m, _) = multiplier_ir(3);
    let spec = &jobs(&ir, m, true)[0];
    let (job, _) = export_job(&ir, spec).unwrap();
    let x = xag_of_job(&job).unwrap();
    let back = job_of_xag(&x);
    assert_eq!(back.inputs.len(), job.inputs.len());
    assert_eq!(back.outputs.len(), job.outputs.len());
    let y = xag_of_job(&back).unwrap();
    let n = x.num_inputs() as usize;
    assert!(n <= 12);
    let words = (1usize << n).div_ceil(64).max(1);
    let pats: Vec<Vec<u64>> = (0..n)
        .map(|i| {
            (0..words)
                .map(|w| {
                    (0..64u64).fold(0u64, |a, b| {
                        let row = (w as u64) * 64 + b;
                        a | (((row >> i) & 1) << b)
                    })
                })
                .collect()
        })
        .collect();
    assert_eq!(x.simulate(&pats), y.simulate(&pats));
    let mut z = sc_logic::Xag::new(2);
    let (a, b) = (z.input(0), z.input(1));
    let g = z.and(a, b);
    z.add_output(g.not());
    z.add_output(a.not());
    let again = xag_of_job(&job_of_xag(&z)).unwrap();
    let p = vec![vec![0b1100u64], vec![0b1010u64]];
    assert_eq!(z.simulate(&p), again.simulate(&p));
}
