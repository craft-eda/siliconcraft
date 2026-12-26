//! Reference rows from real CUDD 3.0.0 (cudd-sys): `ref <dir>`; one row per fixture.
#![allow(clippy::all, dead_code)]
mod aag;
use aag::Aag;
use cudd_sys::cudd::*;
use cudd_sys::{DdManager, DdNode};

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        self.0 >> 33
    }
}
fn not(p: *mut DdNode) -> *mut DdNode { ((p as usize) ^ 1) as *mut DdNode }
unsafe fn rf(p: *mut DdNode) -> *mut DdNode { assert!(!p.is_null()); Cudd_Ref(p); p }

unsafe fn build(dd: *mut DdManager, a: &Aag) -> (Vec<*mut DdNode>, *mut DdNode) {
    let one = Cudd_ReadOne(dd);
    let mut nodes: Vec<*mut DdNode> = vec![not(one)];
    for i in 0..a.ni { nodes.push(rf(Cudd_bddIthVar(dd, i as i32))); }
    let lit = |nodes: &Vec<*mut DdNode>, l: u32| { let n = nodes[(l / 2) as usize]; if l & 1 == 1 { not(n) } else { n } };
    let mut gates = Vec::new();
    for &(lhs, r0, r1) in &a.ands {
        let g = rf(Cudd_bddAnd(dd, lit(&nodes, r0), lit(&nodes, r1)));
        let v = (lhs / 2) as usize;
        while nodes.len() <= v { nodes.push(not(one)); }
        nodes[v] = g;
        gates.push(g);
    }
    let root = rf(lit(&nodes, a.out));
    (gates, root)
}

