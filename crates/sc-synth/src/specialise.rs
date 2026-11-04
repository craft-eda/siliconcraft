//! Constants across kept module boundaries.
//!
//! With `hier.mode = keep` a module is lowered once and used by every instance, so a parent
//! that ties an input of a child to a constant leaves the child with logic on a value it never
//! takes, and a child output that is always constant leaves the parent with logic on it.
//! [`propagate_port_constants`] is interprocedural constant propagation (Callahan, Cooper,
//! Kennedy and Torczon 1986) in both directions:
//!
//! - down: an input bit of a module is constant when every instance connects the same constant
//!   to it. The constant replaces the input node inside the module;
//! - up: an output bit of a module whose driver is constant makes the matching output of every
//!   instance constant. The constant replaces the instance output node in the parent.
//!
//! Gates that a constant decides are folded (an AND with 0 or 1, an XOR with 0 or 1, equal or
//! complementary fanins), and the constants that follow cross the next boundary, until nothing
//! new is found. An input bit that two instances tie to different values, or that any instance
//! drives with a signal, is left alone (no cloning). A top never gets constants on its inputs,
//! even when another module instantiates it; a module that nothing instantiates has none.
//!
//! The ports stay as they are, so the interface and the instance connections do not change. The
//! gates that lose their readers are left in place: `synth.remove_unread` and the cover ignore
//! them.
//!
//! # Cost
//!
//! The pass is a worklist over replaced nodes. Every node is replaced at most once, and a
//! replaced node costs its readers (the gates, instance pins and output ports that read it, from
//! an index of its module). The index of a module is built, in one scan of its rows, the first
//! time one of its nodes is replaced, so the cost is the size of the modules that get a constant
//! plus the fanout of the replaced nodes, and a module that gets none is never scanned. The
//! start reads the instance pins and output ports of the design once. Memory is the replaced
//! nodes, the indexes of the touched modules and one counter per instance pin that is constant.
//!
//! # The check
//!
//! The pass has its own check, independent of the folding rules ([`Propagated::reference`],
//! [`Propagated::verify_premises`], [`check_propagation`]): the premises (every instance of a
//! module ties the bit to the constant; the callee drives the output with the constant) are read
//! again from the result, the module before the pass with only those constants substituted is
//! the reference, and every changed module of the result is compared with its reference by
//! `sc_check::check_comb`.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use sc_api::diag::Diagnostic;
use sc_bit::{BInstId, BModuleId, BitIr, BitPortDir, Lit, NodeId, NodeKind, name_key};
use sc_check::{CheckOpts, OutStatus, check_comb, comb_cut, pair};
use sc_kernel::Job;
use sc_sat::BatSolver;

use crate::codes::{SYN0120, SYN0121, SYN0122, SYN0123};

/// Why a node was replaced by a constant.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Premise {
    /// Every instance of the module ties input bit `index` (in port order) to the constant.
    Input {
        /// The position of the bit among the input bits of the module.
        index: usize,
    },
    /// The callee of `inst` drives its output `pin` (in port order) with the constant.
    Output {
        /// The instance.
        inst: BInstId,
        /// The position of the output bit among the output bits of the callee.
        pin: usize,
    },
}

/// A node of a module that the pass replaced by a constant because of a fact about the other
/// side of a module boundary.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Forced {
    /// The module of the node.
    pub module: BModuleId,
    /// The input node or instance output node.
    pub node: NodeId,
    /// The constant.
    pub value: bool,
    /// The fact that justifies it.
    pub premise: Premise,
}

/// What was propagated into one module.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModuleConstants {
    /// The module.
    pub module: BModuleId,
    /// The input bits that every instance ties to the same constant.
    pub ports: u32,
    /// The outputs of instances in the module that are constant because the callee's are.
    pub outputs: u32,
    /// The AND and XOR gates that became a constant or a copy of a fanin.
    pub gates: u32,
}

/// The result of [`propagate_port_constants`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Propagated {
    /// The modules that got a constant, in ID order.
    pub modules: Vec<ModuleConstants>,
    /// The replacements that rest on a fact about a module boundary, in node order.
    pub forced: Vec<Forced>,
}

