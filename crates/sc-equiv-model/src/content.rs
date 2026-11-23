//! Groups the modules of a netlist by content, with the checker's own walk and digest.
//!
//! A synthesised netlist has one module per distinct content, but the checker does not take
//! that on trust: it walks the hierarchy of the model itself, finds the modules of equal
//! content and pairs each group with the Gold (RTL) module at the path of its first
//! occurrence. Nothing is read from the record of the synthesis or from `sc-db`.
//!
//! The input is a model whose ids name something (`verify` checks it in full): a module id
//! that names nothing is `EQV0305`, a recursive hierarchy `EQV0306`.
//!
//! # Content
//!
//! Two modules have equal content when their rows are equal (ports, signals, nodes, registers,
//! latches, clock gates, instances, the wires of the module and its side conditions, with
//! signals by local position and names as written) and each instance has the same name,
//! connections and a callee of equal content (a library cell: equal target). The module name
//! is not content. A full compare of the rows, with the callees compared by class, decides. A
//! digest only finds the candidates, so a collision costs a compare and never a wrong merge.
//!
//! The digest ([`sc_core::digest::Digest`], fields, no text of a `Debug`) hashes: for each port
//! its name, direction and signal; for each signal its width and name; for each node its op (a
//! tag per variant and its fields, constants as two bits per bit), operands and result; for
//! each register, latch and clock gate its signals, edge or level, names and constants; for
//! each instance its name, the port, direction and signal of each connection, and the digest
//! of its callee or the name of its cell; the number of wires and of side conditions, and the
//! signal of each side condition. Names are hashed as bytes, widths and local ids as `u32`.
//! The cell dependencies and clock pins, the wires and the diagnostics of the side conditions
//! are left to the full compare (by value).
//!
//! # Order of the groups
//!
//! The groups are in the order of the first occurrence of their content in the depth-first walk
//! (instances in their order, the top first). The occurrences of a group are in walk order, and
//! the Gold module of a group is the one at the path of its first occurrence. This order is
//! the rule: nothing else decides it, so it is the same at any thread count.
//!
//! # Cost and parallelism
//!
//! Modules are taken bottom-up in levels (the height of a module is one more than that of its
//! tallest callee); modules of equal content have equal height, so a class never spans two
//! levels. The top has one occurrence and is not digested. In a level, the digests are built in
//! parallel, then the modules are bucketed by digest (serial, one map step per module). The
//! buckets are classified in parallel, as `sc-bit` `merge` does: a bucket of one module is its
//! own class; a small bucket is classified inside one task, small buckets together as tasks of
//! equal row count; a large bucket is classified alone, its members compared in parallel with
//! its next representative, round by round, so the unmatched go on and the lowest of them leads
//! the next round. Chunks are sized by the number of rows, not of modules, and workers take
//! chunks from a counter, so a large module does not leave a thread with a tail. The result
//! never depends on the thread count: a chunk result goes to its own slot and a class is its
//! lowest member.
//!
//! The serial parts are: the walk to the levels and the occurrence list (as long as the list
//! of occurrences, which the result carries; iterative, no recursion), the bucket maps (one
//! step per module) and the final grouping (one step per occurrence).
//!
//! Memory: no module or row is copied. A task holds a hasher and references, so the extra
//! memory is 32 bytes of digest and one class per module, plus one task state for each
//! thread: threads times the largest content under comparison, which is read in place.

use std::collections::HashMap;
use std::ops::Range;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use sc_api::diag::Diagnostic;
use sc_core::digest::Digest;
use sc_core::hier_name::HierPath;

use crate::codes::{EQV0305, EQV0306, EQV0361, EQV0362};
use crate::ir::{
    Base, Bit4, Bits4, ClockGate, DeclName, Dir, Edge, Inst, InstTarget, Latch, Level, Model,
    ModuleId, Node, Op, Port, Reg, SelectForm, Selector, Sig, SigId,
};

/// Why the grouping stopped: a diagnostic with its own code.
pub type Refusal = Diagnostic;

