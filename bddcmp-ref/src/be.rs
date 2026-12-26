#![allow(clippy::all, dead_code, unused_imports, unused_variables)]
use std::collections::HashMap;

pub struct Over;
pub type R<T> = Result<T, Over>;

pub trait Bk: Sized {
    type H: Clone;
    fn new(nvars: u32, cap: usize) -> Self;
    fn zero(&self) -> Self::H;
    fn one(&self) -> Self::H;
    fn var(&mut self, i: u32) -> R<Self::H>;
    fn not(&mut self, a: &Self::H) -> R<Self::H>;
    fn and(&mut self, a: &Self::H, b: &Self::H) -> R<Self::H>;
    fn or(&mut self, a: &Self::H, b: &Self::H) -> R<Self::H>;
    fn xor(&mut self, a: &Self::H, b: &Self::H) -> R<Self::H>;
    fn leq(&mut self, a: &Self::H, b: &Self::H) -> R<bool>;
    fn exists(&mut self, f: &Self::H, vars: &[u32]) -> R<Self::H>;
    fn restrict(&mut self, f: &Self::H, care: &Self::H) -> R<Self::H>;
    fn size(&self, f: &Self::H) -> usize;
    /// Nodes of the manager at its peak (or the best proxy the crate gives).
    fn peak(&self) -> usize;
    /// Nodes held by the window values: shared in a manager, or the sum of standalone values.
    fn retained(&mut self, gates: &[Self::H], root: &Self::H) -> usize;
    /// One sifting pass on the manager with the root as the only live function.
    fn sift(&mut self, root: &Self::H) -> Option<R<()>>;
}

