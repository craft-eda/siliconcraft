//! The library of 4-input AIG subgraphs of the `dar` rewriting (ABC `&dc2`, `drw`) and its
//! evaluation against a [`Storage`].
//!
//! Source: ABC `src/opt/dar/darLib.c` (`Dar_LibRead`, `Dar_LibSetup`, `Dar_LibPrepare`,
//! `Dar_LibCutMatch`, `Dar_LibCutMarkMffc`, `Dar_LibEvalAssignNums`, `Dar_LibEval_rec`,
//! `Dar_LibEval`, `Dar_LibBuildClear_rec`, `Dar_LibBuildBest_rec`, `Dar_LibBuildBest`),
//! `darPrec.c` (`Dar_Truth4VarNPN`, `Dar_Permutations`) and the data of `darData.c` (here
//! `dar_data.rs`), `berkeley-abc/abc` at `bd23a971519f70b1a8dbb8d0a2c0574eeb69af69`. The method
//! is Mishchenko, Chatterjee and Brayton, "DAG-aware AIG rewriting", DAC 2006.
//!
//! The class table is built in the loop order of `Dar_Truth4VarNPN` (for each phase, the function
//! and then its complement), which differs from the order of `Extra_Truth4VarNPN` that
//! [`crate::rwr::Npn4`] follows: the class numbers are the same, the stored phase and
//! permutation of a function can differ, and the leaf order of the matched subgraph with it.
//! The library is data shared by all runs; the numbering of the nodes of a class and the
//! per-evaluation state live in [`Eval`], one for each run. Power estimation (`fPower`) and
//! training of the priorities are not ported (off in `&dc2`).

use std::sync::OnceLock;

use crate::algo::aigmffc::AigMffc;
use crate::dar_data::{NODES, OUTS, PRIOS};
use crate::dec::may_take_over;
use crate::network::LocalLit;
use crate::prelude::*;
use crate::rwr::{permutations4, permute, polarize};
use crate::storage::{Prov, Storage};

const CLASSES: usize = 222;
/// `Dar_ManDefaultRwrParams`: the subgraphs of a class kept by `Dar_LibPrepare`.
const SUBGRAPHS_PER_CLASS: usize = 5;
/// The class that keeps all its subgraphs (`Dar_LibPrepare`).
const SPECIAL_CLASS: usize = 1;
/// The value of a branch that cannot fit (`Dar_LibEval_rec`).
const TOO_BIG: i32 = 0xff;

/// The class table of `Dar_Truth4VarNPN`.
#[derive(Debug)]
struct DarNpn {
    phase: Vec<u8>,
    perm: Vec<u8>,
    map: Vec<u8>,
    perms: [[u8; 4]; 24],
}

impl DarNpn {
    fn new() -> DarNpn {
        let perms = permutations4();
        let mut canon = vec![0u16; 1 << 16];
        let mut phase = vec![0u8; 1 << 16];
        let mut perm = vec![0u8; 1 << 16];
        let mut map = vec![0u8; 1 << 16];
        let mut classes = 1u8;
        for t in 1u32..(1 << 15) {
            if canon[t as usize] != 0 {
                let m = map[usize::from(canon[t as usize])];
                map[t as usize] = m;
                map[(!t & 0xFFFF) as usize] = m;
                continue;
            }
            map[t as usize] = classes;
            classes += 1;
            let class = map[t as usize];
            for i in 0..16u32 {
                for base in [t, !t & 0xFFFF] {
                    let ph = polarize(base, i);
                    for (k, p) in perms.iter().enumerate() {
                        let q = permute(ph, *p);
                        if canon[q as usize] == 0 {
                            let (i8, k8) =
                                (u8::try_from(i).unwrap_or(0), u8::try_from(k).unwrap_or(0));
                            let tc = u16::try_from(t).unwrap_or(0);
                            canon[q as usize] = tc;
                            phase[q as usize] = i8;
                            perm[q as usize] = k8;
                            map[q as usize] = class;
                            let nq = (!q & 0xFFFF) as usize;
                            canon[nq] = tc;
                            phase[nq] = i8 | 16;
                            perm[nq] = k8;
                            map[nq] = class;
                        }
                    }
                }
            }
        }
        phase[0xFFFF] = 16;
        DarNpn {
            phase,
            perm,
            map,
            perms,
        }
    }
}