fn main() {
    let dir = std::env::args().nth(1).unwrap();
    if dir == "limits" {
        unsafe {
            for k in [8i32, 11] {
                for op in ["and", "or", "xnor", "ite", "exist"] {
                    let dd = Cudd_Init(2 * k as u32, 0, 256, 16384, 0);
                    Cudd_AutodynDisable(dd);
                    let mk = |shift: i32| {
                        let mut f = not(Cudd_ReadOne(dd));
                        Cudd_Ref(f);
                        for i in 0..k {
                            let t = rf(Cudd_bddAnd(dd, Cudd_bddIthVar(dd, i), Cudd_bddIthVar(dd, k + (i + shift) % k)));
                            let g = rf(Cudd_bddOr(dd, f, t));
                            Cudd_RecursiveDeref(dd, t);
                            Cudd_RecursiveDeref(dd, f);
                            f = g;
                        }
                        f
                    };
                    let f = mk(0);
                    let g = mk(1);
                    let h = Cudd_bddIthVar(dd, 0);
                    let which: i32 = std::env::var("CV").unwrap().parse().unwrap(); let mut cv = [Cudd_bddIthVar(dd, which)];
                    let h = if op == "exist" { rf(Cudd_bddComputeCube(dd, cv.as_mut_ptr(), std::ptr::null_mut(), 1)) } else { h };
                    let (a, b) = if op == "exist" { (rf(Cudd_bddAnd(dd, f, g)), g) } else { (f, g) };
                    let lim = match op {
                        "and" => Cudd_bddAndLimit(dd, a, b, 1),
                        "or" => Cudd_bddOrLimit(dd, a, not(b), 1),
                        "xnor" => Cudd_bddXnorLimit(dd, a, b, 1),
                        "ite" => Cudd_bddIteLimit(dd, a, b, h, 1),
                        _ => Cudd_bddExistAbstractLimit(dd, a, h, 1),
                    };
                    let un = match op {
                        "and" => Cudd_bddAnd(dd, a, b),
                        "or" => Cudd_bddOr(dd, a, not(b)),
                        "xnor" => Cudd_bddXnor(dd, a, b),
                        "ite" => Cudd_bddIte(dd, a, b, h),
                        _ => Cudd_bddExistAbstract(dd, a, h),
                    };
                    println!("limits k={k} op={op} limited_null={} unlimited_dag={} f_dag={} g_dag={}", lim.is_null(), Cudd_DagSize(un), Cudd_DagSize(f), Cudd_DagSize(g));
                    Cudd_Quit(dd);
                }
            }
        }
        return;
    }
    if dir == "classic" {
        unsafe {
            for n in [4i32, 6] {
                let dd = Cudd_Init(2 * n as u32, 0, 256, 16384, 0);
                Cudd_AutodynDisable(dd);
                let mut f = not(Cudd_ReadOne(dd));
                Cudd_Ref(f);
                for i in 0..n {
                    let t = rf(Cudd_bddAnd(dd, Cudd_bddIthVar(dd, i), Cudd_bddIthVar(dd, n + i)));
                    let g = rf(Cudd_bddOr(dd, f, t));
                    Cudd_RecursiveDeref(dd, t);
                    Cudd_RecursiveDeref(dd, f);
                    f = g;
                }
                let before = Cudd_DagSize(f);
                assert!(Cudd_ReduceHeap(dd, Cudd_ReorderingType::CUDD_REORDER_SIFT, 0) != 0);
                let perm: Vec<String> = (0..2 * n).map(|i| Cudd_ReadPerm(dd, i).to_string()).collect();
                println!("classic n={n} before={before} after={} perm={}", Cudd_DagSize(f), perm.join(","));
                Cudd_Quit(dd);
            }
        }
        return;
    }
    let mut files: Vec<_> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().path())
        .filter(|p| p.extension().map_or(false, |e| e == "aag")).collect();
    files.sort();
    println!("# name ni dag minterm hits exist univ restrict constrain sift_dag perm");
    for p in files {
        let a = Aag::read(&std::fs::read_to_string(&p).unwrap());
        let name = p.file_stem().unwrap().to_str().unwrap();
        let ni = a.ni as i32;
        unsafe {
            // sequence A
            let dd = Cudd_Init(ni as u32, 0, 256, 16384, 0);
            Cudd_AutodynDisable(dd);
            let (gates, root) = build(dd, &a);
            let dag = Cudd_DagSize(root);
            let minterm = Cudd_CountMinterm(dd, root, ni);
            let hits = match a.q {
                Some(q) => {
                    let qv = Cudd_bddIthVar(dd, q as i32);
                    let l = rf(Cudd_bddXor(dd, root, qv));
                    let c = gates.iter().filter(|&&g| Cudd_bddLeq(dd, l, g) == 1).count();
                    c.to_string()
                }
                None => "-".to_string(),
            };
            let mut evens: Vec<*mut DdNode> = (0..ni).filter(|v| v % 2 == 0).map(|v| Cudd_bddIthVar(dd, v)).collect();
            let cube = rf(Cudd_bddComputeCube(dd, evens.as_mut_ptr(), std::ptr::null_mut(), evens.len() as i32));
            let ex = Cudd_DagSize(rf(Cudd_bddExistAbstract(dd, root, cube)));
            let un = Cudd_DagSize(rf(Cudd_bddUnivAbstract(dd, root, cube)));
            let mut rng = Rng(0x9e3779b97f4a7c15 ^ a.ni as u64);
            let mut care = Cudd_ReadOne(dd);
            for _ in 0..2 {
                let mut cl = not(Cudd_ReadOne(dd));
                for _ in 0..3 {
                    let v = (rng.next() % a.ni as u64) as i32;
                    let mut x = Cudd_bddIthVar(dd, v);
                    if rng.next() & 1 == 1 { x = not(x); }
                    cl = rf(Cudd_bddOr(dd, cl, x));
                }
                care = rf(Cudd_bddAnd(dd, care, cl));
            }
            let rs = Cudd_DagSize(rf(Cudd_bddRestrict(dd, root, care)));
            let cs = Cudd_DagSize(rf(Cudd_bddConstrain(dd, root, care)));
            Cudd_Quit(dd);
            // sequence B
            let dd = Cudd_Init(ni as u32, 0, 256, 16384, 0);
            Cudd_AutodynDisable(dd);
            let (gates, root) = build(dd, &a);
            for g in gates { Cudd_RecursiveDeref(dd, g); }
            assert!(Cudd_ReduceHeap(dd, Cudd_ReorderingType::CUDD_REORDER_SIFT, 0) != 0);
            let sd = Cudd_DagSize(root);
            let perm: Vec<String> = (0..ni).map(|i| Cudd_ReadPerm(dd, i).to_string()).collect();
            Cudd_Quit(dd);
            println!("{name} {ni} {dag} {minterm:?} {hits} {ex} {un} {rs} {cs} {sd} {}", perm.join(","));
        }
    }
}