/// The occurrences of one content of the netlist and the Gold module that stands for it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Group {
    /// The netlist module of the first occurrence.
    pub netlist_module: ModuleId,
    /// Every occurrence, as the path from the top, in depth-first instance order. The top is
    /// the root path.
    pub occurrences: Vec<HierPath>,
    /// The Gold module at the path of the first occurrence.
    pub gold: ModuleId,
}

/// The groups of a netlist, in the order of the first occurrence of their content in the
/// depth-first walk (the top first). The order is the rule: it does not depend on the thread
/// count.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ContentGroups {
    /// The groups.
    pub groups: Vec<Group>,
}

/// `EQV0305` for `what` (in module `module`, or in no module for `usize::MAX`) naming the module
/// id `id` of a model with `of` modules.
fn bad_id(m: &Model, module: usize, what: &str, id: u32, of: usize) -> Refusal {
    let place = m
        .modules
        .get(module)
        .map_or_else(String::new, |x| format!("module {}: ", x.name));
    Diagnostic::new(
        EQV0305,
        format!("{place}{what} names id {id}, but the model has {of} modules"),
    )
}

fn cycle(m: &Model, chain: &[usize], again: usize) -> Refusal {
    let mut names: Vec<&str> = chain.iter().map(|&i| m.modules[i].name.as_str()).collect();
    names.push(m.modules[again].name.as_str());
    Diagnostic::new(
        EQV0306,
        format!("the module hierarchy is recursive: {}", names.join(" -> ")),
    )
}

fn check_top(m: &Model) -> Result<(), Refusal> {
    if m.top.index() < m.modules.len() {
        Ok(())
    } else {
        Err(bad_id(m, usize::MAX, "the top", m.top.0, m.modules.len()))
    }
}

/// Every occurrence of a module below the top, depth first, instances in order, as the path of
/// the instance names from the top and the module. The top is the root path. An instance of a
/// library cell has none.
///
/// # Errors
/// `EQV0305` for an instance whose module is not in the model, `EQV0306` for an instance of a
/// module on its own path.
pub fn occurrences_of(m: &Model) -> Result<Vec<(HierPath, ModuleId)>, Refusal> {
    check_top(m)?;
    let mut out = vec![(HierPath::root(), m.top)];
    let mut on_path = vec![false; m.modules.len()];
    on_path[m.top.index()] = true;
    // Module, next instance, path of the module.
    let mut stack: Vec<(usize, usize, HierPath)> = vec![(m.top.index(), 0, HierPath::root())];
    while let Some((module, next, path)) = stack.last_mut() {
        let module = *module;
        let Some(inst) = m.modules[module].insts.get(*next) else {
            on_path[module] = false;
            stack.pop();
            continue;
        };
        *next += 1;
        let InstTarget::Module(child) = &inst.target else {
            continue;
        };
        if child.index() >= m.modules.len() {
            return Err(bad_id(
                m,
                module,
                &format!("the instance {}", inst.name.display()),
                child.0,
                m.modules.len(),
            ));
        }
        let child = child.index();
        if on_path[child] {
            let chain: Vec<usize> = stack.iter().map(|s| s.0).collect();
            let from = chain.iter().position(|&c| c == child).unwrap_or(0);
            return Err(cycle(m, &chain[from..], child));
        }
        let here = path.concat(&inst.name);
        on_path[child] = true;
        out.push((here.clone(), ModuleId(n32(child))));
        stack.push((child, 0, here));
    }
    Ok(out)
}

/// The side conditions of each module, as indices into `Model::side_conditions`, in model
/// order. Wires and side conditions that name no module are `EQV0305`.
fn side_by_module(m: &Model) -> Result<Vec<Vec<u32>>, Refusal> {
    let n = m.modules.len();
    for k in m.wires.keys() {
        if *k as usize >= n {
            return Err(bad_id(m, usize::MAX, "a wire entry", *k, n));
        }
    }
    let mut out = vec![Vec::new(); n];
    for (i, s) in m.side_conditions.iter().enumerate() {
        let Some(list) = out.get_mut(s.module.index()) else {
            return Err(bad_id(m, usize::MAX, "a side condition", s.module.0, n));
        };
        list.push(n32(i));
    }
    Ok(out)
}