#[derive(Copy, Clone, Debug)]
struct LibObj {
    fan0: u32,
    fan1: u32,
    c0: bool,
    c1: bool,
    term: bool,
}

/// The library: the subgraphs of each class, ready for the evaluation.
#[derive(Debug)]
pub struct DarLib {
    npn: DarNpn,
    objs: Vec<LibObj>,
    /// The roots of the kept subgraphs of each class, in the order of the priorities.
    subgr0: Vec<Vec<u32>>,
    /// The nodes of the kept subgraphs of each class (fanins before the node).
    nodes0: Vec<Vec<u32>>,
    nodes0_max: usize,
}

fn setup0_rec(objs: &[LibObj], mark: &mut [u32], class: u32, id: u32, out: &mut Vec<u32>) {
    let o = objs[id as usize];
    if o.term || mark[id as usize] == class {
        return;
    }
    mark[id as usize] = class;
    setup0_rec(objs, mark, class, o.fan0, out);
    setup0_rec(objs, mark, class, o.fan1, out);
    out.push(id);
}

impl DarLib {
    /// `Dar_LibRead`, `Dar_LibSetup` and `Dar_LibPrepare(5)`.
    fn new() -> DarLib {
        let npn = DarNpn::new();
        let mut objs = vec![
            LibObj {
                fan0: 0,
                fan1: 0,
                c0: false,
                c1: false,
                term: true
            };
            4
        ];
        let mut truth: Vec<u32> = vec![0xAAAA, 0xCCCC, 0xF0F0, 0xFF00];
        for pair in NODES.chunks(2) {
            let (a, b) = (pair[0], pair[1]);
            let (f0, f1, c0, c1) = (a >> 1, b >> 1, a & 1 == 1, b & 1 == 1);
            let t0 = if c0 {
                !truth[f0 as usize]
            } else {
                truth[f0 as usize]
            };
            let t1 = if c1 {
                !truth[f1 as usize]
            } else {
                truth[f1 as usize]
            };
            truth.push(0xFFFF & t0 & t1);
            objs.push(LibObj {
                fan0: f0,
                fan1: f1,
                c0,
                c1,
                term: false,
            });
        }
        let mut subgr: Vec<Vec<u32>> = vec![Vec::new(); CLASSES];
        for &out in &OUTS {
            let t = truth[out as usize];
            let t = t.min(0xFFFF & !t);
            subgr[usize::from(npn.map[t as usize])].push(out);
        }
        let mut prios = PRIOS.iter();
        let mut subgr0: Vec<Vec<u32>> = vec![Vec::new(); CLASSES];
        for (i, s) in subgr.iter().enumerate() {
            let order: Vec<usize> = s
                .iter()
                .map(|_| prios.next().copied().unwrap_or(0) as usize)
                .collect();
            let keep = if i == SPECIAL_CLASS {
                s.len()
            } else {
                s.len().min(SUBGRAPHS_PER_CLASS)
            };
            subgr0[i] = order[..keep].iter().map(|&p| s[p]).collect();
        }
        let mut mark = vec![0xffu32; objs.len()];
        let mut nodes0: Vec<Vec<u32>> = vec![Vec::new(); CLASSES];
        for (i, roots) in subgr0.iter().enumerate() {
            for &r in roots {
                setup0_rec(
                    &objs,
                    &mut mark,
                    u32::try_from(i).unwrap_or(0),
                    r,
                    &mut nodes0[i],
                );
            }
        }
        let nodes0_max = nodes0.iter().map(Vec::len).max().unwrap_or(0);
        DarLib {
            npn,
            objs,
            subgr0,
            nodes0,
            nodes0_max,
        }
    }

