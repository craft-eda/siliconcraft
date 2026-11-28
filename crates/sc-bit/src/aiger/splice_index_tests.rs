//! Tests of the indexed splice: it gives the module, the stats and the literals of
//! `splice_job_lits`, and it costs by the job and its readers.
#![allow(
    clippy::many_single_char_names,
    reason = "literals and ids read best as a, b, c, m, n"
)]

use super::*;
use crate::ir::UseIndex;
use crate::*;

/// The scope tree of the fixtures: 0 is the root of 1 and 2, 2 of 3, 4 and 5.
const TREE: [u32; 6] = [u32::MAX, 0, 0, 2, 2, 2];

/// A small deterministic generator, so that a failing case repeats.
struct Lcg(u64);

impl Lcg {
    fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        self.0 >> 33
    }
    fn below(&mut self, n: usize) -> usize {
        usize::try_from(self.next()).unwrap() % n
    }
    fn flip(&mut self) -> bool {
        self.next() & 1 == 1
    }
}

/// Everything a splice can change, as text: the nodes (live or not) with operands, module,
/// region and origin, the port drivers and the flops.
fn snapshot(ir: &BitIr) -> Vec<String> {
    let mut out = Vec::new();
    for i in 0..ir.node_count() {
        let n = NodeId::new(i);
        let f = if matches!(ir.node_kind(n), NodeKind::And | NodeKind::Xor) {
            let f = ir.fanins(n);
            format!("{} {}", f[0].raw(), f[1].raw())
        } else {
            String::new()
        };
        out.push(format!(
            "{i} {} {:?} {f} {:?} {:?} {}",
            ir.is_alive(n),
            ir.node_kind(n),
            ir.node_module(n),
            ir.node_dp_region(n),
            ir.node_origin(n)
        ));
    }
    for m in ir.modules() {
        for p in ir.ports_of(m) {
            out.push(format!("port {p:?} {}", ir.port_info(p).driver));
        }
    }
    out
}

/// A design of two layers in one module: the gates of `a` read inputs and earlier gates of
/// `a`; the gates of `b` read inputs, gates of `a` and earlier gates of `b`. Gates of both
/// layers feed ports, and one flop. Returns the two jobs, the one that reads the other first.
#[allow(
    clippy::too_many_lines,
    reason = "one fixture: build, then cut the jobs"
)]
fn layered(g: &mut Lcg, pad: usize) -> (BitIr, Vec<JobSpec>) {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    ir.set_module_scopes(m, 6).unwrap();
    let ins: Vec<Lit> = (0..5)
        .map(|k| ir.add_input(m, &format!("i{k}"), 0).unwrap())
        .collect();
    let clk = ir.add_input(m, "clk", 0).unwrap();
    let gate = |ir: &mut BitIr, g: &mut Lcg, pool: &[Lit]| -> Lit {
        let x = pool[g.below(pool.len())];
        let y = pool[g.below(pool.len())];
        let x = if g.flip() { x.not() } else { x };
        let y = if g.flip() { y.not() } else { y };
        if g.flip() {
            ir.xor(m, x, y, None).unwrap()
        } else {
            ir.and(m, x, y, None).unwrap()
        }
    };
    let mut pool: Vec<Lit> = ins.clone();
    let mut a_gates: Vec<Lit> = Vec::new();
    for _ in 0..(3 + g.below(8)) {
        let l = gate(&mut ir, g, &pool);
        pool.push(l);
        a_gates.push(l);
    }
    let mut b_gates: Vec<Lit> = Vec::new();
    for _ in 0..(3 + g.below(8)) {
        let l = gate(&mut ir, g, &pool);
        pool.push(l);
        b_gates.push(l);
    }
    // Padding that no job reads: the splice must not look at it.
    let mut chain = ins[0];
    for _ in 0..pad {
        chain = ir.xor(m, chain, ins[1], None).unwrap();
        chain = ir.and(m, chain, ins[2].not(), None).unwrap();
    }
    ir.add_output(m, "pad", 0, chain).unwrap();
    for l in a_gates.iter().chain(&b_gates) {
        let o = u32::try_from(g.below(6)).unwrap();
        ir.set_node_origin(l.node(), o).unwrap();
    }
    let all: Vec<Lit> = a_gates.iter().chain(&b_gates).copied().collect();
    for k in 0..4 {
        let l = all[g.below(all.len())];
        ir.add_output(m, "o", k, if g.flip() { l.not() } else { l })
            .unwrap();
    }
    let (seq, _q) = ir
        .dff(
            m,
            DffSpec {
                clk,
                d: Lit::FALSE,
                en: None,
                async_ctrl: None,
                sync_ctrl: None,
            },
            "q",
            None,
        )
        .unwrap();
    ir.set_seq_data(seq, all[g.below(all.len())]).unwrap();
    // The jobs: the inputs of a layer are what its gates read outside it; the outputs are
    // its gates that something outside it reads.
    let job = |ir: &BitIr, layer: &[Lit]| -> Option<JobSpec> {
        let mine: std::collections::BTreeSet<u32> = layer.iter().map(|l| l.node().raw()).collect();
        let mut inputs = std::collections::BTreeSet::new();
        for l in layer {
            for f in ir.fanins(l.node()) {
                if !mine.contains(&f.node().raw()) {
                    inputs.insert(f.node().raw());
                }
            }
        }
        let mut read_out = std::collections::BTreeSet::new();
        for &n in &mine {
            let node = NodeId::new(n);
            // Read by a gate outside the layer, a port or the flop.
            let outside_gate = (0..ir.node_count()).any(|i| {
                let r = NodeId::new(i);
                ir.is_alive(r)
                    && !mine.contains(&i)
                    && matches!(ir.node_kind(r), NodeKind::And | NodeKind::Xor)
                    && ir.fanins(r).iter().any(|f| f.node() == node)
            });
            let port = ir.ports_of(m).into_iter().any(|p| {
                ir.port_info(p).driver >> 1 == n && ir.port_info(p).dir == BitPortDir::Out
            });
            let flop = ir.seq_info(SeqId::new(0)).data.node() == node;
            if outside_gate || port || flop {
                read_out.insert(n);
            }
        }
        if read_out.is_empty() {
            return None;
        }
        Some(JobSpec {
            module: m,
            region: None,
            inputs: inputs
                .into_iter()
                .map(|n| Lit::new(NodeId::new(n), false))
                .collect(),
            outputs: read_out
                .into_iter()
                .map(|n| Lit::new(NodeId::new(n), false))
                .collect(),
        })
    };
    // The reading layer first, as the pass orders its jobs.
    let jobs = [job(&ir, &b_gates), job(&ir, &a_gates)]
        .into_iter()
        .flatten()
        .collect();
    (ir, jobs)
}