/// The modules below the top (the top left out), grouped by height (leaves first), each level
/// in id order. The height of a module is one more than that of its tallest callee.
fn levels(m: &Model) -> Result<Vec<Vec<usize>>, Refusal> {
    check_top(m)?;
    let n = m.modules.len();
    // 0 new, 1 open, 2 done.
    let mut state = vec![0u8; n];
    let mut post: Vec<usize> = Vec::new();
    let mut stack: Vec<(usize, usize)> = vec![(m.top.index(), 0)];
    state[m.top.index()] = 1;
    while let Some((module, next)) = stack.last_mut() {
        let module = *module;
        let Some(inst) = m.modules[module].insts.get(*next) else {
            state[module] = 2;
            post.push(module);
            stack.pop();
            continue;
        };
        *next += 1;
        let InstTarget::Module(c) = &inst.target else {
            continue;
        };
        if c.index() >= n {
            return Err(bad_id(
                m,
                module,
                &format!("the instance {}", inst.name.display()),
                c.0,
                n,
            ));
        }
        let c = c.index();
        match state[c] {
            0 => {
                state[c] = 1;
                stack.push((c, 0));
            }
            1 => {
                let chain: Vec<usize> = stack.iter().map(|s| s.0).collect();
                let from = chain.iter().position(|&x| x == c).unwrap_or(0);
                return Err(cycle(m, &chain[from..], c));
            }
            _ => {}
        }
    }
    // Children come before parents in `post`, so every height is final when it is read.
    let mut height = vec![0usize; n];
    for &i in &post {
        for inst in &m.modules[i].insts {
            if let InstTarget::Module(c) = &inst.target {
                height[i] = height[i].max(height[c.index()] + 1);
            }
        }
    }
    post.retain(|&i| i != m.top.index());
    post.sort_unstable();
    let top = post.iter().map(|&i| height[i]).max().map_or(0, |h| h + 1);
    let mut out = vec![Vec::new(); top];
    for i in post {
        out[height[i]].push(i);
    }
    Ok(out)
}

// The hashed fields.

fn h_bits(d: &mut Digest, b: &Bits4) {
    d.u32(b.width());
    let mut packed = Vec::with_capacity(b.bits().len().div_ceil(4));
    for chunk in b.bits().chunks(4) {
        let mut byte = 0u8;
        for (k, bit) in chunk.iter().enumerate() {
            let v = match bit {
                Bit4::Zero => 0u8,
                Bit4::One => 1,
                Bit4::X => 2,
                Bit4::Z => 3,
            };
            byte |= v << (2 * k);
        }
        packed.push(byte);
    }
    d.bytes(&packed);
}

/// A count or an index of the model as the `u32` of its ids: the model numbers its modules,
/// signals and rows with `u32` ids, so every count and index of them fits.
#[allow(
    clippy::cast_possible_truncation,
    reason = "the model numbers its rows with u32 ids, so a count or an index of them fits"
)]
fn n32(x: usize) -> u32 {
    x as u32
}

fn h_name(d: &mut Digest, n: &DeclName) {
    d.u32(n32(n.pieces.len()));
    for p in &n.pieces {
        d.bytes(p.prefix.as_bytes()).u32(n32(p.selectors.len()));
        for s in &p.selectors {
            match s {
                Selector::Index(i) => d.u32(0).bytes(&i.to_le_bytes()),
                Selector::Range { msb, lsb } => {
                    d.u32(1).bytes(&msb.to_le_bytes()).bytes(&lsb.to_le_bytes())
                }
            };
        }
    }
}

fn h_names(d: &mut Digest, ns: &[DeclName]) {
    d.u32(n32(ns.len()));
    for n in ns {
        h_name(d, n);
    }
}

fn h_sig(d: &mut Digest, s: SigId) {
    d.u32(s.0);
}

