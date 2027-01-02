//! The generic rewrite driver on a toy target: the layouts, the claims, the dirty seeding and
//! the determinism of the rounds. The toy is a DAG of gates with outputs; a site is a gate that
//! may be replaced by an existing node, and its gain is the size of its MFFC.

#![allow(
    clippy::unwrap_used,
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::many_single_char_names,
    clippy::trivially_copy_pass_by_ref,
    reason = "a toy target of a test: node numbers are small, names are short"
)]

use std::collections::BTreeMap;

use craft_api::diag::Diagnostic;
use craft_api::live::Live;
use craft_kernel::run_at;
use craft_pass::rewrite::{
    ClaimIndex, Edits, Footprint, Gain, Generator, Layout, Priority, RoundCfg, RoundOut, Seeding,
    Step, Target, dirty_nodes, drive, run_round,
};

#[derive(Clone, Debug)]
struct Node {
    fanins: Vec<u32>,
    alive: bool,
    /// The MFFC size a rewrite needs; 0 for a node that is no site.
    threshold: usize,
    /// The node that replaces this one (0, the constant, by default).
    with: u32,
}

#[derive(Clone, Debug)]
struct Toy {
    nodes: Vec<Node>,
    /// The nodes the outputs read, one entry per read.
    outs: Vec<u32>,
    pending: Vec<u32>,
    refs: Vec<u32>,
    swept: Vec<u32>,
}

struct Window {
    t: u32,
    mffc: Vec<u32>,
    threshold: usize,
    with: u32,
}

struct Spliced {
    t: u32,
    readers: Vec<u32>,
    mffc: Vec<u32>,
}

impl Toy {
    fn new(n: usize) -> Toy {
        let mut nodes = vec![Node {
            fanins: vec![],
            alive: true,
            threshold: 0,
            with: 0,
        }];
        for _ in 1..n {
            nodes.push(Node {
                fanins: vec![],
                alive: true,
                threshold: 0,
                with: 0,
            });
        }
        Toy {
            nodes,
            outs: vec![],
            pending: vec![],
            refs: vec![],
            swept: vec![],
        }
    }

    fn gate(&mut self, id: u32, fanins: &[u32]) {
        self.nodes[id as usize].fanins = fanins.to_vec();
    }

    fn site(&mut self, id: u32, threshold: usize, with: u32) {
        self.nodes[id as usize].threshold = threshold;
        self.nodes[id as usize].with = with;
    }

    fn compute_refs(&mut self) {
        let mut refs = vec![0u32; self.nodes.len()];
        for n in self.nodes.iter().filter(|n| n.alive) {
            for &f in &n.fanins {
                refs[f as usize] += 1;
            }
        }
        for &o in &self.outs {
            refs[o as usize] += 1;
        }
        self.refs = refs;
    }

    /// The MFFC of `t` when `with` is to replace it: `with` keeps what it reads.
    fn mffc(&self, t: u32, with: u32) -> Vec<u32> {
        let mut local: BTreeMap<u32, u32> = BTreeMap::new();
        if with != 0 {
            local.insert(with, self.refs[with as usize] + 1);
        }
        let mut out = vec![t];
        let mut stack = vec![t];
        while let Some(n) = stack.pop() {
            for &f in &self.nodes[n as usize].fanins {
                if f == 0 {
                    continue;
                }
                let c = local.entry(f).or_insert(self.refs[f as usize]);
                *c -= 1;
                if *c == 0 {
                    out.push(f);
                    stack.push(f);
                }
            }
        }
        out.sort_unstable();
        out
    }

    fn tfi_has(&self, from: u32, target: u32) -> bool {
        let mut stack = vec![from];
        let mut seen = vec![false; self.nodes.len()];
        while let Some(n) = stack.pop() {
            if n == target {
                return true;
            }
            if std::mem::replace(&mut seen[n as usize], true) {
                continue;
            }
            stack.extend(self.nodes[n as usize].fanins.iter().copied());
        }
        false
    }

    fn alive(&self) -> Vec<u32> {
        (0..self.nodes.len() as u32)
            .filter(|&i| self.nodes[i as usize].alive)
            .collect()
    }
}

