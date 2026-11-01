//! A size profile of the one-clock encoding of one side: where the AND gates come from.
//!
//! [`profile`] encodes a model as [`crate::seq::one_clock`] does and attributes every AND gate
//! to the node of the flattened design whose blast added it, or to the next-state logic of the
//! registers. For each node it reports the gates, how many of them only the value rail reads,
//! only the x rail, both, or none of its outputs (dead inside the node), and how many are in the
//! cone of the roots of the side (latch next states, top outputs, cell input pins). It also runs
//! a structural x reachability over the model: the register bits and node bits that an x source
//! can reach, and the sources by kind.
//!
//! A measurement for `cargo xtask equiv gold-size`; nothing in the check reads it. The work is
//! linear in the AIG and the flattened design, plus the fixed point of the x reachability,
//! which adds a register bit at most once per round.

#![allow(
    clippy::too_many_lines,
    clippy::many_single_char_names,
    clippy::similar_names,
    clippy::cast_possible_truncation,
    clippy::case_sensitive_file_extension_comparisons,
    reason = "a measurement: one pass per table; counts fit in u32 for any model that encodes; \
              `.x` is the latch name suffix the encoder writes, not a file extension"
)]

use std::collections::{BTreeMap, BTreeSet};

use sc_api::diag::Diagnostic;

use crate::aig::aig::Node as AigNode;
use crate::aig::{Aig, AigBuilder, Lit};
use crate::blast::{Encoding, XLit};
use crate::ir::{Base, Bit4, Model, Module, Op, SigId};
use crate::rules::Rules;
use crate::seq::{ClockSpec, clock_nets_with};

/// What the encoder records for a profile.
#[derive(Default)]
pub(crate) struct Prof {
    /// For each node of the blasted module: its node in the flattened design and the range of
    /// AIG variables its blast added.
    pub node_spans: Vec<(usize, (u32, u32))>,
    /// The blasted module (the flattened design after `fold_wiring`).
    pub module: Option<Module>,
    /// The variables of the next-state logic of the registers.
    pub next_span: (u32, u32),
    /// The bits of every signal after the combinational pass.
    pub values: BTreeMap<SigId, Vec<XLit>>,
    /// The output of each register.
    pub reg_q: Vec<SigId>,
}

/// One node of the flattened design.
#[derive(Clone, Debug)]
pub struct NodeRow {
    /// The instance names along the path of the node.
    pub path: Vec<String>,
    /// The module of each prefix of `path`, the top first (one more entry than `path`).
    pub path_modules: Vec<String>,
    /// The op, by name.
    pub op: String,
    /// The declared name of the output in its module, when it has one.
    pub out_name: Option<String>,
    /// The width of the output.
    pub width: u32,
    /// The operand widths.
    pub arg_widths: Vec<u32>,
    /// The AND gates the blast added.
    pub ands: u32,
    /// Of those, read only by value rails of the outputs.
    pub v_only: u32,
    /// Read only by x rails of the outputs.
    pub x_only: u32,
    /// Read by both rails.
    pub both: u32,
    /// Read by no output of the node.
    pub dead: u32,
    /// In the cone of the roots of the side.
    pub live: u32,
    /// Left in the reduced graph (zero latches as 0, hashed, folded, cone), each new gate counted
    /// for the first old gate that makes it.
    pub reduced: u32,
    /// Output bits whose x rail is not the constant 0.
    pub x_bits: u32,
    /// Output bits that an x source can reach (structural, over the model).
    pub x_reach_bits: u32,
    /// Whether the node is an x source itself, and of which kind.
    pub x_source: Option<&'static str>,
    /// For an x source: the op and declared output name of the first node that reads it.
    pub x_reader: Option<(String, Option<String>)>,
}