fn h_opt_sig(d: &mut Digest, s: Option<SigId>) {
    match s {
        None => d.u32(0),
        Some(s) => d.u32(1).u32(s.0),
    };
}

fn dir_tag(x: Dir) -> u32 {
    match x {
        Dir::In => 0,
        Dir::Out => 1,
    }
}

fn edge_tag(x: Edge) -> u32 {
    match x {
        Edge::Pos => 0,
        Edge::Neg => 1,
    }
}

fn level_tag(x: Level) -> u32 {
    match x {
        Level::High => 0,
        Level::Low => 1,
    }
}

fn form_tag(x: SelectForm) -> u32 {
    match x {
        SelectForm::Cond => 0,
        SelectForm::If => 1,
        SelectForm::Case => 2,
        SelectForm::Unique => 3,
        SelectForm::Priority => 4,
    }
}

#[allow(
    clippy::too_many_lines,
    reason = "the op digest is a table with one arm per op"
)]
fn h_op(d: &mut Digest, op: &Op) {
    // One tag per variant; no wildcard, so a new op does not compile until it has a tag.
    match op {
        Op::Const(b) => {
            d.u32(0);
            h_bits(d, b);
        }
        Op::Not => {
            d.u32(1);
        }
        Op::And => {
            d.u32(2);
        }
        Op::Or => {
            d.u32(3);
        }
        Op::Xor => {
            d.u32(4);
        }
        Op::Xnor => {
            d.u32(5);
        }
        Op::RedAnd => {
            d.u32(6);
        }
        Op::RedOr => {
            d.u32(7);
        }
        Op::RedXor => {
            d.u32(8);
        }
        Op::RedNand => {
            d.u32(9);
        }
        Op::RedNor => {
            d.u32(10);
        }
        Op::RedXnor => {
            d.u32(11);
        }
        Op::TwoState => {
            d.u32(12);
        }
        Op::LogNot => {
            d.u32(13);
        }
        Op::LogAnd => {
            d.u32(14);
        }
        Op::LogOr => {
            d.u32(15);
        }
        Op::Add => {
            d.u32(16);
        }
        Op::Sub => {
            d.u32(17);
        }
        Op::Neg => {
            d.u32(18);
        }
        Op::Mul => {
            d.u32(19);
        }
        Op::Div { signed } => {
            d.u32(20).u32(u32::from(*signed));
        }
        Op::Mod { signed } => {
            d.u32(21).u32(u32::from(*signed));
        }
        Op::Lt { signed } => {
            d.u32(22).u32(u32::from(*signed));
        }
        Op::Le { signed } => {
            d.u32(23).u32(u32::from(*signed));
        }
        Op::Gt { signed } => {
            d.u32(24).u32(u32::from(*signed));
        }
        Op::Ge { signed } => {
            d.u32(25).u32(u32::from(*signed));
        }
        Op::Eq => {
            d.u32(26);
        }
        Op::Ne => {
            d.u32(27);
        }
        Op::CaseEq => {
            d.u32(28);
        }
        Op::CaseNe => {
            d.u32(29);
        }
        Op::WildEq { pattern } => {
            d.u32(30);
            h_bits(d, pattern);
        }
        Op::WildNe { pattern } => {
            d.u32(31);
            h_bits(d, pattern);
        }
        Op::Shl => {
            d.u32(32);
        }
        Op::Shr => {
            d.u32(33);
        }
        Op::AShr => {
            d.u32(34);
        }
        Op::Concat => {
            d.u32(35);
        }
        Op::Repl(n) => {
            d.u32(36).u32(*n);
        }
        Op::Slice { lo, width } => {
            d.u32(37).u32(*lo).u32(*width);
        }
        Op::DynSlice { width, base } => {
            let b = match base {
                Base::Up => 0,
                Base::Down => 1,
            };
            d.u32(38).u32(*width).u32(b);
        }
        Op::Ext { signed, width } => {
            d.u32(39).u32(u32::from(*signed)).u32(*width);
        }
        Op::Mux { form } => {
            d.u32(40).u32(form_tag(*form));
        }
        Op::Select { form, wild } => {
            d.u32(41).u32(form_tag(*form)).u32(n32(wild.len()));
            for w in wild {
                d.u32(n32(w.len()));
                let packed: Vec<u8> = w
                    .chunks(8)
                    .map(|c| {
                        c.iter()
                            .enumerate()
                            .fold(0u8, |a, (k, b)| a | (u8::from(*b) << k))
                    })
                    .collect();
                d.bytes(&packed);
            }
        }
        Op::Tristate { en, d: data } => {
            d.u32(42).u32(en.0).u32(data.0);
        }
        Op::Resolve => {
            d.u32(43);
        }
        Op::Undriven => {
            d.u32(44);
        }
        Op::Free => {
            d.u32(45);
        }
    }
}