    /// The library, built once.
    #[must_use]
    pub fn get() -> &'static DarLib {
        static LIB: OnceLock<DarLib> = OnceLock::new();
        LIB.get_or_init(DarLib::new)
    }

    /// The class (0 to 221) of a 4-input function.
    #[must_use]
    pub fn class(&self, truth: u16) -> usize {
        usize::from(self.npn.map[usize::from(truth)])
    }

    /// The number of kept subgraphs of a class.
    #[must_use]
    pub fn num_subgraphs(&self, class: usize) -> usize {
        self.subgr0[class].len()
    }
}

#[derive(Copy, Clone, Debug, Default)]
struct Dat {
    func: Option<LocalLit>,
    level: i32,
    trav: i32,
    mffc: bool,
}

/// One cut to evaluate (the arguments of `Dar_LibEval`).
#[derive(Copy, Clone, Debug)]
pub struct Query {
    /// The root of the cut.
    pub root: u32,
    /// The four leaves (the fourth is 0 for a 3-leaf cut).
    pub leaves: [u32; 4],
    /// The function of the cut over the leaves.
    pub truth: u16,
    /// The level the root may not exceed.
    pub required: i32,
    /// Whether a gain of 0 is taken.
    pub use_zeros: bool,
}

/// The best replacement found so far for a root (`p->GainBest` and its companions).
#[derive(Clone, Debug)]
pub struct Best {
    /// The nodes gained.
    pub gain: i32,
    /// The level of the new root.
    pub level: i32,
    /// The library root of the subgraph.
    pub out: u32,
    /// The four leaves in the order of the subgraph, with their phase.
    pub leaves: Vec<LocalLit>,
    /// The size of the MFFC of the root.
    pub mffc: i32,
}

/// The price of one subgraph on the network as it is ([`Eval::price`]).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Priced {
    /// The nodes gained.
    pub gain: i32,
    /// The level of the new root.
    pub level: i32,
    /// The size of the MFFC of the root.
    pub mffc: i32,
}

impl Best {
    /// A fresh record (`GainBest = -1`); `level` is the level a replacement must beat on equal
    /// gain (it never decides the first candidate, so a fresh value for each root is exact).
    #[must_use]
    pub fn new(level: i32) -> Best {
        Best {
            gain: -1,
            level,
            out: 0,
            leaves: Vec::new(),
            mffc: -1,
        }
    }
}

/// The state of the evaluations of a run: the numbers of the nodes of the class in use and the
/// data of each.
#[derive(Debug)]
pub struct Eval {
    lib: &'static DarLib,
    num: Vec<u32>,
    datas: Vec<Dat>,
}

impl Eval {
    /// A state over the shared library.
    #[must_use]
    pub fn new() -> Eval {
        let lib = DarLib::get();
        let mut num = vec![0xffu32; lib.objs.len()];
        for (i, n) in num.iter_mut().take(4).enumerate() {
            *n = u32::try_from(i).unwrap_or(0);
        }
        Eval {
            lib,
            num,
            datas: vec![Dat::default(); lib.nodes0_max + 32],
        }
    }

    fn dat(&mut self, i: usize) -> &mut Dat {
        if i >= self.datas.len() {
            self.datas.resize(i + 32, Dat::default());
        }
        &mut self.datas[i]
    }

    /// `Dar_LibCutMatch`: the leaves in the order and phase of the class representative.
    /// `false` when a leaf is gone.
    fn cut_match<S: Storage>(&mut self, aig: &S, leaves: [u32; 4], truth: u16) -> bool {
        let phase = self.lib.npn.phase[usize::from(truth)];
        let perm = self.lib.npn.perms[usize::from(self.lib.npn.perm[usize::from(truth)])];
        for i in 0..4 {
            let leaf = leaves[usize::from(perm[i])];
            if !aig.is_live(leaf) {
                return false;
            }
            let l = LocalLit::new(leaf, (phase >> i) & 1 == 1);
            let level = i32::try_from(aig.level(leaf)).unwrap_or(i32::MAX);
            let d = self.dat(i);
            d.func = Some(l);
            d.level = level;
        }
        true
    }