impl Target for Toy {
    type Site = u32;
    type Window = Window;
    type Replacement = u32;
    type Spliced = Spliced;

    fn prepare(
        &mut self,
        _first: usize,
        sites: &[u32],
    ) -> Result<Vec<Option<Window>>, Vec<Diagnostic>> {
        self.compute_refs();
        Ok(sites
            .iter()
            .map(|&t| {
                let n = &self.nodes[t as usize];
                (n.alive && self.nodes[n.with as usize].alive).then(|| Window {
                    t,
                    mffc: self.mffc(t, n.with),
                    threshold: n.threshold,
                    with: n.with,
                })
            })
            .collect())
    }

    fn splice(&mut self, w: &Window, r: u32) -> Result<Option<Spliced>, Vec<Diagnostic>> {
        let mut readers = Vec::new();
        for i in 0..self.nodes.len() {
            if !self.nodes[i].alive {
                continue;
            }
            let mut hit = false;
            for f in &mut self.nodes[i].fanins {
                if *f == w.t {
                    *f = r;
                    hit = true;
                }
            }
            if hit {
                readers.push(i as u32);
            }
        }
        for o in &mut self.outs {
            if *o == w.t {
                *o = r;
            }
        }
        self.pending.extend(w.mffc.iter().copied());
        Ok(Some(Spliced {
            t: w.t,
            readers,
            mffc: w.mffc.clone(),
        }))
    }

    fn closes_cycle(&self, w: &Window, r: &u32) -> bool {
        self.tfi_has(*r, w.t)
    }

    fn end_round(&mut self) -> Result<(), Vec<Diagnostic>> {
        let mut p = std::mem::take(&mut self.pending);
        p.sort_unstable();
        let n = p.len();
        p.dedup();
        assert_eq!(n, p.len(), "a node is swept once");
        for &x in &p {
            assert!(self.nodes[x as usize].alive, "{x} is swept twice");
            self.nodes[x as usize].alive = false;
        }
        self.swept.extend(p);
        Ok(())
    }

    fn edits(&self, s: &Spliced, into: &mut Edits) {
        into.rewired.extend(s.readers.iter().copied());
        for &n in &s.mffc {
            for &f in &self.nodes[n as usize].fanins {
                if f != 0 && !s.mffc.contains(&f) {
                    into.fell.push(f);
                }
            }
        }
        let _ = s.t;
    }

    fn readers(&self, node: u32, out: &mut Vec<u32>) {
        for (i, n) in self.nodes.iter().enumerate() {
            if n.alive && n.fanins.contains(&node) {
                out.push(i as u32);
            }
        }
    }

    fn site_of(&self, node: u32) -> Option<u32> {
        let n = &self.nodes[node as usize];
        (n.alive && n.threshold > 0).then_some(node)
    }
}

struct Gen {
    layout: Layout,
    seeding: Seeding,
    levels: u32,
}

impl Generator<Toy> for Gen {
    fn layout(&self) -> Layout {
        self.layout
    }
    fn seeding(&self) -> Seeding {
        self.seeding
    }
    fn levels(&self) -> u32 {
        self.levels
    }
    fn seeds(
        &self,
        t: &mut Toy,
        dirty: Option<&[u32]>,
    ) -> Result<Vec<(u32, Priority)>, Vec<Diagnostic>> {
        let all: Vec<u32> = (0..t.nodes.len() as u32)
            .filter(|&i| t.nodes[i as usize].alive && t.nodes[i as usize].threshold > 0)
            .collect();
        Ok(match dirty {
            None => all,
            Some(d) => all.into_iter().filter(|x| d.contains(x)).collect(),
        }
        .into_iter()
        .map(|s| (s, Priority(0)))
        .collect())
    }
    fn rewrite(&self, _t: &Toy, w: &Window) -> Result<Option<(u32, Gain)>, Diagnostic> {
        Ok((w.mffc.len() >= w.threshold).then_some((w.with, Gain(w.mffc.len() as i64))))
    }
    fn footprint(&self, w: &Window, r: &u32, into: &mut Footprint) {
        if *r != 0 {
            into.reads.push(*r);
        }
        into.writes.extend(w.mffc.iter().copied());
    }
}