impl Propagated {
    /// The input bits that became constant.
    #[must_use]
    pub fn ports(&self) -> u32 {
        self.modules.iter().map(|m| m.ports).sum()
    }

    /// The instance outputs that became constant.
    #[must_use]
    pub fn outputs(&self) -> u32 {
        self.modules.iter().map(|m| m.outputs).sum()
    }

    /// The gates that were folded.
    #[must_use]
    pub fn gates(&self) -> u32 {
        self.modules.iter().map(|m| m.gates).sum()
    }

    /// The notes: `SYN0120` for each module that got constant inputs and `SYN0121` for each
    /// that got constant instance outputs, in module order.
    #[must_use]
    pub fn notes(&self, ir: &BitIr) -> Vec<Diagnostic> {
        let mut out = Vec::new();
        for m in &self.modules {
            let name = ir.module_name(m.module);
            if m.ports > 0 {
                out.push(Diagnostic::new(
                    SYN0120,
                    format!(
                        "module {name}: {} tied to the same constant at every instance, {} gates folded",
                        count(m.ports, "input bit is", "input bits are"),
                        m.gates
                    ),
                ));
            }
            if m.outputs > 0 {
                out.push(Diagnostic::new(
                    SYN0121,
                    format!(
                        "module {name}: {} constant because the callee drives them with a constant, {} gates folded",
                        count(m.outputs, "instance output is", "instance outputs are"),
                        m.gates
                    ),
                ));
            }
        }
        out
    }

    /// `before` with only the forced constants substituted and no gate folded: the reference
    /// that a module of the result must equal.
    ///
    /// # Errors
    /// The errors of [`BitIr::replace_uses_many`].
    pub fn reference(&self, before: &BitIr) -> Result<BitIr, Diagnostic> {
        let mut r = before.clone();
        let pairs: Vec<(Lit, Lit)> = self
            .forced
            .iter()
            .map(|f| (Lit::new(f.node, false), constant_lit(f.value)))
            .collect();
        if !pairs.is_empty() {
            r.replace_uses_many(&pairs)?;
        }
        Ok(r)
    }

    /// Reads the facts again from `after`, the Bit IR the pass produced: every instance of a
    /// module ties a forced input bit to the constant, the module is no top, and the callee of
    /// a forced instance output drives it with the constant. This does not use the state of
    /// the pass.
    ///
    /// # Errors
    /// `SYN0122` for the first fact that does not hold.
    pub fn verify_premises(&self, after: &BitIr, tops: &[BModuleId]) -> Result<(), Diagnostic> {
        let mut users: BTreeMap<BModuleId, Vec<BInstId>> = BTreeMap::new();
        if self
            .forced
            .iter()
            .any(|f| matches!(f.premise, Premise::Input { .. }))
        {
            for m in after.modules() {
                for i in after.insts_of(m) {
                    users.entry(after.inst_callee(i)).or_default().push(i);
                }
            }
        }
        for f in &self.forced {
            let want = constant_lit(f.value);
            let name = after.module_name(f.module);
            let node_ok = match f.premise {
                Premise::Input { index } => {
                    ports(after, f.module, BitPortDir::In)
                        .get(index)
                        .map(|l| l.node())
                        == Some(f.node)
                }
                Premise::Output { inst, pin } => {
                    after.node_kind(f.node) == NodeKind::InstOut
                        && after.node_module(f.node) == Some(f.module)
                        && after.fanins(f.node).map(Lit::raw)
                            == [inst.raw(), u32::try_from(pin).unwrap_or(u32::MAX)]
                }
            };
            if !node_ok {
                return Err(Diagnostic::new(
                    SYN0122,
                    format!("module {name}: a constant node is not the one its fact is about"),
                ));
            }
            match f.premise {
                Premise::Input { index } => {
                    let insts = users.get(&f.module).map_or(&[][..], Vec::as_slice);
                    if insts.is_empty() || tops.contains(&f.module) {
                        return Err(Diagnostic::new(
                            SYN0122,
                            format!(
                                "module {name}: an input bit is tied but the module has no instance or is a top"
                            ),
                        ));
                    }
                    for &i in insts {
                        if after.inst_inputs(i).get(index) != Some(&want) {
                            return Err(Diagnostic::new(
                                SYN0122,
                                format!(
                                    "module {name}: input bit {index} is not tied to {} at the instance {}",
                                    u8::from(f.value),
                                    after.str(after.inst_name(i))
                                ),
                            ));
                        }
                    }
                }
                Premise::Output { inst, pin } => {
                    let callee = after.inst_callee(inst);
                    let driver = ports(after, callee, BitPortDir::Out).get(pin).copied();
                    if driver != Some(want) {
                        return Err(Diagnostic::new(
                            SYN0122,
                            format!(
                                "module {name}: the instance {} has a constant output {pin} but module {} does not drive it with {}",
                                after.str(after.inst_name(inst)),
                                after.module_name(callee),
                                u8::from(f.value)
                            ),
                        ));
                    }
                }
            }
        }
        Ok(())
    }
}