/// The profile of one side.
#[derive(Clone, Debug, Default)]
pub struct Profile {
    /// The nodes of the flattened design that were blasted, in blast order.
    pub rows: Vec<NodeRow>,
    /// All AND gates.
    pub ands: u64,
    /// The gates in the cone of the roots.
    pub live: u64,
    /// The live gates after structural hashing and constant folding.
    pub strashed: u64,
    /// The gates of the reduced graph (zero latches as 0, hashed, folded, cone).
    pub reduced: u64,
    /// Reduced gates in the cone of value-rail roots only, x-rail roots only, and both.
    pub reduced_cones: (u64, u64, u64),
    /// The reduced gates of the next-state logic.
    pub next_reduced: u64,
    /// The zero latches: value latches and x latches.
    pub zero_latches: (u64, u64),
    /// The gates of the next-state logic of the registers, and the live ones among them.
    pub next: (u64, u64),
    /// The gates outside nodes and next-state logic (clock enables), and the live ones.
    pub other: (u64, u64),
    /// Live gates in the cone of value-rail roots only, of x-rail roots only, and of both.
    pub rail_cones: (u64, u64, u64),
    /// Value latches and x latches.
    pub latches: (u64, u64),
    /// Register bits that an x source can reach, of all register bits.
    pub x_reach_reg_bits: (u64, u64),
    /// For each register: the module path, the register name and width, and the bits an x
    /// source can reach.
    pub regs: Vec<(String, String, u32, u32)>,
}

