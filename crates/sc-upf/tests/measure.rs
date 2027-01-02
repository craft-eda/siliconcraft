//! The cost of `find_objects` on a large generated hierarchy: a loop of 100 domains, each made
//! from a `find_objects`, costs time and memory by the index and the answers, not by the design
//! times the number of domains.
//!
//! Own process (a `[[test]]`): the allocation counter is a global allocator, and it counts
//! the whole process, so nothing else may run in it. Run on demand:
//! `cargo nextest run -p sc-upf --run-ignored only -E 'test(find_objects_cost_is_bound_by_the_index)'`.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::too_many_lines,
    clippy::disallowed_methods,
    clippy::similar_names,
    reason = "test code"
)]

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use craft_alloc_probe::Counting;
use craft_core::hier_name::HierPath;
use sc_upf::model::Direction;
use sc_upf::{DesignView, FileError, Files, Name, ObjectKind, ReadOpts, ScopeId, SupplyPin, read};

#[global_allocator]
static ALLOC: Counting = Counting::new();

struct Scope {
    name: String,
    instances: Vec<Name>,
    modules: Vec<Name>,
    children: Vec<ScopeId>,
}

struct Big {
    scopes: Vec<Scope>,
    by_path: HashMap<String, u32>,
}

/// 1 top scope, `tops` scopes below it, `subs` below each of those, `leaves` leaf cells in each.
fn big(tops: usize, subs: usize, leaves: usize) -> Big {
    let mut scopes: Vec<Scope> = Vec::new();
    let mut by_path = HashMap::new();
    let mut add = |scopes: &mut Vec<Scope>, name: String, path: String| -> u32 {
        let id = u32::try_from(scopes.len()).unwrap();
        by_path.insert(path, id);
        scopes.push(Scope {
            name,
            instances: Vec::new(),
            modules: Vec::new(),
            children: Vec::new(),
        });
        id
    };
    let root = add(&mut scopes, String::new(), String::new());
    let mut tops_ids = Vec::new();
    for t in 0..tops {
        let tn = format!("c{t}");
        let tid = add(&mut scopes, tn.clone(), tn.clone());
        tops_ids.push((tid, tn));
    }
    for (tid, tn) in &tops_ids {
        for s in 0..subs {
            let sn = format!("s{s}");
            let sid = add(&mut scopes, sn.clone(), format!("{tn}/{sn}"));
            scopes[*tid as usize].children.push(ScopeId(sid));
        }
        scopes[root as usize].children.push(ScopeId(*tid));
    }
    for i in 0..scopes.len() {
        let mut names: Vec<(String, String)> = (0..leaves)
            .map(|l| (format!("i{l}"), "CELL".to_owned()))
            .collect();
        for c in &scopes[i].children {
            names.push((scopes[c.0 as usize].name.clone(), "MOD".to_owned()));
        }
        names.sort();
        let mut ch = std::mem::take(&mut scopes[i].children);
        ch.sort_by(|a, b| scopes[a.0 as usize].name.cmp(&scopes[b.0 as usize].name));
        let sc = &mut scopes[i];
        sc.children = ch;
        sc.instances = names.iter().map(|(n, _)| n.as_str().into()).collect();
        sc.modules = names.iter().map(|(_, m)| m.as_str().into()).collect();
    }
    Big { scopes, by_path }
}

impl DesignView for Big {
    fn top_module(&self) -> &'static str {
        "top"
    }
    fn scope_count(&self) -> usize {
        self.scopes.len()
    }
    fn scope_name(&self, s: ScopeId) -> &str {
        &self.scopes[s.0 as usize].name
    }
    fn scope(&self, path: &HierPath) -> Option<ScopeId> {
        self.by_path.get(path.as_flat()).map(|i| ScopeId(*i))
    }
    fn module_of(&self, _: ScopeId) -> &'static str {
        "MOD"
    }
    fn children(&self, s: ScopeId) -> &[ScopeId] {
        &self.scopes[s.0 as usize].children
    }
    fn objects(&self, s: ScopeId, kind: ObjectKind) -> &[Name] {
        match kind {
            ObjectKind::Instance => &self.scopes[s.0 as usize].instances,
            _ => &[],
        }
    }
    fn instance_modules(&self, s: ScopeId) -> &[Name] {
        &self.scopes[s.0 as usize].modules
    }
    fn port_directions(&self, _: ScopeId) -> &[Option<Direction>] {
        &[]
    }
    fn supply_pins(&self, _: &Name) -> &[SupplyPin] {
        &[]
    }
    fn attributes(&self, _: ScopeId, _: &Name) -> &[(String, String)] {
        &[]
    }
}

struct One(Arc<str>);

impl Files for One {
    fn open(&mut self, _: Option<&Path>, _: &str) -> Result<(PathBuf, Arc<str>), FileError> {
        Ok((PathBuf::from("/upf/main.upf"), self.0.clone()))
    }
}

/// Runs the loop of `n` iterations of `body` (`$i` is the number): wall time in seconds and
/// bytes requested.
fn run(view: &Arc<Big>, n: usize, body: &str) -> (f64, usize) {
    let list: Vec<String> = (0..n).map(|i| i.to_string()).collect();
    let text = format!("foreach i {{{}}} {{\n{body}\n}}\n", list.join(" "));
    let v: Arc<dyn DesignView> = view.clone();
    ALLOC.reset();
    let t = Instant::now();
    let (m, _) = read(
        &[PathBuf::from("/upf/main.upf")],
        Box::new(One(Arc::from(text.as_str()))),
        v,
        &ReadOpts::default(),
    )
    .unwrap();
    let secs = t.elapsed().as_secs_f64();
    let bytes = ALLOC.total();
    drop(m);
    (secs, bytes)
}