/// The rounds of `g` on `t` until a round splices nothing, and what each did.
fn rounds(t: &mut Toy, g: &Gen, cfg: &RoundCfg) -> Vec<RoundOut<u32>> {
    let live = Live::none();
    let mut outs = Vec::new();
    drive(20, g.seeding, |_, dirty| {
        let o = run_round(t, g, &live, dirty, cfg).unwrap();
        let go = o.spliced > 0 || o.conflicts + o.cycles > 0;
        let dirty = o.dirty.clone();
        outs.push(o);
        Ok::<_, Diagnostic>(if go {
            Step::Go(dirty)
        } else {
            Step::End {
                stop: "done",
                counted: false,
            }
        })
    })
    .unwrap();
    outs
}

fn make(layout: Layout, seeding: Seeding, levels: u32) -> Gen {
    Gen {
        layout,
        seeding,
        levels,
    }
}

/// `L` (1) is read by `R` (2) and `T` (3); `S` (4) reads `R`; both outputs are read. `T` is
/// replaced at once (threshold 1), `S` only when its MFFC holds three nodes.
fn lrs() -> Toy {
    let mut t = Toy::new(5);
    t.gate(2, &[1]);
    t.gate(3, &[1]);
    t.gate(4, &[2]);
    t.outs = vec![3, 4];
    t.site(3, 1, 0);
    t.site(4, 3, 0);
    t
}

#[test]
fn dirty_nodes_follow_rules_a_and_d() {
    // 1 -> 2 -> 4 -> 5 chain of readers; 1 is also read by 3.
    let readers = |n: u32, out: &mut Vec<u32>| match n {
        1 => out.extend([2, 3]),
        2 => out.push(4),
        4 => out.push(5),
        _ => {}
    };
    // (d): node 1 fell: its readers 2 and 3 and their fanout within one level.
    let e = Edits {
        fell: vec![1],
        ..Edits::default()
    };
    assert_eq!(dirty_nodes(&e, 0, &mut { readers }), vec![2, 3]);
    assert_eq!(dirty_nodes(&e, 1, &mut { readers }), vec![2, 3, 4]);
    assert_eq!(dirty_nodes(&e, 2, &mut { readers }), vec![2, 3, 4, 5]);
    // (a): a rewired reader with nothing new is a start, at level 0 too.
    let e = Edits {
        rewired: vec![4],
        ..Edits::default()
    };
    assert_eq!(dirty_nodes(&e, 0, &mut { readers }), vec![4]);
    assert_eq!(dirty_nodes(&e, 1, &mut { readers }), vec![4, 5]);
    // (a): a new node.
    let e = Edits {
        new: vec![2],
        ..Edits::default()
    };
    assert_eq!(dirty_nodes(&e, 1, &mut { readers }), vec![2, 4]);
    // The fanins of the fallen node are not dirty.
    let e = Edits {
        fell: vec![4],
        ..Edits::default()
    };
    assert_eq!(dirty_nodes(&e, 0, &mut { readers }), vec![5]);
}

#[test]
fn a_mffc_that_grows_is_found_in_the_next_round() {
    // Round 1: T goes (its MFFC is 1); S sees {S, R} only, because L is still read by T.
    // Round 2, seeded from the dirty sites: L fell, its remaining reader R is dirty and S,
    // above R, is one level up. S now holds {S, R, L}.
    let mut t = lrs();
    let g = make(Layout::Disjoint, Seeding::DirtyAfterFirst, 1);
    let outs = rounds(&mut t, &g, &RoundCfg::default());
    assert_eq!(outs[0].sites, 2);
    assert_eq!(outs[0].spliced, 1, "only T in round 1");
    assert_eq!(outs[0].dirty, vec![4], "S is dirty after round 1");
    assert_eq!(outs[1].sites, 1);
    assert_eq!(outs[1].spliced, 1, "S in round 2");
    assert_eq!(t.alive(), vec![0], "everything is swept");
}

#[test]
fn without_the_levels_the_root_above_the_reader_is_missed() {
    // k = 0: the dirty walk stops at R, which is no site, so S is never seeded again.
    let mut t = lrs();
    let g = make(Layout::Disjoint, Seeding::DirtyAfterFirst, 0);
    let outs = rounds(&mut t, &g, &RoundCfg::default());
    assert_eq!(outs[0].dirty, Vec::<u32>::new());
    assert!(t.alive().contains(&4), "S stays");
}