/// Profiles the one-clock encoding of `m` in `enc`. `zeros` names, by variable, the latches that
/// are 0 in every reachable state (the search's `zero_latches`), or a what-if set; the reduced
/// counts take them as the constant 0
/// and rebuild the gates with structural hashing and constant folding, as the search AIG does.
///
/// # Errors
///
/// The diagnostics of [`crate::seq::clock_nets`] and [`crate::seq::one_clock`].
pub fn profile(
    m: &Model,
    clock: &ClockSpec,
    enc: Encoding,
    rules: &Rules,
    zeros: &dyn Fn(&Aig) -> Vec<u32>,
) -> Result<Profile, Vec<Diagnostic>> {
    let nets = clock_nets_with(m, clock, rules)?;
    let flat = &nets.flat;
    let fm = &flat.module;
    let reach = x_reach(fm);
    let reg_reach: Vec<Vec<bool>> = fm.regs.iter().map(|r| bits(&reach.sig, fm, r.q)).collect();
    let mut prof = Prof::default();
    let mut aig = AigBuilder::new();
    crate::seq::encode_profiled(m, &nets, enc, rules, &mut aig, &mut prof)?;
    let aig = aig
        .finish()
        .map_err(|e| vec![Diagnostic::new(crate::codes::EQV0320, e.to_string())])?;
    let n = aig.num_vars() as usize + 1;
    let fanin = |v: u32| match aig.node(v) {
        Some(AigNode::And(a, b)) => Some((a, b)),
        _ => None,
    };
    let is_and = |v: u32| matches!(aig.node(v), Some(AigNode::And(..)));

    // Roots: the latch next states, the top outputs and the cell input pins. The x latches of
    // what-if registers are no roots.
    let mut zero = vec![false; n];
    for v in zeros(&aig) {
        if let Some(z) = zero.get_mut(v as usize) {
            *z = true;
        }
    }
    let mut v_roots = Vec::new();
    let mut x_roots = Vec::new();
    // The roots of the reduced graph: the next states of the latches that are not zero.
    let mut rv_roots = Vec::new();
    let mut rx_roots = Vec::new();
    for l in aig.latches() {
        let x = l.name.ends_with(".x");
        if x {
            x_roots.push(l.next);
        } else {
            v_roots.push(l.next);
        }
        if !zero[l.var as usize] {
            if x {
                rx_roots.push(l.next);
            } else {
                rv_roots.push(l.next);
            }
        }
    }
    for (_, s) in &flat.outputs {
        for b in prof.values.get(s).map(Vec::as_slice).unwrap_or_default() {
            v_roots.push(b.v);
            x_roots.push(b.x);
            rv_roots.push(b.v);
            rx_roots.push(b.x);
        }
    }
    for (_, _, _, s) in &flat.cell_in {
        for b in prof.values.get(s).map(Vec::as_slice).unwrap_or_default() {
            v_roots.push(b.v);
            x_roots.push(b.x);
            rv_roots.push(b.v);
            rx_roots.push(b.x);
        }
    }
    let cone = |roots: &[Lit]| -> Vec<bool> {
        let mut seen = vec![false; n];
        let mut stack: Vec<u32> = roots.iter().map(|l| l.var()).collect();
        while let Some(v) = stack.pop() {
            if seen[v as usize] {
                continue;
            }
            seen[v as usize] = true;
            if let Some((a, b)) = fanin(v) {
                stack.push(a.var());
                stack.push(b.var());
            }
        }
        seen
    };
    let vc = cone(&v_roots);
    let xc = cone(&x_roots);
    let live: Vec<bool> = (0..n).map(|v| vc[v] || xc[v]).collect();
    let mut p = Profile::default();
    for v in 1..n as u32 {
        if !is_and(v) {
            continue;
        }
        p.ands += 1;
        let (a, b) = (vc[v as usize], xc[v as usize]);
        if a || b {
            p.live += 1;
        }
        match (a, b) {
            (true, false) => p.rail_cones.0 += 1,
            (false, true) => p.rail_cones.1 += 1,
            (true, true) => p.rail_cones.2 += 1,
            _ => {}
        }
    }
    p.strashed = strash_count(&aig, &live);
    // The reduced graph: zero latches as 0, rebuilt with hashing and folding, then the cone.
    let rb = rebuild(&aig, &zero);
    let map_roots = |roots: &[Lit]| -> Vec<u32> {
        roots
            .iter()
            .map(|l| rb.map[l.var() as usize] ^ u32::from(l.is_negated()))
            .collect()
    };
    let rvc = rb.cone(&map_roots(&rv_roots));
    let rxc = rb.cone(&map_roots(&rx_roots));
    let reduced: Vec<bool> = (0..n)
        .map(|v| {
            rb.creator[v] && {
                let w = (rb.map[v] >> 1) as usize;
                rvc[w] || rxc[w]
            }
        })
        .collect();
    for (v, &r) in reduced.iter().enumerate() {
        if r {
            p.reduced += 1;
            let w = (rb.map[v] >> 1) as usize;
            match (rvc[w], rxc[w]) {
                (true, false) => p.reduced_cones.0 += 1,
                (false, true) => p.reduced_cones.1 += 1,
                _ => p.reduced_cones.2 += 1,
            }
        }
    }
    for l in aig.latches().iter().filter(|l| zero[l.var as usize]) {
        if l.name.ends_with(".x") {
            p.zero_latches.1 += 1;
        } else {
            p.zero_latches.0 += 1;
        }
    }
    let count = |(s, e): (u32, u32), only_live: bool| -> u64 {
        (s + 1..=e)
            .filter(|v| is_and(*v) && (!only_live || live[*v as usize]))
            .count() as u64
    };
    p.next = (count(prof.next_span, false), count(prof.next_span, true));
    p.next_reduced = (prof.next_span.0 + 1..=prof.next_span.1)
        .filter(|v| reduced[*v as usize])
        .count() as u64;
    for l in aig.latches() {
        if l.name.ends_with(".x") {
            p.latches.1 += 1;
        } else {
            p.latches.0 += 1;
        }
    }

    // Per node.
    let mut node_total = 0u64;
    let mut node_live = 0u64;
    let names = |path: u32| -> (Vec<String>, Vec<String>) {
        let pn = flat.path_names[path as usize].clone();
        let mut mods = Vec::new();
        let mut prefix: Vec<String> = Vec::new();
        mods.push(m.modules[m.top.index()].name.clone());
        for name in &pn {
            prefix.push(name.clone());
            let idx = flat.path_names.iter().position(|q| *q == prefix);
            mods.push(idx.map_or_else(String::new, |i| {
                m.modules[flat.path_mod[i].index()].name.clone()
            }));
        }
        (pn, mods)
    };
    let mut path_cache: BTreeMap<u32, (Vec<String>, Vec<String>)> = BTreeMap::new();
    let src = sources(fm);
    let Some(bm) = prof.module.as_ref() else {
        return Err(vec![Diagnostic::new(
            crate::codes::EQV0320,
            "the encoder recorded no module",
        )]);
    };
    // The first reader of each signal, by position in the blasted module.
    let mut reader: BTreeMap<SigId, usize> = BTreeMap::new();
    for (i, n) in bm.nodes.iter().enumerate() {
        for a in &n.args {
            reader.entry(*a).or_insert(i);
        }
    }
    let name_of = |sub: usize| -> Option<String> {
        let fi = prof.node_spans.get(sub)?.0;
        let o = flat.node_org[fi];
        let module = &m.modules[flat.path_mod[o.path as usize].index()];
        let on = module.nodes.get(o.index as usize)?;
        module.sigs[on.out.index()]
            .name
            .as_ref()
            .map(ToString::to_string)
    };
    for (sub_i, (fi, (s, e))) in prof.node_spans.iter().enumerate() {
        let node = &bm.nodes[sub_i];
        let o = flat.node_org[*fi];
        let (path, path_modules) = path_cache
            .entry(o.path)
            .or_insert_with(|| names(o.path))
            .clone();
        let module = &m.modules[flat.path_mod[o.path as usize].index()];
        let out_name = match flat.node_kind[*fi] {
            crate::seq::NodeKind::Plain => module
                .nodes
                .get(o.index as usize)
                .and_then(|on| module.sigs[on.out.index()].name.as_ref())
                .map(ToString::to_string),
            crate::seq::NodeKind::AsyncReset(_) => Some("<async reset merge>".to_owned()),
        };
        let outs = prof.values.get(&node.out).cloned().unwrap_or_default();
        // Local cones inside the span.
        let inside = |v: u32| v > *s && v <= *e;
        let local = |roots: &mut dyn Iterator<Item = Lit>| -> Vec<u32> {
            let mut seen = Vec::new();
            let mut mark = BTreeSet::new();
            let mut stack: Vec<u32> = roots.map(Lit::var).filter(|v| inside(*v)).collect();
            while let Some(v) = stack.pop() {
                if !mark.insert(v) {
                    continue;
                }
                seen.push(v);
                if let Some((a, b)) = fanin(v) {
                    for c in [a.var(), b.var()] {
                        if inside(c) {
                            stack.push(c);
                        }
                    }
                }
            }
            seen
        };
        let lv: std::collections::BTreeSet<u32> =
            local(&mut outs.iter().map(|b| b.v)).into_iter().collect();
        let lx: std::collections::BTreeSet<u32> =
            local(&mut outs.iter().map(|b| b.x)).into_iter().collect();
        let mut row = NodeRow {
            path,
            path_modules,
            op: op_name(&node.op),
            out_name,
            width: bm.sigs[node.out.index()].width,
            arg_widths: node.args.iter().map(|a| bm.sigs[a.index()].width).collect(),
            ands: 0,
            v_only: 0,
            x_only: 0,
            both: 0,
            dead: 0,
            live: 0,
            reduced: 0,
            x_bits: outs.iter().filter(|b| b.x != Lit::FALSE).count() as u32,
            x_reach_bits: bits(&reach.sig, bm, node.out)
                .iter()
                .filter(|b| **b)
                .count() as u32,
            x_source: src.get(fi).copied(),
            x_reader: src.get(fi).and_then(|_| {
                let r = *reader.get(&node.out)?;
                Some((op_name(&bm.nodes[r].op), name_of(r)))
            }),
        };
        for v in s + 1..=*e {
            if !is_and(v) {
                continue;
            }
            row.ands += 1;
            if live[v as usize] {
                row.live += 1;
            }
            if reduced[v as usize] {
                row.reduced += 1;
            }
            match (lv.contains(&v), lx.contains(&v)) {
                (true, false) => row.v_only += 1,
                (false, true) => row.x_only += 1,
                (true, true) => row.both += 1,
                _ => row.dead += 1,
            }
        }
        node_total += u64::from(row.ands);
        node_live += u64::from(row.live);
        p.rows.push(row);
    }
    p.other = (
        p.ands - node_total - p.next.0,
        p.live - node_live - p.next.1,
    );
    for (ri, r) in fm.regs.iter().enumerate() {
        let o = flat.reg_org[ri];
        let w = fm.sigs[r.q.index()].width;
        let k = reg_reach[ri].iter().filter(|b| **b).count() as u32;
        p.x_reach_reg_bits.0 += u64::from(k);
        p.x_reach_reg_bits.1 += u64::from(w);
        p.regs.push((
            flat.paths[o.path as usize].clone(),
            r.name.to_string(),
            w,
            k,
        ));
    }
    Ok(p)
}