/// `n` and the singular or plural phrase.
fn count(n: u32, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// The literal of a constant.
fn constant_lit(v: bool) -> Lit {
    if v { Lit::TRUE } else { Lit::FALSE }
}

/// The ports of a module with direction `dir`, in port order (the order of the inputs and of
/// the outputs of its instances): the literal of an input node, the driver of an output.
fn ports(ir: &BitIr, m: BModuleId, dir: BitPortDir) -> Vec<Lit> {
    ir.ports_of(m)
        .into_iter()
        .map(|p| ir.port_info(p))
        .filter(|p| p.dir == dir)
        .map(|p| Lit::from_raw(p.driver))
        .collect()
}

/// The literal an AND of `a` and `b` is, when it is one of them or a constant.
fn fold_and(a: Lit, b: Lit) -> Option<Lit> {
    if a == Lit::FALSE || b == Lit::FALSE || a == b.not() {
        Some(Lit::FALSE)
    } else if a == Lit::TRUE || a == b {
        Some(b)
    } else if b == Lit::TRUE {
        Some(a)
    } else {
        None
    }
}

/// The literal an XOR of `a` and `b` is, when it is one of them, its complement or a constant.
fn fold_xor(a: Lit, b: Lit) -> Option<Lit> {
    if a == Lit::FALSE {
        Some(b)
    } else if a == Lit::TRUE {
        Some(b.not())
    } else if b == Lit::FALSE {
        Some(a)
    } else if b == Lit::TRUE {
        Some(a.not())
    } else if a.node() == b.node() {
        Some(if a == b { Lit::FALSE } else { Lit::TRUE })
    } else {
        None
    }
}

/// Who reads a node of one module.
#[derive(Default)]
struct Readers {
    /// The AND and XOR gates that read the node.
    gates: Vec<NodeId>,
    /// The instance input pins that read the node.
    pins: Vec<(BInstId, usize)>,
    /// The output ports, by position, that the node drives.
    outs: Vec<usize>,
}

/// The index of one module: who reads each node, and the instance output nodes.
struct Index {
    readers: BTreeMap<NodeId, Readers>,
    instouts: BTreeMap<(u32, u32), NodeId>,
}

/// The state of the worklist.
struct Engine<'a> {
    ir: &'a BitIr,
    tops: BTreeSet<BModuleId>,
    rep: BTreeMap<NodeId, Lit>,
    queue: VecDeque<(BModuleId, NodeId)>,
    index: BTreeMap<BModuleId, Index>,
    /// The instances of each module, with the module that holds them.
    users: BTreeMap<BModuleId, Vec<(BModuleId, BInstId)>>,
    /// Per instance input bit (callee, position): the instances that tie it to 0 and to 1.
    tally: BTreeMap<(BModuleId, usize), [usize; 2]>,
    inputs: BTreeMap<BModuleId, Vec<Lit>>,
    outputs: BTreeMap<BModuleId, Vec<Lit>>,
}