fn h_port(d: &mut Digest, p: &Port) {
    h_name(d, &p.name);
    d.u32(dir_tag(p.dir)).u32(p.sig.0);
}

fn h_sigrow(d: &mut Digest, s: &Sig) {
    d.u32(s.width);
    match &s.name {
        None => d.u32(0),
        Some(n) => {
            d.u32(1);
            h_name(d, n);
            d.u32(0)
        }
    };
}

fn h_node(d: &mut Digest, n: &Node) {
    h_op(d, &n.op);
    d.u32(n32(n.args.len()));
    for a in &n.args {
        h_sig(d, *a);
    }
    h_sig(d, n.out);
}

#[allow(
    clippy::many_single_char_names,
    reason = "the fields of a register row read as the letters of the model (d, q, s, l, v)"
)]
fn h_reg(d: &mut Digest, r: &Reg) {
    h_names(d, &r.name.0);
    h_sig(d, r.clk);
    d.u32(edge_tag(r.edge));
    h_sig(d, r.d);
    h_opt_sig(d, r.en);
    match &r.sync_rst {
        None => d.u32(0),
        Some((s, v)) => {
            d.u32(1).u32(s.0);
            h_bits(d, v);
            d.u32(0)
        }
    };
    match &r.async_rst {
        None => d.u32(0),
        Some((s, l, v)) => d.u32(1).u32(s.0).u32(level_tag(*l)).u32(v.0),
    };
    match &r.init {
        None => d.u32(0),
        Some(v) => {
            d.u32(1);
            h_bits(d, v);
            d.u32(0)
        }
    };
    h_sig(d, r.q);
}

fn h_latch(d: &mut Digest, l: &Latch) {
    h_names(d, &l.name.0);
    d.u32(l.en.0)
        .u32(level_tag(l.en_level))
        .u32(l.d.0)
        .u32(l.q.0);
}

fn h_gate(d: &mut Digest, g: &ClockGate) {
    d.u32(g.clk.0).u32(g.en.0).u32(g.te.0).u32(g.gclk.0);
}

fn h_inst(d: &mut Digest, i: &Inst, child: &[[u8; 32]]) {
    d.bytes(i.name.as_flat().as_bytes()).u32(n32(i.conns.len()));
    for c in &i.conns {
        d.bytes(c.port.as_bytes()).u32(dir_tag(c.dir)).u32(c.sig.0);
    }
    match &i.target {
        InstTarget::Module(c) => d.u32(0).bytes(&child[c.index()]),
        InstTarget::Cell(c) => d.u32(1).bytes(c.name.as_bytes()),
    };
}

fn rows<'a, T: 'a>(d: &mut Digest, tag: &str, items: &'a [T], h: impl Fn(&mut Digest, &'a T)) {
    d.bytes(tag.as_bytes()).u32(n32(items.len()));
    for x in items {
        h(d, x);
    }
}