/// The graph rebuilt with the zero latches as 0, structural hashing and constant folding.
struct Rebuilt {
    /// The new literal of each old variable.
    map: Vec<u32>,
    /// The fanins of each new gate, by new variable minus `base`.
    gates: Vec<(u32, u32)>,
    /// The first new gate variable.
    base: u32,
    /// Whether the old gate made a new gate.
    creator: Vec<bool>,
}

impl Rebuilt {
    fn cone(&self, roots: &[u32]) -> Vec<bool> {
        let total = self.base as usize + self.gates.len();
        let mut seen = vec![false; total];
        let mut stack: Vec<u32> = roots.iter().map(|l| l >> 1).collect();
        while let Some(v) = stack.pop() {
            if seen[v as usize] {
                continue;
            }
            seen[v as usize] = true;
            if v >= self.base {
                let (a, b) = self.gates[(v - self.base) as usize];
                stack.push(a >> 1);
                stack.push(b >> 1);
            }
        }
        seen
    }
}

fn rebuild(aig: &Aig, zero: &[bool]) -> Rebuilt {
    let n = aig.num_vars() as usize + 1;
    let base = n as u32;
    let mut map: Vec<u32> = (0..n as u32)
        .map(|v| if zero[v as usize] { 0 } else { v * 2 })
        .collect();
    let mut creator = vec![false; n];
    let mut gates = Vec::new();
    let mut table: std::collections::HashMap<(u32, u32), u32> = std::collections::HashMap::new();
    for (v, a, b) in aig.ands() {
        let (mut x, mut y) = (
            map[a.var() as usize] ^ u32::from(a.is_negated()),
            map[b.var() as usize] ^ u32::from(b.is_negated()),
        );
        if x > y {
            std::mem::swap(&mut x, &mut y);
        }
        let r = if x == 0 || x == (y ^ 1) {
            0
        } else if x == 1 || x == y {
            y
        } else if let Some(&r) = table.get(&(x, y)) {
            r
        } else {
            let r = (base + gates.len() as u32) * 2;
            gates.push((x, y));
            table.insert((x, y), r);
            creator[v as usize] = true;
            r
        };
        map[v as usize] = r;
    }
    Rebuilt {
        map,
        gates,
        base,
        creator,
    }
}