#[test]
fn whole_each_round_finds_it_too() {
    let mut t = lrs();
    let g = make(Layout::Disjoint, Seeding::WholeEachRound, 0);
    let outs = rounds(&mut t, &g, &RoundCfg::default());
    assert_eq!(outs[1].sites, 1, "S is seeded again from the whole target");
    assert_eq!(t.alive(), vec![0]);
}

/// Two windows share the leaf `d` (3) of their replacements: both are accepted.
#[test]
fn shared_reads_are_accepted() {
    let mut t = Toy::new(6);
    t.gate(4, &[]);
    t.gate(5, &[]);
    t.outs = vec![4, 5, 3];
    t.site(4, 1, 3);
    t.site(5, 1, 3);
    let g = make(Layout::Claims, Seeding::WholeEachRound, 0);
    let outs = rounds(&mut t, &g, &RoundCfg::default());
    assert_eq!(outs[0].spliced, 2);
    assert_eq!(outs[0].conflicts, 0);
    assert_eq!(t.outs, vec![3, 3, 3]);
}

/// A window whose replacement reads a node that an accepted window writes is dropped (the
/// later reads an earlier write), and a window that writes what an accepted one reads is
/// dropped (the later writes an earlier read). The larger gain goes first in both.
#[test]
fn claims_conflict_in_both_orders() {
    // Reads meet an earlier write: A (4) writes {4, 3} (gain 2), B (5) reads 3.
    let mut t = Toy::new(6);
    t.gate(4, &[3]);
    t.outs = vec![4, 5];
    t.site(4, 1, 0);
    t.site(5, 1, 3);
    let g = make(Layout::Claims, Seeding::DirtyAfterFirst, 0);
    let outs = rounds(&mut t, &g, &RoundCfg::default());
    assert_eq!(outs[0].spliced, 1);
    assert_eq!(outs[0].conflicts, 1);
    assert_eq!(outs[0].dirty, vec![5], "the dropped site is dirty (rule c)");
    assert_eq!(outs[1].sites, 1, "B is seeded again");
    assert_eq!(outs[1].windows, 0, "but 3 is gone, so B has no window");
    // Writes meet an earlier read: B (3) reads 4 and has gain 1, A (5, gain 2) reads leaf 3.
    let mut t = Toy::new(6);
    t.gate(5, &[4]);
    t.outs = vec![5, 3];
    t.site(5, 1, 3);
    t.site(3, 1, 0);
    let g = make(Layout::Claims, Seeding::DirtyAfterFirst, 0);
    let outs = rounds(&mut t, &g, &RoundCfg::default());
    assert_eq!(
        outs[0].conflicts, 1,
        "3 is written by one and read by the other"
    );
}

#[test]
fn the_larger_gain_goes_first_whatever_the_site() {
    // Site 4 (gain 2: {4, 3}) is the larger number; site 2 (gain 1) reads 3. In site order 2
    // would go first and 4, which writes what 2 reads, would be dropped.
    let mut t = Toy::new(5);
    t.gate(4, &[3]);
    t.outs = vec![4, 2];
    t.site(4, 1, 0);
    t.site(2, 1, 3);
    let g = make(Layout::Claims, Seeding::WholeEachRound, 0);
    let outs = rounds(&mut t, &g, &RoundCfg::default());
    assert_eq!(outs[0].spliced, 1);
    assert_eq!(outs[0].conflicts, 1);
    assert_eq!(t.outs, vec![0, 2], "4 is spliced, 2 is dropped");
}

#[test]
fn a_replacement_that_closes_a_cycle_is_dropped() {
    // 3 reads 2; replacing 2 by 3 would make 3 read itself through its readers.
    let mut t = Toy::new(4);
    t.gate(3, &[2]);
    t.outs = vec![3];
    t.site(2, 1, 3);
    let g = make(Layout::Claims, Seeding::DirtyAfterFirst, 0);
    let outs = rounds(&mut t, &g, &RoundCfg::default());
    assert_eq!(outs[0].cycles, 1);
    assert_eq!(outs[0].spliced, 0);
    assert_eq!(outs[0].dirty, vec![2]);
}