/// The digest of the rows of module `i`, with the digest of each callee for its instances.
fn body_digest(m: &Model, i: usize, side: &[u32], child: &[[u8; 32]]) -> [u8; 32] {
    let module = &m.modules[i];
    let mut d = Digest::new("sc.equiv.model.content");
    rows(&mut d, "ports", &module.ports, h_port);
    rows(&mut d, "sigs", &module.sigs, h_sigrow);
    rows(&mut d, "nodes", &module.nodes, h_node);
    rows(&mut d, "regs", &module.regs, h_reg);
    rows(&mut d, "latches", &module.latches, h_latch);
    rows(&mut d, "gates", &module.clock_gates, h_gate);
    d.bytes(b"insts").u32(n32(module.insts.len()));
    for x in &module.insts {
        h_inst(&mut d, x, child);
    }
    let wires = m.wires.get(&n32(i)).map_or(&[][..], Vec::as_slice);
    d.bytes(b"wires").u32(n32(wires.len()));
    for w in wires {
        d.u32(n32(w.members.len()));
    }
    d.bytes(b"side").u32(n32(side.len()));
    for &s in side {
        h_sig(&mut d, m.side_conditions[s as usize].sig);
    }
    d.finish()
}

// The full compare.

fn same_inst(a: &Inst, b: &Inst, class: &[usize]) -> bool {
    a.name == b.name
        && a.conns == b.conns
        && match (&a.target, &b.target) {
            (InstTarget::Module(x), InstTarget::Module(y)) => class[x.index()] == class[y.index()],
            (InstTarget::Cell(x), InstTarget::Cell(y)) => x == y,
            _ => false,
        }
}

/// The full compare of modules `a` and `b`: every row equal, callees of the same class, the
/// wires and side conditions equal by value.
#[allow(
    clippy::many_single_char_names,
    reason = "the compare reads two modules a and b, their rows x and y and their side conditions p and q"
)]
fn same_body(m: &Model, side: &[Vec<u32>], a: usize, b: usize, class: &[usize]) -> bool {
    let (x, y) = (&m.modules[a], &m.modules[b]);
    let wires = |i: usize| m.wires.get(&n32(i)).map_or(&[][..], Vec::as_slice);
    x.ports == y.ports
        && x.sigs == y.sigs
        && x.nodes == y.nodes
        && x.regs == y.regs
        && x.latches == y.latches
        && x.clock_gates == y.clock_gates
        && x.insts.len() == y.insts.len()
        && x.insts
            .iter()
            .zip(&y.insts)
            .all(|(p, q)| same_inst(p, q, class))
        && wires(a) == wires(b)
        && side[a].len() == side[b].len()
        && side[a].iter().zip(&side[b]).all(|(&p, &q)| {
            let (p, q) = (
                &m.side_conditions[p as usize],
                &m.side_conditions[q as usize],
            );
            p.sig == q.sig && p.refusal == q.refusal
        })
}

/// The cost of a module: its rows.
fn cost(m: &Model, i: usize) -> usize {
    let x = &m.modules[i];
    1 + x.ports.len()
        + x.sigs.len()
        + x.nodes.len()
        + x.regs.len()
        + x.latches.len()
        + x.clock_gates.len()
        + x.insts.len()
        + m.wires.get(&n32(i)).map_or(0, Vec::len)
}

/// The smallest cost worth a chunk of its own.
const MIN_CHUNK: usize = 4096;
/// Chunks for each thread, so that one thread does not wait for a long last chunk.
const CHUNKS_PER_THREAD: usize = 4;

/// Splits items with the given costs into runs of about equal total cost.
fn split_by_cost(costs: &[usize], threads: usize) -> Vec<Range<usize>> {
    let total: usize = costs.iter().sum();
    let want = (total / (threads.max(1) * CHUNKS_PER_THREAD)).max(MIN_CHUNK);
    let mut out = Vec::new();
    let (mut start, mut acc) = (0, 0);
    for (i, c) in costs.iter().enumerate() {
        acc += c;
        if acc >= want {
            out.push(start..i + 1);
            start = i + 1;
            acc = 0;
        }
    }
    if start < costs.len() {
        out.push(start..costs.len());
    }
    out
}