// ---------------------------------------------------------------- oxidd
#[cfg(feature = "oxidd")]
macro_rules! oxidd_backend {
    ($modname:ident, $m:ident, $F:ident, $MR:ident, $NAME:expr) => {
        pub mod $modname {
            use super::*;
            use oxidd::$m::{$F, $MR};
            use oxidd::{BooleanFunction, BooleanFunctionQuant, Function, Manager, ManagerRef, VarNo};
            use oxidd_core::function::FunctionSubst;
            pub const NAME: &str = $NAME;
            pub struct Backend {
                mref: $MR,
                peak: usize,
            }
            fn e<T>(r: oxidd::util::AllocResult<T>) -> R<T> {
                r.map_err(|_| Over)
            }
            impl Backend {
                fn bump(&mut self) {
                    let n = self.mref.with_manager_shared(|m| m.num_inner_nodes());
                    self.peak = self.peak.max(n);
                }
                fn top_level(f: &$F) -> Option<u32> {
                    f.with_manager_shared(|m, e| {
                        let n = m.get_node(e);
                        let l = n.level(); if l == u32::MAX { None } else { Some(l) }
                    })
                }
                fn restrict_rec(
                    &mut self,
                    f: &$F,
                    c: &$F,
                    memo: &mut HashMap<($F, $F), $F>,
                ) -> R<$F> {
                    let one = self.one();
                    let zero = self.zero();
                    if *c == zero || *c == one || *f == zero || *f == one {
                        return Ok(f.clone());
                    }
                    if let Some(r) = memo.get(&(f.clone(), c.clone())) {
                        return Ok(r.clone());
                    }
                    let lf = Self::top_level(f);
                    let lc = Self::top_level(c).unwrap();
                    let res = if lf.map_or(true, |lf| lc < lf) {
                        // c depends on a variable above f: restrict by the OR of its cofactors
                        let (c1, c0) = c.cofactors().unwrap();
                        let cc = e(c1.or(&c0))?;
                        self.restrict_rec(f, &cc, memo)?
                    } else {
                        let lf = lf.unwrap();
                        let (f1, f0) = f.cofactors().unwrap();
                        let (c1, c0) = if lc == lf { c.cofactors().unwrap() } else { (c.clone(), c.clone()) };
                        let (f1, f0) = (f1, f0);
                        if c0 == zero {
                            self.restrict_rec(&f1, &c1, memo)?
                        } else if c1 == zero {
                            self.restrict_rec(&f0, &c0, memo)?
                        } else {
                            let r1 = self.restrict_rec(&f1, &c1, memo)?;
                            let r0 = self.restrict_rec(&f0, &c0, memo)?;
                            let v = self.mref.with_manager_shared(|m| {
                                let var = m.level_to_var(lf);
                                $F::var(m, var)
                            });
                            let v = e(v)?;
                            e(v.ite(&r1, &r0))?
                        }
                    };
                    memo.insert((f.clone(), c.clone()), res.clone());
                    Ok(res)
                }
            }
            impl Bk for Backend {
                type H = $F;
                fn new(nvars: u32, cap: usize) -> Self {
                    let cache: usize = std::env::var("BDDCMP_CACHE").ok().and_then(|s| s.parse().ok()).unwrap_or((cap / 4).max(1024));
                    let mref = oxidd::$m::new_manager(cap, cache, 1);
                    mref.with_manager_exclusive(|m| m.add_vars(nvars));
                    Backend { mref, peak: 0 }
                }
                fn zero(&self) -> $F {
                    self.mref.with_manager_shared(|m| $F::f(m))
                }
                fn one(&self) -> $F {
                    self.mref.with_manager_shared(|m| $F::t(m))
                }
                fn var(&mut self, i: u32) -> R<$F> {
                    e(self.mref.with_manager_shared(|m| $F::var(m, i as VarNo)))
                }
                fn not(&mut self, a: &$F) -> R<$F> {
                    e(a.not())
                }
                fn and(&mut self, a: &$F, b: &$F) -> R<$F> {
                    e(a.and(b))
                }
                fn or(&mut self, a: &$F, b: &$F) -> R<$F> {
                    e(a.or(b))
                }
                fn xor(&mut self, a: &$F, b: &$F) -> R<$F> {
                    e(a.xor(b))
                }
                fn leq(&mut self, a: &$F, b: &$F) -> R<bool> {
                    let one = self.one();
                    Ok(e(a.imp(b))? == one)
                }
                fn exists(&mut self, f: &$F, vars: &[u32]) -> R<$F> {
                    let mut cube = self.one();
                    for &v in vars {
                        let x = self.var(v)?;
                        cube = e(cube.and(&x))?;
                    }
                    e(f.exists(&cube))
                }
                fn restrict(&mut self, f: &$F, care: &$F) -> R<$F> {
                    let mut memo = HashMap::new();
                    self.restrict_rec(f, care, &mut memo)
                }
                fn size(&self, f: &$F) -> usize {
                    f.node_count()
                }
                fn peak(&self) -> usize {
                    self.mref.with_manager_shared(|m| m.num_inner_nodes()).max(self.peak)
                }
                fn retained(&mut self, gates: &[$F], root: &$F) -> usize {
                    self.mref.with_manager_shared(|m| m.num_inner_nodes())
                }
                fn sift(&mut self, root: &$F) -> Option<R<()>> {
                    // oxidd-reorder gives `set_var_order` only: a sifting pass is written on it,
                    // each step is an adjacent swap (the pair given in the new order)
                    let n = self.mref.with_manager_shared(|m| m.num_levels()) as usize;
                    let mut order: Vec<VarNo> = self.mref.with_manager_shared(|m| (0..n as u32).map(|l| m.level_to_var(l)).collect());
                    let vars = order.clone();
                    for v in vars {
                        let start = order.iter().position(|&x| x == v).unwrap();
                        let mut pos = start;
                        let mut best = (root.node_count(), pos);
                        // down to the bottom, then up to the top
                        while pos + 1 < n {
                            let w = order[pos + 1];
                            self.mref.with_manager_exclusive(|m| oxidd_reorder::set_var_order(m, &[w, v]));
                            order.swap(pos, pos + 1);
                            pos += 1;
                            let s = root.node_count();
                            if s < best.0 { best = (s, pos); }
                        }
                        while pos > 0 {
                            let w = order[pos - 1];
                            self.mref.with_manager_exclusive(|m| oxidd_reorder::set_var_order(m, &[v, w]));
                            order.swap(pos, pos - 1);
                            pos -= 1;
                            let s = root.node_count();
                            if s < best.0 { best = (s, pos); }
                        }
                        // back to the best position
                        while pos < best.1 {
                            let w = order[pos + 1];
                            self.mref.with_manager_exclusive(|m| oxidd_reorder::set_var_order(m, &[w, v]));
                            order.swap(pos, pos + 1);
                            pos += 1;
                        }
                    }
                    Some(Ok(()))
                }
            }
        }
    };
}
#[cfg(feature = "oxidd")]
oxidd_backend!(ox_bcdd, bcdd, BCDDFunction, BCDDManagerRef, "oxidd-bcdd");
#[cfg(feature = "oxidd")]
oxidd_backend!(ox_bdd, bdd, BDDFunction, BDDManagerRef, "oxidd-bdd");
#[cfg(all(feature = "oxidd", not(feature = "plain")))]
pub use ox_bcdd::{Backend, NAME};
#[cfg(all(feature = "oxidd", feature = "plain"))]
pub use ox_bdd::{Backend, NAME};