#[test]
fn the_claim_index_counts_what_it_holds() {
    let mut i = ClaimIndex::new();
    let mut f = Footprint {
        reads: vec![3, 1, 3],
        writes: vec![2, 2],
    };
    f.normalise();
    assert_eq!((f.reads.clone(), f.writes.clone()), (vec![1, 3], vec![2]));
    assert!(!i.conflicts(&f));
    i.accept(&f);
    assert_eq!((i.read_count(), i.write_count()), (2, 1));
    // Reads meeting reads do not conflict.
    assert!(!i.conflicts(&Footprint {
        reads: vec![1, 3],
        writes: vec![]
    }));
    assert!(i.conflicts(&Footprint {
        reads: vec![2],
        writes: vec![]
    }));
    assert!(i.conflicts(&Footprint {
        reads: vec![],
        writes: vec![3]
    }));
}

/// A random DAG with sites, from a seed.
fn random_toy(seed: u64, n: u32) -> Toy {
    let mut s = seed;
    let mut next = move || {
        s = s.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = s;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    };
    let mut t = Toy::new(n as usize);
    for id in 1..n {
        let a = (next() % u64::from(id)) as u32;
        let b = (next() % u64::from(id)) as u32;
        t.gate(id, &[a, b]);
        if next() % 3 == 0 {
            t.site(
                id,
                1 + (next() % 3) as usize,
                (next() % u64::from(id)) as u32,
            );
        }
        if next() % 5 == 0 {
            t.outs.push(id);
        }
    }
    t.outs.push(n - 1);
    t
}

fn result_of(
    layout: Layout,
    seeding: Seeding,
    claim_wave: usize,
    threads: usize,
) -> (Vec<u32>, Vec<u32>, usize) {
    run_at(threads, move || {
        let mut t = random_toy(7, 400);
        let g = make(layout, seeding, 2);
        let outs = rounds(&mut t, &g, &RoundCfg { claim_wave });
        (
            t.alive(),
            t.outs.clone(),
            outs.iter().map(|o| o.spliced).sum(),
        )
    })
    .unwrap()
}

#[test]
fn claims_rounds_are_the_same_at_any_thread_count() {
    for wave in [3usize, 40] {
        let one = result_of(Layout::Claims, Seeding::DirtyAfterFirst, wave, 1);
        assert!(one.2 > 0, "the random DAG has rewrites");
        for threads in [8, 16] {
            assert_eq!(
                result_of(Layout::Claims, Seeding::DirtyAfterFirst, wave, threads),
                one,
                "wave {wave}, {threads} threads"
            );
        }
    }
}

#[test]
fn a_wave_of_one_is_the_serial_reference() {
    // With one window per wave the round is the in-place loop: each window reads what the
    // earlier ones left.
    let a = result_of(Layout::Claims, Seeding::DirtyAfterFirst, 1, 1);
    let b = result_of(Layout::Claims, Seeding::DirtyAfterFirst, 1, 16);
    assert_eq!(a, b);
}

#[test]
fn disjoint_rounds_are_the_same_at_any_thread_count() {
    // Disjoint windows share nothing, so a wave of any size gives the same netlist. Sites of
    // this DAG that overlap are not disjoint, so the toy is built of independent pairs.
    let run = |threads: usize| {
        run_at(threads, || {
            let mut t = Toy::new(200);
            for i in 0..66u32 {
                let (a, b) = (1 + 3 * i, 2 + 3 * i);
                t.gate(b, &[a]);
                t.outs.push(b);
                t.site(b, 1, 0);
            }
            let g = make(Layout::Disjoint, Seeding::WholeEachRound, 0);
            let outs = rounds(&mut t, &g, &RoundCfg::default());
            (t.alive(), t.outs.clone(), outs[0].spliced)
        })
        .unwrap()
    };
    let one = run(1);
    assert_eq!(one.2, 66);
    assert_eq!(run(8), one);
    assert_eq!(run(16), one);
}

/// A target that edits its state in `splice`, as the Bit IR session does. Every window writes
/// the one shared node, so each wave can splice one window only; the others lose the claim and
/// come back in a later wave of the round.
struct Shared {
    /// The gain of each site.
    gains: Vec<i64>,
    /// The sites spliced, in the order of the splices.
    order: Vec<u32>,
    /// The calls of `prepare`: the waves.
    waves: usize,
}