    /// `Dar_LibEvalAssignNums`.
    fn assign_nums<S: Storage>(&mut self, aig: &S, mffc: &AigMffc, class: usize, root: u32) {
        let tag = if aig.aux().faults.build_in_tag0 {
            0
        } else {
            aig.tag(root)
        };
        let lib = self.lib;
        for (i, &id) in lib.nodes0[class].iter().enumerate() {
            let o = lib.objs[id as usize];
            let n = 4 + i;
            self.num[id as usize] = u32::try_from(n).unwrap_or(0);
            let n0 = self.num[o.fan0 as usize] as usize;
            let n1 = self.num[o.fan1 as usize] as usize;
            let (d0, d1) = (*self.dat(n0), *self.dat(n1));
            let d = self.dat(n);
            *d = Dat {
                func: None,
                level: 1 + d0.level.max(d1.level),
                trav: 0xFFFF,
                mffc: false,
            };
            let (Some(f0), Some(f1)) = (d0.func, d1.func) else {
                continue;
            };
            let (a, b) = (f0.not_if(o.c0), f1.not_if(o.c1));
            if a.node() == root || b.node() == root {
                continue;
            }
            let found = aig.and_lookup_in(a, b, tag);
            let d = self.dat(n);
            d.func = found;
            if let Some(l) = found {
                d.level = i32::try_from(aig.level(l.node())).unwrap_or(i32::MAX);
                d.mffc = mffc.contains(l.node());
            }
        }
    }

    /// `Dar_LibEval_rec`: the nodes the subgraph under `id` would add, `TOO_BIG` when over the
    /// bound or the level.
    fn eval_rec(&mut self, id: u32, out: i32, mut saved: i32, required: i32) -> i32 {
        let o = self.lib.objs[id as usize];
        let n = self.num[id as usize] as usize;
        if self.dat(n).trav == out {
            return 0;
        }
        self.dat(n).trav = out;
        if o.term {
            return 0;
        }
        let d = *self.dat(n);
        if d.level > required {
            return TOO_BIG;
        }
        if d.func.is_some() && !d.mffc {
            return 0;
        }
        saved -= 1;
        let mut area = self.eval_rec(o.fan0, out, saved, required + 1);
        if area > saved {
            return TOO_BIG;
        }
        area += self.eval_rec(o.fan1, out, saved, required + 1);
        if area > saved {
            return TOO_BIG;
        }
        area + 1
    }

    /// The part of `Dar_LibEval` before the subgraphs: matches the cut, labels the MFFC of the
    /// root above the matched leaves in `mffc` (`Dar_LibCutMarkMffc`, the rule of
    /// `Aig_NodeMffcLabelCut`) and numbers the nodes of the class. The class and the size of the
    /// MFFC, `None` when a leaf is gone.
    fn start<S: Storage>(
        &mut self,
        aig: &S,
        mffc: &mut AigMffc,
        q: &Query,
    ) -> Option<(usize, i32)> {
        if !self.cut_match(aig, q.leaves, q.truth) {
            return None;
        }
        let data_leaves: Vec<u32> = (0..4)
            .map(|i| self.datas[i].func.map_or(0, LocalLit::node))
            .collect();
        let saved = i32::try_from(mffc.label(aig, q.root, &data_leaves)).unwrap_or(i32::MAX);
        let class = self.lib.class(q.truth);
        self.assign_nums(aig, mffc, class, q.root);
        Some((class, saved))
    }

    /// The rest of the body of the loop of `Dar_LibEval` for the subgraph `k` of the class whose
    /// library root is `rid`: its gain and the level of its root, `None` when it is the root
    /// itself, does not fit, gains too little or is a node the root may not take over.
    fn price_subgraph<S: Storage>(
        &mut self,
        aig: &S,
        q: &Query,
        saved: i32,
        k: usize,
        rid: u32,
        root_rule: bool,
    ) -> Option<(i32, i32)> {
        let n = self.num[rid as usize] as usize;
        if root_rule && self.dat(n).func.is_some_and(|l| l.node() == q.root) {
            return None;
        }
        let out = i32::try_from(k).unwrap_or(0);
        let added = self.eval_rec(rid, out, saved - i32::from(!q.use_zeros), q.required);
        let gained = saved - added;
        if gained < 0 || (gained == 0 && !q.use_zeros) {
            return None;
        }
        // a root that holds a role is not replaced by a node of another region
        if self.datas[n]
            .func
            .is_some_and(|l| !may_take_over(aig, q.root, l.node()))
        {
            return None;
        }
        Some((gained, self.datas[n].level))
    }