impl<'a> Engine<'a> {
    fn new(ir: &'a BitIr, tops: &[BModuleId]) -> Engine<'a> {
        Engine {
            ir,
            tops: tops.iter().copied().collect(),
            rep: BTreeMap::new(),
            queue: VecDeque::new(),
            index: BTreeMap::new(),
            users: BTreeMap::new(),
            tally: BTreeMap::new(),
            inputs: BTreeMap::new(),
            outputs: BTreeMap::new(),
        }
    }

    /// Follows the replacements from `l` to a literal that has none.
    fn resolve(&self, mut l: Lit) -> Lit {
        while let Some(&r) = self.rep.get(&l.node()) {
            l = if l.is_compl() { r.not() } else { r };
        }
        l
    }

    /// Replaces node `n` of module `m` by `l`, once.
    fn set(&mut self, m: BModuleId, n: NodeId, l: Lit) {
        if let std::collections::btree_map::Entry::Vacant(e) = self.rep.entry(n) {
            e.insert(l);
            self.queue.push_back((m, n));
        }
    }

    fn input_lits(&mut self, m: BModuleId) -> &[Lit] {
        let ir = self.ir;
        self.inputs
            .entry(m)
            .or_insert_with(|| ports(ir, m, BitPortDir::In))
    }

    fn output_lits(&mut self, m: BModuleId) -> &[Lit] {
        let ir = self.ir;
        self.outputs
            .entry(m)
            .or_insert_with(|| ports(ir, m, BitPortDir::Out))
    }

    /// The index of `m`, built by one scan of its rows the first time it is asked for.
    fn index_of(&mut self, m: BModuleId) -> &mut Index {
        if !self.index.contains_key(&m) {
            let ir = self.ir;
            let mut readers: BTreeMap<NodeId, Readers> = BTreeMap::new();
            let mut instouts = BTreeMap::new();
            for n in ir.nodes_of(m) {
                match ir.node_kind(n) {
                    NodeKind::And | NodeKind::Xor => {
                        let [a, b] = ir.fanins(n);
                        readers.entry(a.node()).or_default().gates.push(n);
                        if b.node() != a.node() {
                            readers.entry(b.node()).or_default().gates.push(n);
                        }
                    }
                    NodeKind::InstOut => {
                        let [inst, pin] = ir.fanins(n).map(Lit::raw);
                        instouts.insert((inst, pin), n);
                    }
                    _ => {}
                }
            }
            for i in ir.insts_of(m) {
                for (pin, l) in ir.inst_inputs(i).into_iter().enumerate() {
                    if l.node() != NodeId::new(0) {
                        readers.entry(l.node()).or_default().pins.push((i, pin));
                    }
                }
            }
            for (k, d) in ports(ir, m, BitPortDir::Out).into_iter().enumerate() {
                if d.node() != NodeId::new(0) {
                    readers.entry(d.node()).or_default().outs.push(k);
                }
            }
            self.index.insert(m, Index { readers, instouts });
        }
        self.index
            .get_mut(&m)
            .unwrap_or_else(|| unreachable!("the index was just built"))
    }

    /// Reads the instance pins and output ports of the design once and seeds what is already
    /// constant.
    fn start(&mut self) {
        let ir = self.ir;
        let mods = ir.modules();
        for &m in &mods {
            for i in ir.insts_of(m) {
                let c = ir.inst_callee(i);
                self.users.entry(c).or_default().push((m, i));
                for (pin, l) in ir.inst_inputs(i).into_iter().enumerate() {
                    if l.node() == NodeId::new(0) {
                        self.tally.entry((c, pin)).or_default()[usize::from(l == Lit::TRUE)] += 1;
                    }
                }
            }
        }
        let keys: Vec<(BModuleId, usize)> = self.tally.keys().copied().collect();
        for (c, pin) in keys {
            self.tied(c, pin);
        }
        for &m in &mods {
            let outs: Vec<(usize, bool)> = self
                .output_lits(m)
                .iter()
                .enumerate()
                .filter(|(_, d)| d.node() == NodeId::new(0))
                .map(|(k, d)| (k, *d == Lit::TRUE))
                .collect();
            for (k, v) in outs {
                self.expose(m, k, v);
            }
        }
    }

    /// Replaces input bit `pin` of `c` when every instance ties it to the same constant.
    fn tied(&mut self, c: BModuleId, pin: usize) {
        if self.tops.contains(&c) {
            return;
        }
        let total = self.users.get(&c).map_or(0, Vec::len);
        let t = self.tally.get(&(c, pin)).copied().unwrap_or_default();
        let value = if total > 0 && t[0] == total {
            false
        } else if total > 0 && t[1] == total {
            true
        } else {
            return;
        };
        if let Some(l) = self.input_lits(c).get(pin).copied() {
            self.set(c, l.node(), constant_lit(value));
        }
    }

    /// Makes output `k` of every instance of `m` the constant `value`.
    fn expose(&mut self, m: BModuleId, k: usize, value: bool) {
        let users = self.users.get(&m).cloned().unwrap_or_default();
        for (p, i) in users {
            let key = (i.raw(), u32::try_from(k).unwrap_or(u32::MAX));
            if let Some(&node) = self.index_of(p).instouts.get(&key) {
                self.set(p, node, constant_lit(value));
            }
        }
    }

    /// Folds `gate` of `module` under the replacements.
    fn fold(&mut self, module: BModuleId, gate: NodeId) {
        if self.rep.contains_key(&gate) {
            return;
        }
        let [fa, fb] = self.ir.fanins(gate);
        let (x, y) = (self.resolve(fa), self.resolve(fb));
        let folded = if self.ir.node_kind(gate) == NodeKind::And {
            fold_and(x, y)
        } else {
            fold_xor(x, y)
        };
        if let Some(lit) = folded {
            self.set(module, gate, lit);
        }
    }

    /// The readers of node `n` of `m` act on its replacement.
    fn process(&mut self, m: BModuleId, n: NodeId) {
        let target = self.resolve(Lit::new(n, false));
        let readers = self.index_of(m).readers.remove(&n).unwrap_or_default();
        if target.node() != NodeId::new(0) {
            // The readers now read the node it was replaced by.
            let to = self.index_of(m).readers.entry(target.node()).or_default();
            to.gates.extend(&readers.gates);
            to.pins.extend(&readers.pins);
            to.outs.extend(&readers.outs);
            for &g in &readers.gates {
                self.fold(m, g);
            }
            return;
        }
        for &g in &readers.gates {
            self.fold(m, g);
        }
        for &(i, pin) in &readers.pins {
            let l = self.resolve(self.ir.inst_inputs(i)[pin]);
            if l.node() == NodeId::new(0) {
                let c = self.ir.inst_callee(i);
                self.tally.entry((c, pin)).or_default()[usize::from(l == Lit::TRUE)] += 1;
                self.tied(c, pin);
            }
        }
        for &k in &readers.outs {
            let driver = self.output_lits(m).get(k).copied().unwrap_or(Lit::FALSE);
            let d = self.resolve(driver);
            if d.node() == NodeId::new(0) {
                self.expose(m, k, d == Lit::TRUE);
            }
        }
    }

    fn run(&mut self) {
        self.start();
        while let Some((m, n)) = self.queue.pop_front() {
            self.process(m, n);
        }
    }

    /// The result: the counts, the forced replacements and the pairs to rewrite.
    fn finish(&mut self) -> (Propagated, Vec<(Lit, Lit)>) {
        let ir = self.ir;
        let mut per: BTreeMap<BModuleId, ModuleConstants> = BTreeMap::new();
        let mut forced = Vec::new();
        let nodes: Vec<NodeId> = self.rep.keys().copied().collect();
        for &n in &nodes {
            let Some(module) = ir.node_module(n) else {
                continue;
            };
            let e = per.entry(module).or_insert(ModuleConstants {
                module,
                ports: 0,
                outputs: 0,
                gates: 0,
            });
            let kind = ir.node_kind(n);
            let target = self.resolve(Lit::new(n, false));
            match kind {
                NodeKind::Input => {
                    e.ports += 1;
                    let index = self
                        .input_lits(module)
                        .iter()
                        .position(|l| l.node() == n)
                        .unwrap_or(usize::MAX);
                    forced.push(Forced {
                        module,
                        node: n,
                        value: target == Lit::TRUE,
                        premise: Premise::Input { index },
                    });
                }
                NodeKind::InstOut => {
                    e.outputs += 1;
                    let [inst, pin] = ir.fanins(n).map(Lit::raw);
                    forced.push(Forced {
                        module,
                        node: n,
                        value: target == Lit::TRUE,
                        premise: Premise::Output {
                            inst: BInstId::new(inst),
                            pin: pin as usize,
                        },
                    });
                }
                _ => e.gates += 1,
            }
        }
        let pairs = nodes
            .iter()
            .map(|&n| (Lit::new(n, false), self.resolve(Lit::new(n, false))))
            .collect();
        (
            Propagated {
                modules: per.into_values().collect(),
                forced,
            },
            pairs,
        )
    }
}

/// The modules of `bit` that are tops of the elaboration: the modules of `word` that `tops`
/// names, found by name. Without a record there are none (a module that nothing instantiates
/// gets no constants anyway).
#[must_use]
pub fn tops_in(
    bit: &BitIr,
    word: &sc_word::WordIr,
    tops: Option<&crate::tops::Tops>,
) -> Vec<BModuleId> {
    let Some(tops) = tops else {
        return Vec::new();
    };
    let wanted = tops.modules();
    let names: BTreeSet<&str> = word
        .modules()
        .into_iter()
        .filter(|m| wanted.contains(&m.raw()))
        .map(|m| word.module_name(m))
        .collect();
    bit.modules()
        .into_iter()
        .filter(|&m| names.contains(bit.module_name(m)))
        .collect()
}

/// Propagates constants across the module boundaries of `ir` (see the module documentation).
/// `tops` are the modules that get no constants on their inputs.
///
/// # Errors
/// The errors of [`BitIr::replace_uses_many`]; the Bit IR is then as it was.
pub fn propagate_port_constants(
    ir: &mut BitIr,
    tops: &[BModuleId],
) -> Result<Propagated, Diagnostic> {
    let (done, pairs) = {
        let mut e = Engine::new(ir, tops);
        e.run();
        e.finish()
    };
    if !pairs.is_empty() {
        ir.replace_uses_many(&pairs)?;
    }
    Ok(done)
}

/// Compares every module that `p` changed in `after` with the same module of `reference`
/// (see [`Propagated::reference`]) with `check_comb`: the outputs, the instance pins and the
/// next state of every register, paired by name.
///
/// # Errors
/// `SYN0122` for a module that differs, with the counterexample of the check, and `SYN0123`
/// for a module with an output that the check does not decide; the diagnostics of the check
/// itself (`CHK0102`, `CHK0103`, `KRN0002`, `KRN0003`).
pub fn check_propagation(
    reference: &BitIr,
    after: &BitIr,
    p: &Propagated,
    opts: &CheckOpts,
    job: &Job,
) -> Result<(), Vec<Diagnostic>> {
    let mut errors = Vec::new();
    for mc in &p.modules {
        let m = mc.module;
        let name = after.module_name(m);
        let (ka, kb) = (name_key(reference, m), name_key(after, m));
        let pairs =
            pair(&comb_cut(reference, m), &comb_cut(after, m), &ka, &kb).map_err(|d| vec![d])?;
        let rep = check_comb(
            (reference, m),
            (after, m),
            &pairs,
            opts,
            &mut BatSolver::new(),
            job,
        )
        .map_err(|d| vec![d])?;
        let differs = rep
            .outputs
            .iter()
            .filter(|(_, s)| matches!(s, OutStatus::Differs(_)))
            .count();
        if differs > 0 {
            let first = rep
                .diagnostics(&ka)
                .into_iter()
                .find(|d| d.code().as_str() == "CHK0001")
                .map_or_else(String::new, |d| d.message);
            errors.push(Diagnostic::new(
                SYN0122,
                format!("module {name}: {differs} outputs differ from the module with the tied constants substituted: {first}"),
            ));
            continue;
        }
        let open = rep
            .outputs
            .iter()
            .filter(|(_, s)| matches!(s, OutStatus::Undecided))
            .count();
        if open > 0 {
            errors.push(Diagnostic::new(
                SYN0123,
                format!("module {name}: {open} outputs are not decided"),
            ));
        }
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors)
    }
}