/// The number of live gates after structural hashing and constant folding, in variable order.
fn strash_count(aig: &crate::aig::Aig, live: &[bool]) -> u64 {
    let n = aig.num_vars() as usize + 1;
    // The literal each variable maps to.
    let mut map: Vec<u32> = (0..n as u32).map(|v| v * 2).collect();
    let mut table: std::collections::HashMap<(u32, u32), u32> = std::collections::HashMap::new();
    let mut next = n as u32;
    let mut count = 0u64;
    let lit = |map: &Vec<u32>, l: Lit| map[l.var() as usize] ^ u32::from(l.is_negated());
    for (v, a, b) in aig.ands() {
        if !live[v as usize] {
            continue;
        }
        let (mut x, mut y) = (lit(&map, a), lit(&map, b));
        if x > y {
            std::mem::swap(&mut x, &mut y);
        }
        let r = if x == 0 || x == (y ^ 1) {
            0
        } else if x == 1 || x == y {
            y
        } else if let Some(&r) = table.get(&(x, y)) {
            r
        } else {
            let r = next * 2;
            next += 1;
            count += 1;
            table.insert((x, y), r);
            r
        };
        map[v as usize] = r;
    }
    count
}

fn op_name(op: &Op) -> String {
    let text = format!("{op:?}");
    text.split(|c: char| !c.is_ascii_alphanumeric())
        .next()
        .unwrap_or_default()
        .to_owned()
}