// ---------------------------------------------------------------- biodivine
#[cfg(feature = "biodivine")]
mod bio {
    use super::*;
    use biodivine_lib_bdd::{Bdd, BddPointer, BddVariable, BddVariableSet};
    pub const NAME: &str = "biodivine-lib-bdd";
    pub struct Backend {
        vs: BddVariableSet,
        n: u16,
        seen_max: usize,
        cap: usize,
    }
    impl Bk for Backend {
        type H = Bdd;
        fn new(nvars: u32, cap: usize) -> Self {
            Backend { vs: BddVariableSet::new_anonymous(nvars as u16), n: nvars as u16, seen_max: 0, cap }
        }
        fn zero(&self) -> Bdd { self.vs.mk_false() }
        fn one(&self) -> Bdd { self.vs.mk_true() }
        fn var(&mut self, i: u32) -> R<Bdd> { Ok(self.vs.mk_var(BddVariable::from_index(i as usize))) }
        fn not(&mut self, a: &Bdd) -> R<Bdd> { Ok(a.not()) }
        fn and(&mut self, a: &Bdd, b: &Bdd) -> R<Bdd> {
            let r = Bdd::binary_op_with_limit(self.cap, a, b, biodivine_lib_bdd::op_function::and).ok_or(Over)?;
            self.seen_max = self.seen_max.max(r.size());
            Ok(r)
        }
        fn or(&mut self, a: &Bdd, b: &Bdd) -> R<Bdd> {
            let r = Bdd::binary_op_with_limit(self.cap, a, b, biodivine_lib_bdd::op_function::or).ok_or(Over)?;
            self.seen_max = self.seen_max.max(r.size());
            Ok(r)
        }
        fn xor(&mut self, a: &Bdd, b: &Bdd) -> R<Bdd> {
            let r = Bdd::binary_op_with_limit(self.cap, a, b, biodivine_lib_bdd::op_function::xor).ok_or(Over)?;
            self.seen_max = self.seen_max.max(r.size());
            Ok(r)
        }
        fn leq(&mut self, a: &Bdd, b: &Bdd) -> R<bool> {
            // a <= b  iff  (a & !b) is empty, by a dry run that builds nothing
            let (nonempty, _) = Bdd::check_binary_op(usize::MAX, a, b, biodivine_lib_bdd::op_function::and_not).ok_or(Over)?;
            Ok(!nonempty)
        }
        fn exists(&mut self, f: &Bdd, vars: &[u32]) -> R<Bdd> {
            let v: Vec<BddVariable> = vars.iter().map(|&i| BddVariable::from_index(i as usize)).collect();
            Ok(f.exists(&v))
        }
        fn restrict(&mut self, f: &Bdd, care: &Bdd) -> R<Bdd> {
            // no care-set restrict in the crate; Coudert-Madre over standalone copies
            let mut memo: HashMap<(Vec<u8>, Vec<u8>), Bdd> = HashMap::new();
            Ok(restrict_rec(&self.vs, f, care, &mut memo))
        }
        fn size(&self, f: &Bdd) -> usize { f.size() }
        fn peak(&self) -> usize { self.seen_max }
        fn retained(&mut self, gates: &[Bdd], root: &Bdd) -> usize {
            gates.iter().map(|g| g.size()).sum::<usize>() + root.size()
        }
        fn sift(&mut self, _root: &Bdd) -> Option<R<()>> { None }
    }
    fn top(b: &Bdd) -> Option<BddVariable> {
        if b.size() <= 2 { None } else { Some(b.var_of(b.root_pointer())) }
    }
    fn restrict_rec(vs: &BddVariableSet, f: &Bdd, c: &Bdd, memo: &mut HashMap<(Vec<u8>, Vec<u8>), Bdd>) -> Bdd {
        if c.is_false() || c.is_true() || f.size() <= 2 { return f.clone(); }
        let key = (f.to_bytes(), c.to_bytes());
        if let Some(r) = memo.get(&key) { return r.clone(); }
        let tf = top(f).unwrap();
        let tc = top(c).unwrap();
        let res = if tc.to_index() < tf.to_index() {
            let cc = c.var_exists(tc);
            restrict_rec(vs, f, &cc, memo)
        } else {
            let x = tf;
            let (f1, f0) = (f.var_restrict(x, true), f.var_restrict(x, false));
            let (c1, c0) = if tc == x { (c.var_restrict(x, true), c.var_restrict(x, false)) } else { (c.clone(), c.clone()) };
            if c0.is_false() { restrict_rec(vs, &f1, &c1, memo) }
            else if c1.is_false() { restrict_rec(vs, &f0, &c0, memo) }
            else {
                let r1 = restrict_rec(vs, &f1, &c1, memo);
                let r0 = restrict_rec(vs, &f0, &c0, memo);
                Bdd::if_then_else(&vs.mk_var(x), &r1, &r0)
            }
        };
        memo.insert(key, res.clone());
        res
    }
}
#[cfg(feature = "biodivine")]
pub use bio::{Backend, NAME};