    /// `Dar_LibEval`: prices every kept subgraph of the class of the cut and keeps the best in
    /// `best`. The network is read only; `mffc` holds the labels. `leaves` are the four leaf ids
    /// (the fourth is 0 for a 3-leaf cut).
    pub fn eval<S: Storage>(&mut self, aig: &S, mffc: &mut AigMffc, q: &Query, best: &mut Best) {
        let Some((class, saved)) = self.start(aig, mffc, q) else {
            return;
        };
        let lib = self.lib;
        for (k, &rid) in lib.subgr0[class].iter().enumerate() {
            let Some((gained, level)) = self.price_subgraph(aig, q, saved, k, rid, true) else {
                continue;
            };
            if gained < best.gain || (gained == best.gain && level >= best.level) {
                continue;
            }
            best.leaves = (0..4).filter_map(|i| self.datas[i].func).collect();
            best.out = rid;
            best.level = level;
            best.gain = gained;
            best.mffc = saved;
        }
    }

    /// The price of the one subgraph `out` (a library root, [`Best::out`]) of the class of the
    /// cut on the network as it is: the same steps as [`Eval::eval`] for that subgraph (the
    /// match of the leaves, the MFFC label, the numbers, the rule of the root, the level bound,
    /// the gain and the rule of roles). `None` when a leaf is gone or the subgraph no longer
    /// qualifies, or `out` is not a subgraph of the class.
    pub fn price<S: Storage>(
        &mut self,
        aig: &S,
        mffc: &mut AigMffc,
        q: &Query,
        out: u32,
    ) -> Option<Priced> {
        let (class, saved) = self.start(aig, mffc, q)?;
        let k = self.lib.subgr0[class].iter().position(|&r| r == out)?;
        let (gain, level) = self.price_subgraph(
            aig,
            q,
            saved,
            k,
            out,
            !aig.aux().faults.dar_root_rule_skipped,
        )?;
        Some(Priced {
            gain,
            level,
            mffc: saved,
        })
    }

    fn build_clear_rec(&mut self, id: u32, counter: &mut u32) {
        let o = self.lib.objs[id as usize];
        if o.term {
            return;
        }
        self.num[id as usize] = *counter;
        *counter += 1;
        let n = self.num[id as usize] as usize;
        self.dat(n).func = None;
        self.build_clear_rec(o.fan0, counter);
        self.build_clear_rec(o.fan1, counter);
    }

    fn build_rec<S: Storage>(&mut self, aig: &mut S, id: u32, prov: Prov) -> LocalLit {
        let o = self.lib.objs[id as usize];
        let n = self.num[id as usize] as usize;
        if let Some(l) = self.dat(n).func {
            return l;
        }
        let f0 = self.build_rec(aig, o.fan0, prov).not_if(o.c0);
        let f1 = self.build_rec(aig, o.fan1, prov).not_if(o.c1);
        let l = aig.and_prov(f0, f1, prov);
        self.dat(n).func = Some(l);
        l
    }

    /// `Dar_LibBuildBest`: builds the best subgraph over its leaves; the root may be
    /// complemented. The gates it makes take `prov`, the tag and origin of the root they
    /// replace.
    pub fn build_best<S: Storage>(&mut self, aig: &mut S, best: &Best, prov: Prov) -> LocalLit {
        let prov = if aig.aux().faults.build_in_tag0 {
            Prov { tag: 0, ..prov }
        } else {
            prov
        };
        for (i, &l) in best.leaves.iter().enumerate() {
            self.dat(i).func = Some(l);
        }
        let mut counter = 4;
        self.build_clear_rec(best.out, &mut counter);
        self.build_rec(aig, best.out, prov)
    }
}

impl Default for Eval {
    fn default() -> Eval {
        Eval::new()
    }
}