fn bits(map: &BTreeMap<SigId, Vec<bool>>, m: &Module, s: SigId) -> Vec<bool> {
    let w = m.sigs[s.index()].width as usize;
    let mut b = map.get(&s).cloned().unwrap_or_default();
    b.resize(w, false);
    b
}

/// The nodes that make an x from operands that are not x, by kind.
fn sources(m: &Module) -> BTreeMap<usize, &'static str> {
    let mut out = BTreeMap::new();
    for (i, n) in m.nodes.iter().enumerate() {
        if let Some(k) = source_kind(m, n) {
            out.insert(i, k);
        }
    }
    out
}

fn source_kind(m: &Module, n: &crate::ir::Node) -> Option<&'static str> {
    match &n.op {
        Op::Const(b) if b.bits().iter().any(|x| matches!(x, Bit4::X | Bit4::Z)) => Some("const-x"),
        Op::Undriven => Some("undriven"),
        Op::Div { .. } | Op::Mod { .. } => Some("div-by-zero"),
        Op::DynSlice { width, base } => {
            let vw = u64::from(m.sigs[n.args[0].index()].width);
            let iw = m.sigs[n.args[1].index()].width;
            let max = if iw >= 63 {
                u64::MAX >> 1
            } else {
                (1u64 << iw) - 1
            };
            let w = u64::from(*width);
            let oor = match base {
                Base::Up => max.saturating_add(w) > vw,
                Base::Down => w > 1 || max >= vw,
            };
            oor.then_some("dyn-slice-out-of-range")
        }
        _ => None,
    }
}

/// The structural x reachability of a flattened module.
struct Reach {
    sig: BTreeMap<SigId, Vec<bool>>,
}