/// `f` over runs of items of about equal cost, on `threads` workers that take runs from a
/// counter; the results in item order.
#[allow(
    clippy::disallowed_methods,
    reason = "a run result goes to the slot of its run, so the result does not depend on the \
              thread count or the order in which threads finish; sc_kernel is out of reach of \
              this closed crate"
)]
fn par_runs<R: Send>(
    costs: &[usize],
    threads: usize,
    f: impl Fn(Range<usize>) -> Vec<R> + Sync,
) -> Vec<R> {
    let runs = split_by_cost(costs, threads);
    if threads <= 1 || runs.len() <= 1 {
        return runs.into_iter().flat_map(&f).collect();
    }
    let slots: Vec<Mutex<Option<Vec<R>>>> = runs.iter().map(|_| Mutex::new(None)).collect();
    let next = AtomicUsize::new(0);
    std::thread::scope(|s| {
        for _ in 0..threads.min(runs.len()) {
            s.spawn(|| {
                loop {
                    let k = next.fetch_add(1, Ordering::Relaxed);
                    let Some(run) = runs.get(k) else { break };
                    let out = f(run.clone());
                    if let Ok(mut slot) = slots[k].lock() {
                        *slot = Some(out);
                    }
                }
            });
        }
    });
    slots
        .into_iter()
        .flat_map(|s| s.into_inner().ok().flatten().unwrap_or_default())
        .collect()
}

/// A bucket of at most this many members is classified inside one task.
const SMALL_BUCKET: usize = 8;

/// The class of each member of a bucket of equal digests: its lowest member of equal content.
/// The first member leads; the others are compared with it, in parallel when `par` is set; the
/// unmatched go to the next round, led by the lowest of them.
fn classify(
    m: &Model,
    side: &[Vec<u32>],
    class: &[usize],
    members: &[usize],
    threads: usize,
) -> Vec<usize> {
    let mut out = vec![0usize; members.len()];
    let mut rest: Vec<usize> = (0..members.len()).collect();
    while !rest.is_empty() {
        let lead = members[rest[0]];
        out[rest[0]] = lead;
        let others = &rest[1..];
        let costs: Vec<usize> = others.iter().map(|&k| cost(m, members[k])).collect();
        let hits: Vec<bool> = par_runs(&costs, threads, |r| {
            others[r]
                .iter()
                .map(|&k| same_body(m, side, lead, members[k], class))
                .collect()
        });
        let mut next = Vec::new();
        for (&k, hit) in others.iter().zip(hits) {
            if hit {
                out[k] = lead;
            } else {
                next.push(k);
            }
        }
        rest = next;
    }
    out
}

fn classes(m: &Model, threads: usize, equal_digests: bool) -> Result<Vec<usize>, Refusal> {
    let levels = levels(m)?;
    let side = side_by_module(m)?;
    let n = m.modules.len();
    let mut digest = vec![[0u8; 32]; n];
    let mut class = vec![usize::MAX; n];
    // The top is alone in its class: it has one occurrence.
    class[m.top.index()] = m.top.index();
    for level in &levels {
        let costs: Vec<usize> = level.iter().map(|&i| cost(m, i)).collect();
        let done: Vec<[u8; 32]> = if equal_digests {
            vec![[0u8; 32]; level.len()]
        } else {
            par_runs(&costs, threads, |r| {
                level[r]
                    .iter()
                    .map(|&i| body_digest(m, i, &side[i], &digest))
                    .collect()
            })
        };
        // Buckets of equal digest, in the order of their first member (level order).
        let mut slot: HashMap<[u8; 32], usize> = HashMap::new();
        let mut buckets: Vec<Vec<usize>> = Vec::new();
        for (&i, d) in level.iter().zip(&done) {
            digest[i] = *d;
            let k = *slot.entry(*d).or_insert_with(|| {
                buckets.push(Vec::new());
                buckets.len() - 1
            });
            buckets[k].push(i);
        }
        for b in buckets.iter().filter(|b| b.len() == 1) {
            class[b[0]] = b[0];
        }
        let small: Vec<&Vec<usize>> = buckets
            .iter()
            .filter(|b| b.len() > 1 && b.len() <= SMALL_BUCKET)
            .collect();
        let small_costs: Vec<usize> = small
            .iter()
            .map(|b| b.iter().map(|&i| cost(m, i)).sum())
            .collect();
        let small_done: Vec<Vec<usize>> = par_runs(&small_costs, threads, |r| {
            small[r]
                .iter()
                .map(|b| classify(m, &side, &class, b, 1))
                .collect()
        });
        for (b, cls) in small.iter().zip(small_done) {
            for (&i, c) in b.iter().zip(cls) {
                class[i] = c;
            }
        }
        for b in buckets.iter().filter(|b| b.len() > SMALL_BUCKET) {
            let cls = classify(m, &side, &class, b, threads);
            for (&i, c) in b.iter().zip(cls) {
                class[i] = c;
            }
        }
    }
    Ok(class)
}