impl Target for Shared {
    type Site = u32;
    type Window = u32;
    type Replacement = ();
    type Spliced = ();

    fn prepare(
        &mut self,
        _first: usize,
        sites: &[u32],
    ) -> Result<Vec<Option<u32>>, Vec<Diagnostic>> {
        self.waves += 1;
        // a round that does not end is a failure of the test, not a hang
        assert!(self.waves <= 50, "the round does not end");
        Ok(sites
            .iter()
            .map(|s| (!self.order.contains(s)).then_some(*s))
            .collect())
    }

    fn splice(&mut self, w: &u32, (): ()) -> Result<Option<()>, Vec<Diagnostic>> {
        self.order.push(*w);
        Ok(Some(()))
    }

    fn splices_in_place(&self) -> bool {
        true
    }
}

struct SharedGen;

impl Generator<Shared> for SharedGen {
    fn layout(&self) -> Layout {
        Layout::Claims
    }
    fn seeding(&self) -> Seeding {
        Seeding::WholeEachRound
    }
    fn seeds(
        &self,
        t: &mut Shared,
        _: Option<&[u32]>,
    ) -> Result<Vec<(u32, Priority)>, Vec<Diagnostic>> {
        Ok((0..t.gains.len() as u32)
            .map(|s| (s, Priority(0)))
            .collect())
    }
    fn rewrite(&self, t: &Shared, w: &u32) -> Result<Option<((), Gain)>, Diagnostic> {
        Ok(Some(((), Gain(t.gains[*w as usize]))))
    }
    fn footprint(&self, _w: &u32, _r: &(), into: &mut Footprint) {
        into.writes.push(0);
    }
}

fn shared_round(wave: usize) -> (RoundOut<u32>, Vec<u32>, usize) {
    let mut t = Shared {
        gains: vec![3, 5, 1, 4, 2],
        order: Vec::new(),
        waves: 0,
    };
    let o = run_round(
        &mut t,
        &SharedGen,
        &Live::none(),
        None,
        &RoundCfg { claim_wave: wave },
    )
    .unwrap();
    (o, t.order, t.waves)
}

/// Five windows write one node. Each wave splices the window of the largest gain and the others
/// are made again in a later wave, until none is left: the round ends, every site is spliced, in
/// the order of the gains, and the number of waves and windows follows from the wave size.
#[test]
fn a_target_that_splices_in_place_retries_the_sites_that_lose_a_claim() {
    // one wave of 100: 5 windows, 4 lose; then 4, 3, 2, 1
    let (o, order, waves) = shared_round(100);
    assert_eq!(order, vec![1, 3, 0, 4, 2]);
    assert_eq!(
        (o.sites, o.windows, o.spliced, o.conflicts, waves),
        (5, 15, 5, 10, 5)
    );
    assert_eq!(o.dirty, Vec::<u32>::new());
    // waves of 2: the claims are those of a wave, and the order is the same
    let (o, order, waves) = shared_round(2);
    assert_eq!(order, vec![1, 3, 0, 4, 2]);
    assert_eq!(
        (o.sites, o.windows, o.spliced, o.conflicts, waves),
        (5, 9, 5, 4, 5)
    );
}

/// A round of many waves opens each phase of the engine once, not once for each wave.
#[test]
fn a_round_of_many_waves_opens_each_phase_once() {
    use craft_api::live::testing::PhaseLog;
    let log = PhaseLog::default();
    let (o, waves) = log.record(|| {
        let live = Live::for_step(1, "s".into(), "t", &["rewrite", "check"], &[], &[]);
        let mut t = Shared {
            gains: vec![3, 5, 1, 4, 2],
            order: Vec::new(),
            waves: 0,
        };
        let o = run_round(&mut t, &SharedGen, &live, None, &RoundCfg { claim_wave: 1 }).unwrap();
        (o, t.waves)
    });
    assert_eq!((o.spliced, waves), (5, 5));
    assert_eq!(
        log.paths(),
        vec!["rewrite".to_string(), "check".to_string()]
    );
}