// ---------------------------------------------------------------- cudd
#[cfg(feature = "cudd")]
mod cudd {
    use super::*;
    use cudd_sys::cudd::*;
    use cudd_sys::{DdManager, DdNode};
    pub const NAME: &str = "cudd-sys";
    pub struct Backend {
        dd: *mut DdManager,
        cap: usize,
    }
    #[derive(Clone, Copy, PartialEq, Eq, Hash)]
    pub struct H(*mut DdNode);
    unsafe impl Send for H {}
    impl Drop for Backend {
        fn drop(&mut self) {
            unsafe { Cudd_Quit(self.dd) };
        }
    }
    impl Backend {
        fn chk(&self, p: *mut DdNode) -> R<H> {
            if p.is_null() { return Err(Over); }
            unsafe { Cudd_Ref(p) };
            Ok(H(p))
        }
        fn room(&self) -> u32 {
            let live = unsafe { Cudd_ReadNodeCount(self.dd) } as usize;
            self.cap.saturating_sub(live).max(1) as u32
        }
    }
    impl Bk for Backend {
        type H = H;
        fn new(nvars: u32, cap: usize) -> Self {
            let dd = unsafe { Cudd_Init(nvars, 0, 256, 16384, 0) };
            assert!(!dd.is_null());
            unsafe { Cudd_AutodynDisable(dd) };
            Backend { dd, cap }
        }
        fn zero(&self) -> H { H(unsafe { ((Cudd_ReadOne(self.dd) as usize) ^ 1) as *mut DdNode }) }
        fn one(&self) -> H { H(unsafe { Cudd_ReadOne(self.dd) }) }
        fn var(&mut self, i: u32) -> R<H> { self.chk(unsafe { Cudd_bddIthVar(self.dd, i as i32) }) }
        fn not(&mut self, a: &H) -> R<H> { self.chk(unsafe { ((a.0 as usize) ^ 1) as *mut DdNode }) }
        fn and(&mut self, a: &H, b: &H) -> R<H> { let l = self.room(); self.chk(unsafe { Cudd_bddAndLimit(self.dd, a.0, b.0, l) }) }
        fn or(&mut self, a: &H, b: &H) -> R<H> { let l = self.room(); self.chk(unsafe { Cudd_bddOrLimit(self.dd, a.0, b.0, l) }) }
        fn xor(&mut self, a: &H, b: &H) -> R<H> { self.chk(unsafe { Cudd_bddXor(self.dd, a.0, b.0) }) }
        fn leq(&mut self, a: &H, b: &H) -> R<bool> { Ok(unsafe { Cudd_bddLeq(self.dd, a.0, b.0) } == 1) }
        fn exists(&mut self, f: &H, vars: &[u32]) -> R<H> {
            let mut cube = self.one();
            for &v in vars {
                let x = self.var(v)?;
                cube = self.and(&cube, &x)?;
            }
            let l = self.room();
            self.chk(unsafe { Cudd_bddExistAbstractLimit(self.dd, f.0, cube.0, l) })
        }
        fn restrict(&mut self, f: &H, care: &H) -> R<H> { self.chk(unsafe { Cudd_bddRestrict(self.dd, f.0, care.0) }) }
        fn size(&self, f: &H) -> usize { unsafe { Cudd_DagSize(f.0) as usize } }
        fn peak(&self) -> usize { unsafe { Cudd_ReadPeakNodeCount(self.dd) as usize } }
        fn retained(&mut self, _g: &[H], _r: &H) -> usize { unsafe { Cudd_ReadNodeCount(self.dd) as usize } }
        fn sift(&mut self, _root: &H) -> Option<R<()>> {
            let r = unsafe { Cudd_ReduceHeap(self.dd, Cudd_ReorderingType::CUDD_REORDER_SIFT, 0) };
            Some(if r == 0 { Err(Over) } else { Ok(()) })
        }
    }
}
#[cfg(feature = "cudd")]
pub use cudd::{Backend, NAME};