const FIND: &str = " set p c[expr {$i % 100}]/s[expr {$i / 100}]\n set e [find_objects $p -pattern {i*}]\n create_power_domain PD$i -elements $e";
const PLAIN: &str = " set p c[expr {$i % 100}]/s[expr {$i / 100}]\n set e {}\n foreach k {0 1 2 3 4 5 6 7 8 9} { lappend e $p/i$k }\n create_power_domain PD$i -elements $e";

/// The cost of one more iteration: (seconds, bytes) between 100 and 1100 iterations.
fn per_iteration(view: &Arc<Big>, body: &str) -> (f64, usize, f64, usize) {
    let _ = run(view, 1, body);
    let (t1, a1) = run(view, 1, body);
    let (t100, a100) = run(view, 100, body);
    let (t1100, a1100) = run(view, 1100, body);
    (
        (t1100 - t100) / 1000.0,
        (a1100 - a100) / 1000,
        t1,
        a1.max(a100.min(a1)),
    )
}

#[test]
#[ignore = "measure: run on demand"]
fn find_objects_cost_is_bound_by_the_index() {
    let large = Arc::new(big(1000, 100, 10));
    let small = Arc::new(big(100, 11, 10));
    assert_eq!(large.scopes.len(), 101_001);
    assert_eq!(small.scopes.len(), 1_201);
    let (tl, al, first_t, first_a) = per_iteration(&large, FIND);
    let (ts, a_s, _, _) = per_iteration(&small, FIND);
    let (tp, ap, _, _) = per_iteration(&large, PLAIN);
    eprintln!(
        "large design: 101001 scopes, 1.01M leaf cells; small design: 1201 scopes\n\
         first iteration, large (index build included): {first_t:.4} s, {first_a} bytes requested\n\
         one more find_objects + create_power_domain: large {:.1} us, {al} bytes; small {:.1} us, {a_s} bytes\n\
         one more create_power_domain with ten literal elements, no search: large {:.1} us, {ap} bytes",
        tl * 1e6,
        ts * 1e6,
        tp * 1e6
    );
    // One more domain costs the same on a design 90 times larger: the search follows the
    // index, not the design.
    assert!(al <= a_s + a_s / 10 + 4096, "{al} vs {a_s} bytes");
    assert!(tl <= ts * 3.0 + 50e-6, "{tl} vs {ts} s");
    // And it is cheap next to building the index.
    assert!(tl * 100.0 < first_t, "{tl} vs {first_t}");
}

const APPLY: &str = " if {$i == 0} {define_power_model CELL {}}\n set_scope c[expr {$i % 100}]/s[expr {$i / 100}]\n apply_power_model CELL\n set_scope /";

#[test]
#[ignore = "measure: run on demand"]
fn apply_power_model_without_elements_cost_is_bound_by_the_answer() {
    // Each call applies the model to the ten cells of one scope. The answer has the same size
    // on both designs, so the cost of one more call is the same: the table of the instances by
    // model is built once (it is in the first iterations, not in the difference).
    let large = Arc::new(big(1000, 100, 10));
    let small = Arc::new(big(100, 11, 10));
    let (tl, al, first_t, _) = per_iteration(&large, APPLY);
    let (ts, a_s, _, _) = per_iteration(&small, APPLY);
    eprintln!(
        "one more apply_power_model without -elements: large {:.1} us, {al} bytes; small {:.1} us, {a_s} bytes; first iteration, large {first_t:.4} s",
        tl * 1e6,
        ts * 1e6
    );
    assert!(al <= a_s + a_s / 10 + 4096, "{al} vs {a_s} bytes");
    assert!(tl <= ts * 3.0 + 50e-6, "{tl} vs {ts} s");
    assert!(tl * 100.0 < first_t, "{tl} vs {first_t}");
}

/// A domain with `n` elements, an update that repeats them all and an exclude list of half of
/// them: wall time in seconds.
fn long_lists(view: &Arc<Big>, n: usize, atomic: &str) -> f64 {
    let list: Vec<String> = (0..n)
        .map(|k| format!("c{}/s{}/i0", k % 1000, k / 1000))
        .collect();
    let half: Vec<String> = list.iter().step_by(2).cloned().collect();
    let text = format!(
        "create_power_domain PD {atomic} -elements {{{l}}} -exclude_elements {{{h}}}\n\
         create_power_domain PD -update -elements {{{l}}}\n",
        l = list.join(" "),
        h = half.join(" ")
    );
    let v: Arc<dyn DesignView> = view.clone();
    let t = Instant::now();
    let (m, _) = read(
        &[PathBuf::from("/upf/main.upf")],
        Box::new(One(Arc::from(text.as_str()))),
        v,
        &ReadOpts::default(),
    )
    .unwrap();
    let secs = t.elapsed().as_secs_f64();
    drop(m);
    secs
}

#[test]
#[ignore = "measure: run on demand"]
fn element_lists_cost_follows_their_length() {
    let large = Arc::new(big(1000, 100, 10));
    for atomic in ["", "-atomic"] {
        let _ = long_lists(&large, 1000, atomic);
        let t4 = long_lists(&large, 10_000, atomic);
        let t5 = long_lists(&large, 100_000, atomic);
        eprintln!("atomic={atomic:?}: 10^4 elements {t4:.3} s, 10^5 elements {t5:.3} s");
        // Ten times the elements: linear is 10 times the time; a quadratic pass is 100 times.
        assert!(t5 < t4 * 30.0 + 0.5, "{t5} vs {t4} s");
    }
}