/// A random answer of the shape of a job: any function of its inputs.
fn answer(g: &mut Lcg, job: &JobSpec) -> Aig {
    let n_in = u32::try_from(job.inputs.len()).unwrap();
    let k = g.below(7);
    let mut ands = Vec::new();
    for i in 0..k {
        let vars = usize::try_from(n_in).unwrap() + i + 1;
        let pick = |g: &mut Lcg| u32::try_from(2 * g.below(vars) + usize::from(g.flip())).unwrap();
        let (a, b) = (pick(g), pick(g));
        ands.push((a.max(b), a.min(b)));
    }
    let vars = usize::try_from(n_in).unwrap() + k + 1;
    let outs: Vec<u32> = (0..job.outputs.len())
        .map(|_| u32::try_from(2 * g.below(vars) + usize::from(g.flip())).unwrap())
        .collect();
    aig_of(n_in, &ands, &outs)
}

fn aig_of(n_in: u32, ands: &[(u32, u32)], outputs: &[u32]) -> Aig {
    Aig {
        max_var: n_in + u32::try_from(ands.len()).unwrap(),
        inputs: (1..=n_in).map(|v| 2 * v).collect(),
        ands: ands
            .iter()
            .enumerate()
            .map(|(k, &(rhs0, rhs1))| AigAnd {
                lhs: 2 * (n_in + 1 + u32::try_from(k).unwrap()),
                rhs0,
                rhs1,
            })
            .collect(),
        outputs: outputs.to_vec(),
        ..Aig::default()
    }
}

/// Splices the jobs in order with the calls of `splice_job_lits` on one copy and with the
/// indexed splice on another. Returns the two designs' snapshots and the results.
fn both(
    ir: &BitIr,
    jobs: &[JobSpec],
    answers: &[Aig],
    parts: u32,
) -> (Vec<String>, Vec<String>, bool) {
    let mut old = ir.clone();
    let mut old_res = Vec::new();
    for (j, a) in jobs.iter().zip(answers) {
        old_res.push(splice_job_lits(&mut old, j, a, &ParentRows(&TREE)));
    }
    let mut new = ir.clone();
    let prepared: Vec<Option<Prepared>> = jobs
        .iter()
        .zip(answers)
        .map(|(j, a)| prepare_splice(ir, j, a, &ParentRows(&TREE)))
        .collect();
    let tracked = jobs
        .iter()
        .zip(&prepared)
        .filter_map(|(j, p)| p.as_ref().map(|p| p.tracked(j)))
        .flatten();
    let mut idx = UseIndex::new(tracked);
    for p in 0..parts {
        let h = idx.scan_part(&new, p, parts);
        idx.absorb(h);
    }
    let mut fell = false;
    for ((j, a), (p, o)) in jobs.iter().zip(answers).zip(prepared.iter().zip(&old_res)) {
        let r = splice_prepared(&mut new, &mut idx, j, a, p.as_ref(), &ParentRows(&TREE));
        match (&r, o) {
            (Ok((s, l, f)), Ok((os, ol))) => {
                assert_eq!((s, l), (os, ol));
                fell |= *f;
            }
            (Err(e), Err(oe)) => {
                assert_eq!(e.message, oe.message);
                // The refusal of a dead input comes from the whole-design path.
                fell = true;
            }
            _ => panic!("old {o:?}, new {r:?}"),
        }
    }
    (snapshot(&old), snapshot(&new), fell)
}