/// Groups the netlist occurrences by the content of their module and pairs each group with a
/// Gold module on `threads` workers. The Gold reference of a group is the Gold module at the
/// path of its first occurrence; every other occurrence must have a Gold module of equal
/// content. The groups, and their order (first occurrence), do not depend on `threads`.
///
/// # Errors
/// `EQV0361` when two occurrences of one netlist content have Gold modules of different
/// content (the message names both paths), `EQV0362` when an occurrence has no Gold module at
/// its path, `EQV0305` and `EQV0306` for a model that is not usable (see the header).
pub fn group_by_content(
    imp: &Model,
    gold: &Model,
    threads: usize,
) -> Result<ContentGroups, Refusal> {
    group(imp, gold, threads, false)
}

/// [`group_by_content`] with every digest equal: the test hook that shows the full compare
/// decides.
///
/// # Errors
/// As [`group_by_content`].
#[cfg(any(test, feature = "testing"))]
pub fn group_by_content_with_equal_digests(
    imp: &Model,
    gold: &Model,
    threads: usize,
) -> Result<ContentGroups, Refusal> {
    group(imp, gold, threads, true)
}

fn group(
    imp: &Model,
    gold: &Model,
    threads: usize,
    equal_digests: bool,
) -> Result<ContentGroups, Refusal> {
    let net_occ = occurrences_of(imp)?;
    let gold_occ = occurrences_of(gold)?;
    let net_class = classes(imp, threads, equal_digests)?;
    let gold_class = classes(gold, threads, equal_digests)?;
    // Looked up by path only; never iterated.
    let gold_at: HashMap<&HierPath, ModuleId> = gold_occ.iter().map(|(p, g)| (p, *g)).collect();
    let mut groups: Vec<Group> = Vec::new();
    let mut index: HashMap<usize, usize> = HashMap::new();
    for (path, module) in &net_occ {
        let Some(&g) = gold_at.get(path) else {
            return Err(Diagnostic::new(
                EQV0362,
                format!(
                    "the netlist module {} at {} has no Gold module at that path",
                    imp.modules[module.index()].name,
                    shown(path)
                ),
            ));
        };
        let c = net_class[module.index()];
        match index.get(&c) {
            None => {
                index.insert(c, groups.len());
                groups.push(Group {
                    netlist_module: *module,
                    occurrences: vec![path.clone()],
                    gold: g,
                });
            }
            Some(&k) => {
                let first = &groups[k];
                if gold_class[first.gold.index()] != gold_class[g.index()] {
                    return Err(Diagnostic::new(
                        EQV0361,
                        format!(
                            "the netlist module {} is at {} and at {}, but the Gold modules {} and {} there differ in content",
                            imp.modules[first.netlist_module.index()].name,
                            shown(&first.occurrences[0]),
                            shown(path),
                            gold.modules[first.gold.index()].name,
                            gold.modules[g.index()].name
                        ),
                    ));
                }
                groups[k].occurrences.push(path.clone());
            }
        }
    }
    Ok(ContentGroups { groups })
}

fn shown(p: &HierPath) -> String {
    if p.is_root() {
        "the top".to_owned()
    } else {
        p.display()
    }
}