/// The bits that an x source can reach, through nodes and registers, to a fixed point. Bit
/// precise through the ops that pass bits through (concatenation, replication, slices,
/// extension, the data of a mux or select); any other op with a reached operand bit, and a mux
/// or select with a reached selector or label bit, reaches every output bit. A wildcard label
/// bit is not read. A register reaches its output from its data, controls and initial value.
fn x_reach(m: &Module) -> Reach {
    let mut def: BTreeMap<SigId, usize> = BTreeMap::new();
    for (i, n) in m.nodes.iter().enumerate() {
        def.insert(n.out, i);
    }
    // A topological order of the nodes (the flattened design has no combinational loop).
    let mut order = Vec::new();
    let mut state = vec![0u8; m.nodes.len()];
    for root in 0..m.nodes.len() {
        if state[root] != 0 {
            continue;
        }
        let mut stack = vec![(root, false)];
        while let Some((i, done)) = stack.pop() {
            if done {
                state[i] = 2;
                order.push(i);
                continue;
            }
            if state[i] != 0 {
                continue;
            }
            state[i] = 1;
            stack.push((i, true));
            let n = &m.nodes[i];
            let mut reads = n.args.clone();
            if let Op::Tristate { en, d } = n.op {
                reads.push(en);
                reads.push(d);
            }
            for a in reads {
                if let Some(&j) = def.get(&a)
                    && state[j] == 0
                {
                    stack.push((j, false));
                }
            }
        }
    }
    let mut sig: BTreeMap<SigId, Vec<bool>> = BTreeMap::new();
    for r in &m.regs {
        if let Some(init) = &r.init {
            let b: Vec<bool> = init
                .bits()
                .iter()
                .map(|x| matches!(x, Bit4::X | Bit4::Z))
                .collect();
            if b.iter().any(|x| *x) {
                sig.insert(r.q, b);
            }
        }
    }
    loop {
        for &i in &order {
            let n = &m.nodes[i];
            let w = m.sigs[n.out.index()].width as usize;
            let args: Vec<Vec<bool>> = n.args.iter().map(|a| bits(&sig, m, *a)).collect();
            let any = |k: usize| args.get(k).is_some_and(|a| a.iter().any(|b| *b));
            let all = |v: bool| vec![v; w];
            let out = if source_kind(m, n).is_some() {
                all(true)
            } else {
                match &n.op {
                    Op::Const(_) | Op::Free => all(false),
                    Op::Concat | Op::Repl(_) | Op::Slice { .. } | Op::Ext { .. } => {
                        crate::blast::taint(&n.op, &args, w as u32, |_| false, false)
                    }
                    Op::Mux { .. } => {
                        if any(0) {
                            all(true)
                        } else {
                            crate::blast::taint(&n.op, &args, w as u32, |_| false, false)
                        }
                    }
                    Op::Select { wild, .. } => {
                        let mut hit = any(0);
                        for k in (1..args.len().saturating_sub(1)).step_by(2) {
                            let mask = wild.get(k / 2);
                            hit |= args[k]
                                .iter()
                                .enumerate()
                                .any(|(j, b)| *b && mask.is_none_or(|mm| mm.get(j) != Some(&true)));
                        }
                        if hit {
                            all(true)
                        } else {
                            crate::blast::taint(&n.op, &args, w as u32, |_| false, false)
                        }
                    }
                    Op::Tristate { en, d } => {
                        let hit = bits(&sig, m, *en).iter().any(|b| *b)
                            || bits(&sig, m, *d).iter().any(|b| *b);
                        all(hit)
                    }
                    _ => all((0..args.len()).any(any)),
                }
            };
            if out.iter().any(|b| *b) {
                sig.insert(n.out, out);
            }
        }
        // An x on the enable of a clock gate merges the hold into every register it clocks;
        // taken for every register, an over-approximation.
        let gate_hit = m.clock_gates.iter().any(|g| {
            [g.en, g.te]
                .iter()
                .any(|s| bits(&sig, m, *s).iter().any(|x| *x))
        }) || m
            .latches
            .iter()
            .any(|l| bits(&sig, m, l.d).iter().any(|x| *x));
        let mut changed = false;
        for r in &m.regs {
            let w = m.sigs[r.q.index()].width as usize;
            let mut b = bits(&sig, m, r.q);
            let d = bits(&sig, m, r.d);
            let ctl = gate_hit
                || r.en.is_some_and(|s| bits(&sig, m, s).iter().any(|x| *x))
                || r.sync_rst.as_ref().is_some_and(|(s, v)| {
                    bits(&sig, m, *s).iter().any(|x| *x) || !v.is_two_valued()
                })
                || r.async_rst.as_ref().is_some_and(|(s, _, v)| {
                    bits(&sig, m, *s).iter().any(|x| *x) || !v.is_two_valued()
                });
            for k in 0..w {
                let nb = b[k] || d[k] || ctl;
                if nb != b[k] {
                    b[k] = nb;
                    changed = true;
                }
            }
            if b.iter().any(|x| *x) {
                sig.insert(r.q, b);
            }
        }
        if !changed {
            break;
        }
    }
    Reach { sig }
}