#[test]
fn indexed_splice_equals_the_old_splice_on_random_jobs() {
    let mut g = Lcg(0x5eed_1189);
    let mut spliced = 0;
    for case in 0..300 {
        let (ir, jobs) = layered(&mut g, 0);
        let answers: Vec<Aig> = jobs.iter().map(|j| answer(&mut g, j)).collect();
        let (old, new, fell) = both(&ir, &jobs, &answers, 1 + case % 5);
        assert_eq!(old, new, "case {case}");
        assert!(!fell, "case {case} fell back to the whole-design splice");
        spliced += jobs.len();
    }
    assert!(spliced > 400, "{spliced} jobs");
}

#[test]
fn scan_parts_give_the_same_readers() {
    let mut g = Lcg(0xabc);
    let (ir, jobs) = layered(&mut g, 50);
    let answers: Vec<Aig> = jobs.iter().map(|j| answer(&mut g, j)).collect();
    let tracked: Vec<NodeId> = jobs
        .iter()
        .zip(&answers)
        .filter_map(|(j, a)| prepare_splice(&ir, j, a, &FlatScopes).map(|p| p.tracked(j)))
        .flatten()
        .collect();
    let read = |parts: u32| {
        let mut idx = UseIndex::new(tracked.iter().copied());
        for p in 0..parts {
            let h = idx.scan_part(&ir, p, parts);
            idx.absorb(h);
        }
        let mut v: Vec<(u32, Vec<String>)> = tracked
            .iter()
            .map(|n| {
                (
                    n.raw(),
                    idx.readers(&ir, n.raw())
                        .iter()
                        .map(|s| format!("{s:?}"))
                        .collect(),
                )
            })
            .collect();
        v.sort();
        v
    };
    let one = read(1);
    assert!(one.iter().any(|(_, r)| !r.is_empty()));
    for parts in [2, 7, 8, 16, 1000] {
        assert_eq!(one, read(parts), "{parts} parts");
    }
}

/// The cost of splicing one job, in slots scanned and list entries read, next to `pad`
/// gates that nothing of the job reads.
fn cost(pad: usize) -> (u64, u64, usize) {
    let mut g = Lcg(7);
    let (mut ir, jobs) = layered(&mut g, pad);
    let job = jobs.last().unwrap().clone();
    let answer = answer(&mut Lcg(3), &job);
    let prep = prepare_splice(&ir, &job, &answer, &FlatScopes).unwrap();
    let mut idx = UseIndex::new(prep.tracked(&job));
    ir.set_probes(Probes::counting());
    idx.scan(&ir);
    let (s0, e0) = (ir.probes().slots.get(), ir.probes().entries.get());
    // The counters count: the scan of the whole design visited its slots.
    assert!(s0 >= pad as u64, "{s0} slots scanned next to {pad} gates");
    splice_prepared(&mut ir, &mut idx, &job, &answer, Some(&prep), &FlatScopes).unwrap();
    (
        ir.probes().slots.get() - s0,
        ir.probes().entries.get() - e0,
        idx.tracked(),
    )
}

#[test]
fn a_splice_touches_only_its_job_and_its_readers() {
    let (slots_small, entries_small, tracked_small) = cost(0);
    let (slots_large, entries_large, tracked_large) = cost(20_000);
    assert_eq!(slots_small, 0, "the splice scanned the design");
    assert_eq!(slots_large, 0, "the splice scanned the design");
    assert!(entries_small > 0);
    assert_eq!(
        (entries_small, tracked_small),
        (entries_large, tracked_large),
        "the cost followed the design"
    );
}

#[test]
fn indexed_splice_takes_an_output_listed_twice_as_the_calls_in_order_do() {
    let mut g = Lcg(11);
    let (ir, jobs) = layered(&mut g, 0);
    let mut job = jobs.last().unwrap().clone();
    let o = job.outputs[0];
    job.outputs = vec![o, o.not()];
    let n_in = u32::try_from(job.inputs.len()).unwrap();
    let aig = aig_of(n_in, &[(4, 2)], &[2 * (n_in + 1), 2 * (n_in + 1) + 1]);
    let (old, new, fell) = both(&ir, &[job], &[aig], 3);
    assert_eq!(old, new);
    assert!(!fell);
}

#[test]
fn a_job_whose_input_died_takes_the_whole_design_path_and_gives_the_same_module() {
    let mut fell_any = false;
    for seed in 0..40 {
        let mut g = Lcg(seed);
        let (ir, jobs) = layered(&mut g, 0);
        if jobs.len() != 2 {
            continue;
        }
        // The jobs the other way round: the reader splices after its source, whose input died.
        let rev = vec![jobs[1].clone(), jobs[0].clone()];
        let answers: Vec<Aig> = rev.iter().map(|j| answer(&mut g, j)).collect();
        let (old, new, fell) = both(&ir, &rev, &answers, 2);
        assert_eq!(old, new, "seed {seed}");
        fell_any |= fell;
    }
    assert!(fell_any, "no seed ran the whole-design path");
}
