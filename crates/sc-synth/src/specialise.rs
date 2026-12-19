//! Constants across module boundaries.
//!
//! A module is lowered once and used by every instance, so a parent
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
//! - equal inputs: two input bits of a module that every instance connects to the same literal,
//!   or to complements of one literal, are one signal. The later input node is replaced by the
//!   earlier one (complemented when the instances connect complements);
//! - equal outputs: two output bits of a module that the module drives with the same literal, or
//!   with complements, are one signal in the parent. The later instance output node is replaced
//!   by the earlier one.
//!
//! Gates that a constant or an equality decides are folded (an AND with 0 or 1, an XOR with 0 or 1, equal or
//! complementary fanins), and the constants that follow cross the next boundary, until nothing
//! new is found. An input bit that two instances tie to different values, or that any instance
//! drives with a signal, is left alone (no cloning). A top never gets constants on its inputs,
//! even when another module instantiates it; a module that nothing instantiates has none.
//!
//! A module that stays shared or is a block takes the same facts: the meet over its instances
//! decides, so a fact that holds at some instances only is left alone. Only the port bits that a
//! constraint names ([`PinKeep`]) and the tops take none. The golden side of `synth.check`, which
//! never merges modules, applies to each member of a merged group the facts that the netlist
//! applied to the survivor ([`Selected`], [`Propagated::port_facts`]).
//!
//! The ports stay as they are, so the interface and the instance connections do not change. The
//! gates that lose their readers are left in place: the stage `dce` and the cover ignore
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
//! The equalities are looked for once per round of the worklist, in the callees whose instance
//! pins changed and the modules whose output drivers changed (the first round: every module
//! with an instance). A callee costs its instances times its input bits, a module its output
//! bits; the number of rounds is bounded by the depth at which a fact reaches the next
//! boundary. The worklist is serial: its order is decided by the data, and the work is small
//! against the lowering and the checks, which run in parallel per module.
//!
//! # The check
//!
//! The pass has its own check, independent of the folding rules ([`Propagated::reference`],
//! [`Propagated::verify_premises`], [`check_propagation`]): the premises (every instance of a
//! module ties the bit to the constant or connects two bits alike; the callee drives the output
//! with the constant or two outputs alike) are read again from the result, the module before the pass with only those constants and
//! equalities substituted is the reference, and every changed module of the result is compared with its reference by
//! `sc_check::check_comb`.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use sc_api::diag::Diagnostic;
use sc_bit::{BInstId, BModuleId, BitIr, BitPortDir, Lit, NodeId, NodeKind, name_key};
use sc_check::{CheckOpts, OutStatus, check_comb, comb_cut, pair};
use sc_kernel::Job;
use sc_sat::BatSolver;

use crate::codes::{SYN0120, SYN0121, SYN0122, SYN0123, SYN0124, SYN0125, SYN0126, SYN0127};
use crate::port_constants::FactFault;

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

/// Why a node was replaced by another signal of its module instead of a constant.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EqPremise {
    /// Every instance of the module connects input bit `index` and input bit `with` (both in
    /// port order) to the same literal, complemented when the target is.
    Inputs {
        /// The position of the replaced input bit among the input bits of the module.
        index: usize,
        /// The position of the input bit that replaces it.
        with: usize,
    },
    /// The callee of `inst` drives its output `pin` and its output `with` (in port order) with
    /// the same literal, complemented when the target is.
    Outputs {
        /// The instance.
        inst: BInstId,
        /// The position of the replaced output bit among the output bits of the callee.
        pin: usize,
        /// The position of the output bit that replaces it.
        with: usize,
    },
}

/// A node of a module that the pass replaced by another signal of the module because of a fact
/// about the other side of a module boundary.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Equated {
    /// The module of the node.
    pub module: BModuleId,
    /// The input node or instance output node.
    pub node: NodeId,
    /// The literal that replaces it: the input node or instance output node of `with`.
    pub to: Lit,
    /// The fact that justifies it.
    pub premise: EqPremise,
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
    /// The input bits that are one signal with another input bit at every instance.
    pub equal_ports: u32,
    /// The outputs of instances in the module that are one signal with another output of the
    /// same instance because the callee drives them with the same literal.
    pub equal_outputs: u32,
}

/// The result of [`propagate_port_constants`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Propagated {
    /// The modules that got a constant, in ID order.
    pub modules: Vec<ModuleConstants>,
    /// The replacements that rest on a fact about a module boundary, in node order.
    pub forced: Vec<Forced>,
    /// The replacements by another signal of the module, in node order.
    pub equated: Vec<Equated>,
    /// The facts that hold at some occurrences of a module and not at all, by module in ID
    /// order: what the meet loses. Read-only; no result rests on it.
    pub lost: Vec<ModuleLost>,
}

/// The input facts of one module that hold at some of its occurrences and not at every one:
/// what the meet over the occurrences loses (a constant, two equal bits, two opposite bits).
/// Counted per input bit (a constant) and per pair of a bit with the first earlier bit of the
/// same signal at an occurrence (an equality); the later bit of a group is the one counted.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModuleLost {
    /// The module.
    pub module: BModuleId,
    /// The occurrences of the module.
    pub occurrences: u32,
    /// The input bits tied to a constant at some occurrences and not at all of them.
    pub constants: u32,
    /// The equalities of two input bits that hold at some occurrences and not at all of them.
    pub equal: u32,
    /// The same for complements.
    pub opposite: u32,
}

impl ModuleLost {
    /// All lost facts of the module.
    #[must_use]
    pub fn total(&self) -> u32 {
        self.constants + self.equal + self.opposite
    }
}

/// The lost facts of one module from the final literals that each occurrence connects to its
/// input bits (`pins[i][k]`: occurrence `i`, input bit `k`; `kept(k)`: the bit takes no fact).
fn lost_in(module: BModuleId, pins: &[Vec<Lit>], kept: impl Fn(usize) -> bool) -> ModuleLost {
    let n = pins.len();
    let width = pins.first().map_or(0, Vec::len);
    let mut constants = 0;
    for k in (0..width).filter(|&k| !kept(k)) {
        let zeros = pins
            .iter()
            .filter(|p| p.get(k) == Some(&Lit::FALSE))
            .count();
        let ones = pins.iter().filter(|p| p.get(k) == Some(&Lit::TRUE)).count();
        if zeros + ones > 0 && zeros != n && ones != n {
            constants += 1;
        }
    }
    let mut seen: BTreeMap<(usize, usize, bool), usize> = BTreeMap::new();
    for p in pins {
        let mut first: BTreeMap<u32, (usize, bool)> = BTreeMap::new();
        for (k, l) in p.iter().enumerate() {
            if l.node() == NodeId::new(0) || kept(k) {
                continue;
            }
            let key = Lit::new(l.node(), false).raw();
            match first.get(&key) {
                Some(&(j, f)) => *seen.entry((k, j, f != l.is_compl())).or_default() += 1,
                None => {
                    first.insert(key, (k, l.is_compl()));
                }
            }
        }
    }
    let (mut equal, mut opposite) = (0, 0);
    for (&(_, _, flip), &c) in &seen {
        if c < n {
            if flip {
                opposite += 1;
            } else {
                equal += 1;
            }
        }
    }
    ModuleLost {
        module,
        occurrences: u32::try_from(n).unwrap_or(u32::MAX),
        constants,
        equal,
        opposite,
    }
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

    /// The input bits that became one signal with another.
    #[must_use]
    pub fn equal_ports(&self) -> u32 {
        self.modules.iter().map(|m| m.equal_ports).sum()
    }

    /// The instance outputs that became one signal with another.
    #[must_use]
    pub fn equal_outputs(&self) -> u32 {
        self.modules.iter().map(|m| m.equal_outputs).sum()
    }

    /// The notes: `SYN0120` for each module that got constant inputs, `SYN0121` for each that
    /// got constant instance outputs, `SYN0124` for equal inputs and `SYN0125` for equal
    /// instance outputs, in module order.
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
            if m.equal_ports > 0 {
                out.push(Diagnostic::new(
                    SYN0124,
                    format!(
                        "module {name}: {} equal to another input bit at every instance, {} gates folded",
                        count(m.equal_ports, "input bit is", "input bits are"),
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
            if m.equal_outputs > 0 {
                out.push(Diagnostic::new(
                    SYN0125,
                    format!(
                        "module {name}: {} equal to another output of the same instance because the callee drives them alike, {} gates folded",
                        count(m.equal_outputs, "instance output is", "instance outputs are"),
                        m.gates
                    ),
                ));
            }
        }
        out
    }

    /// The input facts that this result applied, by module: what the stage `lower` records for a
    /// module that the netlist keeps shared, in port order.
    #[must_use]
    pub fn port_facts(&self) -> Selected {
        let mut out = Selected::new();
        for f in &self.forced {
            if let Premise::Input { index } = f.premise
                && index != usize::MAX
            {
                out.entry(f.module).or_default().push(PortFact::Tied {
                    index,
                    value: f.value,
                });
            }
        }
        for e in &self.equated {
            if let EqPremise::Inputs { index, with } = e.premise {
                out.entry(e.module).or_default().push(PortFact::Equal {
                    index,
                    with,
                    flip: e.to.is_compl(),
                });
            }
        }
        for v in out.values_mut() {
            v.sort_unstable();
        }
        out
    }

    /// `before` with only the forced constants and the equated signals substituted and no gate
    /// folded: the reference that a module of the result must equal. A replacement whose
    /// target is itself replaced follows the chain, so the pairs are independent.
    ///
    /// # Errors
    /// The errors of [`BitIr::replace_uses_many`].
    pub fn reference(&self, before: &BitIr) -> Result<BitIr, Diagnostic> {
        self.reference_from(before.clone())
    }

    /// [`Propagated::reference`] on a Bit IR it may change, so a caller that does not need
    /// `before` again saves the copy.
    ///
    /// # Errors
    /// The errors of [`BitIr::replace_uses_many`].
    pub fn reference_from(&self, mut r: BitIr) -> Result<BitIr, Diagnostic> {
        let mut direct: BTreeMap<NodeId, Lit> = BTreeMap::new();
        for f in &self.forced {
            direct.insert(f.node, constant_lit(f.value));
        }
        for e in &self.equated {
            direct.insert(e.node, e.to);
        }
        let pairs: Vec<(Lit, Lit)> = direct
            .keys()
            .map(|&n| {
                let mut l = Lit::new(n, false);
                // The facts are acyclic (a target is a constant or has a smaller input or
                // output position, which `verify_equated` checks); the bound keeps a wrong
                // list from looping.
                for _ in 0..=direct.len() {
                    let Some(&t) = direct.get(&l.node()) else {
                        break;
                    };
                    l = if l.is_compl() { t.not() } else { t };
                }
                (Lit::new(n, false), l)
            })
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
            || self
                .equated
                .iter()
                .any(|e| matches!(e.premise, EqPremise::Inputs { .. }))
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
        for e in &self.equated {
            Self::verify_equated(after, tops, &users, e)?;
        }
        Ok(())
    }

    /// One equated node: it is the node its fact is about, and the fact holds in `after`.
    fn verify_equated(
        after: &BitIr,
        tops: &[BModuleId],
        users: &BTreeMap<BModuleId, Vec<BInstId>>,
        e: &Equated,
    ) -> Result<(), Diagnostic> {
        let name = after.module_name(e.module);
        let flip = e.to.is_compl();
        match e.premise {
            EqPremise::Inputs { index, with } => {
                let ins = ports(after, e.module, BitPortDir::In);
                let named = |k: usize| ins.get(k).map(|l| l.node());
                if index == with || named(index) != Some(e.node) || named(with) != Some(e.to.node())
                {
                    return Err(Diagnostic::new(
                        SYN0126,
                        format!(
                            "module {name}: an equated input node is not the one its fact is about"
                        ),
                    ));
                }
                let insts = users.get(&e.module).map_or(&[][..], Vec::as_slice);
                if insts.is_empty() || tops.contains(&e.module) {
                    return Err(Diagnostic::new(
                        SYN0126,
                        format!(
                            "module {name}: input bits are equated but the module has no instance or is a top"
                        ),
                    ));
                }
                for &i in insts {
                    let pins = after.inst_inputs(i);
                    let (a, b) = (pins.get(index).copied(), pins.get(with).copied());
                    let want = b.map(|b| if flip { b.not() } else { b });
                    if a.is_none() || a != want {
                        return Err(Diagnostic::new(
                            SYN0126,
                            format!(
                                "module {name}: input bits {index} and {with} are not {} at the instance {}",
                                if flip {
                                    "complements"
                                } else {
                                    "the same literal"
                                },
                                after.str(after.inst_name(i))
                            ),
                        ));
                    }
                }
            }
            EqPremise::Outputs { inst, pin, with } => {
                let is_out = |n: NodeId, k: usize| {
                    after.node_kind(n) == NodeKind::InstOut
                        && after.node_module(n) == Some(e.module)
                        && after.fanins(n).map(Lit::raw)
                            == [inst.raw(), u32::try_from(k).unwrap_or(u32::MAX)]
                };
                if with >= pin || !is_out(e.node, pin) || !is_out(e.to.node(), with) {
                    return Err(Diagnostic::new(
                        SYN0127,
                        format!(
                            "module {name}: an equated instance output is not the one its fact is about"
                        ),
                    ));
                }
                let callee = after.inst_callee(inst);
                let outs = ports(after, callee, BitPortDir::Out);
                let (a, b) = (outs.get(pin).copied(), outs.get(with).copied());
                let want = b.map(|b| if flip { b.not() } else { b });
                if a.is_none() || a != want {
                    return Err(Diagnostic::new(
                        SYN0127,
                        format!(
                            "module {name}: the instance {} has outputs {pin} and {with} but module {} does not drive them with {}",
                            after.str(after.inst_name(inst)),
                            after.module_name(callee),
                            if flip {
                                "complements of one literal"
                            } else {
                                "the same literal"
                            }
                        ),
                    ));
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

/// The port bits that carry a boundary pin of a constraint: (module, output, position among the
/// input bits or the output bits of the module). No fact is applied to such a bit, and no
/// equality of two bits that has one of them as a member.
pub type PinKeep = BTreeSet<(BModuleId, bool, usize)>;

/// A fact about the input bits of a module that every instance of it meets: the meet over the
/// occurrences of a shared module, as the stage `lower` recorded it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum PortFact {
    /// Input bit `index` (in port order) is the constant `value` at every instance.
    Tied {
        /// The position of the bit among the input bits of the module.
        index: usize,
        /// The constant.
        value: bool,
    },
    /// Input bit `index` is the literal of input bit `with` (`with < index`), complemented when
    /// `flip`, at every instance.
    Equal {
        /// The position of the replaced bit.
        index: usize,
        /// The position of the bit that replaces it.
        with: usize,
        /// The bits are complements.
        flip: bool,
    },
}

/// The facts that the modules of a golden Bit IR take, by module: a module in the map takes these
/// input facts and no others.
pub type Selected = BTreeMap<BModuleId, Vec<PortFact>>;

/// The state of the worklist.
struct Engine<'a> {
    ir: &'a BitIr,
    tops: BTreeSet<BModuleId>,
    /// The port bits that carry a boundary pin ([`PinKeep`]).
    pins: PinKeep,
    rep: BTreeMap<NodeId, Lit>,
    queue: VecDeque<(BModuleId, NodeId)>,
    index: BTreeMap<BModuleId, Index>,
    /// The instances of each module, with the module that holds them.
    users: BTreeMap<BModuleId, Vec<(BModuleId, BInstId)>>,
    /// Per instance input bit (callee, position): the instances that tie it to 0 and to 1.
    tally: BTreeMap<(BModuleId, usize), [usize; 2]>,
    inputs: BTreeMap<BModuleId, Vec<Lit>>,
    outputs: BTreeMap<BModuleId, Vec<Lit>>,
    /// The nodes replaced by another signal of their module, with the literal and the fact.
    eq: BTreeMap<NodeId, (Lit, EqPremise)>,
    /// The callees with an instance pin that now reads another literal.
    dirty_in: BTreeSet<BModuleId>,
    /// The modules with an output port whose driver is now another literal.
    dirty_out: BTreeSet<BModuleId>,
    /// The modules whose gates with a constant fanin are folded at the start.
    fold_in: Vec<BModuleId>,
    /// The modules that take the facts of a record and no other input fact.
    selected: Selected,
    /// A fault of the rules for the tests; `None` in every flow.
    fault: Option<FactFault>,
}

impl<'a> Engine<'a> {
    fn new(ir: &'a BitIr, tops: &[BModuleId], pins: &PinKeep) -> Engine<'a> {
        Engine {
            ir,
            tops: tops.iter().copied().collect(),
            pins: pins.clone(),
            rep: BTreeMap::new(),
            queue: VecDeque::new(),
            index: BTreeMap::new(),
            users: BTreeMap::new(),
            tally: BTreeMap::new(),
            inputs: BTreeMap::new(),
            outputs: BTreeMap::new(),
            eq: BTreeMap::new(),
            dirty_in: BTreeSet::new(),
            dirty_out: BTreeSet::new(),
            fold_in: Vec::new(),
            selected: Selected::new(),
            fault: None,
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
    /// A replacement that would make `n` its own replacement is refused (defensive: the facts
    /// point to earlier ports and folds to fanins), so the replacements stay acyclic. Gives
    /// whether `n` was replaced.
    fn set(&mut self, m: BModuleId, n: NodeId, l: Lit) -> bool {
        if self.resolve(l).node() == n {
            return false;
        }
        if let std::collections::btree_map::Entry::Vacant(e) = self.rep.entry(n) {
            e.insert(l);
            self.queue.push_back((m, n));
            true
        } else {
            false
        }
    }

    /// Replaces `n` of `m` by `l`, a signal of the same module, with the fact behind it.
    fn equate(&mut self, m: BModuleId, n: NodeId, l: Lit, why: EqPremise) {
        if self.set(m, n, l) {
            self.eq.insert(n, (l, why));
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
        for m in std::mem::take(&mut self.fold_in) {
            for n in ir.nodes_of(m) {
                if matches!(ir.node_kind(n), NodeKind::And | NodeKind::Xor) {
                    let [a, b] = ir.fanins(n);
                    if a.node() == NodeId::new(0) || b.node() == NodeId::new(0) {
                        self.fold(m, n);
                    }
                }
            }
        }
        self.apply_selected();
        let keys: Vec<(BModuleId, usize)> = self.tally.keys().copied().collect();
        for (c, pin) in keys {
            self.tied(c, pin);
        }
        self.dirty_in = self.users.keys().copied().collect();
        self.dirty_out = mods.iter().copied().collect();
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

    /// Applies the facts of the record to the modules of `selected`: no tally decides them. A
    /// bit that a pin keeps takes none.
    fn apply_selected(&mut self) {
        let selected = std::mem::take(&mut self.selected);
        for (&c, facts) in &selected {
            if self.tops.contains(&c) {
                continue;
            }
            let lits: Vec<Lit> = self.input_lits(c).to_vec();
            for f in facts {
                match *f {
                    PortFact::Tied { index, value } => {
                        if self.pins.contains(&(c, false, index)) {
                            continue;
                        }
                        if let Some(l) = lits.get(index) {
                            self.set(c, l.node(), constant_lit(value));
                        }
                    }
                    PortFact::Equal { index, with, flip } => {
                        if self.pins.contains(&(c, false, index))
                            || self.pins.contains(&(c, false, with))
                        {
                            continue;
                        }
                        if let (Some(a), Some(b)) = (lits.get(index), lits.get(with)) {
                            self.equate(
                                c,
                                a.node(),
                                Lit::new(b.node(), flip),
                                EqPremise::Inputs { index, with },
                            );
                        }
                    }
                }
            }
        }
        self.selected = selected;
    }

    /// Replaces input bit `pin` of `c` when every instance ties it to the same constant.
    fn tied(&mut self, c: BModuleId, pin: usize) {
        if self.tops.contains(&c)
            || self.pins.contains(&(c, false, pin))
            || self.selected.contains_key(&c)
        {
            return;
        }
        let total = self.users.get(&c).map_or(0, Vec::len);
        let t = self.tally.get(&(c, pin)).copied().unwrap_or_default();
        // The fault takes one instance for all (the conflict of two goes to 0).
        let need = if self.fault == Some(FactFault::ConstantFromOneInstance) {
            1
        } else {
            total
        };
        let value = if total > 0 && t[0] >= need {
            false
        } else if total > 0 && t[1] >= need {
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
        if self.pins.contains(&(m, true, k)) {
            return;
        }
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
            self.touched(m, &readers);
            return;
        }
        self.touched(m, &readers);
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

    /// The callees of the instance pins and the module of the output ports that read a
    /// replaced node may have equalities now.
    fn touched(&mut self, m: BModuleId, readers: &Readers) {
        for &(i, _) in &readers.pins {
            self.dirty_in.insert(self.ir.inst_callee(i));
        }
        if !readers.outs.is_empty() {
            self.dirty_out.insert(m);
        }
    }

    /// Input bits of `c` that every instance connects to the same literal, or to complements of
    /// one literal, are one signal: the later input node is replaced by the earlier one.
    fn equal_inputs(&mut self, c: BModuleId) {
        let users = self.users.get(&c).cloned().unwrap_or_default();
        if users.is_empty() || self.tops.contains(&c) || self.selected.contains_key(&c) {
            return;
        }
        let nodes: Vec<Lit> = self.input_lits(c).to_vec();
        // The pins by the literals the instances connect to them, the first instance
        // uncomplemented. Pins already replaced are left out.
        let mut groups: BTreeMap<Vec<u32>, Vec<(usize, bool)>> = BTreeMap::new();
        for (k, l) in nodes.iter().enumerate() {
            if self.rep.contains_key(&l.node()) || self.pins.contains(&(c, false, k)) {
                continue;
            }
            let mut key = Vec::with_capacity(users.len());
            let mut flip = false;
            // The fault reads the first instance only.
            let seen = if self.fault == Some(FactFault::EqualityFromOneInstance) {
                1
            } else {
                users.len()
            };
            for (n, &(_, i)) in users.iter().enumerate().take(seen) {
                let Some(&pin) = self.ir.inst_inputs(i).get(k) else {
                    key.clear();
                    break;
                };
                let r = self.resolve(pin);
                if n == 0 {
                    flip = r.is_compl();
                }
                key.push(if flip { r.not() } else { r }.raw());
            }
            if key.len() == seen {
                groups.entry(key).or_default().push((k, flip));
            }
        }
        for g in groups.into_values() {
            let Some(&(first, f0)) = g.first() else {
                continue;
            };
            for &(k, fk) in &g[1..] {
                self.equate(
                    c,
                    nodes[k].node(),
                    Lit::new(nodes[first].node(), f0 != fk),
                    EqPremise::Inputs {
                        index: k,
                        with: first,
                    },
                );
            }
        }
    }

    /// Output bits of `m` that the module drives with the same literal, or with complements of
    /// one literal, are one signal in every instance: the later instance output node is
    /// replaced by the earlier one that the instance has.
    fn equal_outputs(&mut self, m: BModuleId) {
        let users = self.users.get(&m).cloned().unwrap_or_default();
        if users.is_empty() {
            return;
        }
        let drivers: Vec<Lit> = self.output_lits(m).to_vec();
        let mut groups: BTreeMap<NodeId, Vec<(usize, bool)>> = BTreeMap::new();
        for (k, &d) in drivers.iter().enumerate() {
            if self.pins.contains(&(m, true, k)) {
                continue;
            }
            let d = self.resolve(d);
            if d.node() != NodeId::new(0) {
                groups.entry(d.node()).or_default().push((k, d.is_compl()));
            }
        }
        for g in groups.into_values().filter(|g| g.len() > 1) {
            for &(p, i) in &users {
                let mut first: Option<(usize, bool, NodeId)> = None;
                for &(k, fk) in &g {
                    let key = (i.raw(), u32::try_from(k).unwrap_or(u32::MAX));
                    let Some(&node) = self.index_of(p).instouts.get(&key) else {
                        continue;
                    };
                    match first {
                        None => first = Some((k, fk, node)),
                        Some((k0, f0, n0)) => self.equate(
                            p,
                            node,
                            Lit::new(n0, f0 != fk),
                            EqPremise::Outputs {
                                inst: i,
                                pin: k,
                                with: k0,
                            },
                        ),
                    }
                }
            }
        }
    }

    fn run(&mut self) {
        self.start();
        loop {
            while let Some((m, n)) = self.queue.pop_front() {
                self.process(m, n);
            }
            let (ins, outs) = (
                std::mem::take(&mut self.dirty_in),
                std::mem::take(&mut self.dirty_out),
            );
            if ins.is_empty() && outs.is_empty() {
                break;
            }
            for c in ins {
                self.equal_inputs(c);
            }
            for m in outs {
                self.equal_outputs(m);
            }
        }
    }

    /// The facts that hold at some occurrences of a module and not at all of them, from the
    /// final literals of the instance pins. The pins are read once, serially (linear in the
    /// pins); the count of each module runs in parallel and the rows come in module order. A
    /// module with fewer than two occurrences, a top and a module of a record lose nothing.
    fn lost(&self) -> Vec<ModuleLost> {
        let work: Vec<(BModuleId, Vec<Vec<Lit>>)> = self
            .users
            .iter()
            .filter(|(c, u)| {
                u.len() >= 2 && !self.tops.contains(c) && !self.selected.contains_key(c)
            })
            .map(|(&c, u)| {
                let pins = u
                    .iter()
                    .map(|&(_, i)| {
                        self.ir
                            .inst_inputs(i)
                            .into_iter()
                            .map(|l| self.resolve(l))
                            .collect()
                    })
                    .collect();
                (c, pins)
            })
            .collect();
        sc_kernel::map_range(work.len(), |w| {
            let (c, pins) = &work[w];
            lost_in(*c, pins, |k| self.pins.contains(&(*c, false, k)))
        })
        .into_iter()
        .filter(|l| l.total() > 0)
        .collect()
    }

    /// The result: the counts, the forced replacements and the pairs to rewrite.
    fn finish(&mut self) -> (Propagated, Vec<(Lit, Lit)>) {
        let ir = self.ir;
        let mut per: BTreeMap<BModuleId, ModuleConstants> = BTreeMap::new();
        let mut forced = Vec::new();
        let mut equated = Vec::new();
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
                equal_ports: 0,
                equal_outputs: 0,
            });
            if let Some(&(to, premise)) = self.eq.get(&n) {
                match premise {
                    EqPremise::Inputs { .. } => e.equal_ports += 1,
                    EqPremise::Outputs { .. } => e.equal_outputs += 1,
                }
                equated.push(Equated {
                    module,
                    node: n,
                    to,
                    premise,
                });
                continue;
            }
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
                equated,
                lost: self.lost(),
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
/// `tops` are the modules that get no constants on their inputs. Every other module, the
/// boundaries that stay shared and the blocks included, takes the facts that hold at every one of
/// its instances.
///
/// # Errors
/// The errors of [`BitIr::replace_uses_many`]; the Bit IR is then as it was.
pub fn propagate_port_constants(
    ir: &mut BitIr,
    tops: &[BModuleId],
) -> Result<Propagated, Diagnostic> {
    propagate_port_constants_in(ir, tops, &[])
}

/// [`propagate_port_constants`] that first folds, in each module of `fold_in`, every gate with
/// a constant fanin (a module in which a pass put constants into the rows, as the hold
/// constants do with the registers that hold their reset value). A module not in the list is
/// never scanned for this, so the cost is the size of the listed modules.
///
/// # Errors
/// The errors of [`BitIr::replace_uses_many`]; the Bit IR is then as it was.
pub fn propagate_port_constants_in(
    ir: &mut BitIr,
    tops: &[BModuleId],
    fold_in: &[BModuleId],
) -> Result<Propagated, Diagnostic> {
    propagate_port_constants_keeping(ir, tops, fold_in, &PinKeep::new())
}

/// What decides the facts of the ports besides the instances: the port bits that a constraint
/// names and the facts that a record selects for the modules of a merged group. The stage and
/// the netlist side of a check give the pins and no record; the golden side gives both.
#[derive(Clone, Copy, Debug)]
pub struct FactScope<'a> {
    /// The port bits that take no fact.
    pub pins: &'a PinKeep,
    /// The modules that take exactly the facts of a record.
    pub selected: &'a Selected,
}

impl FactScope<'_> {
    /// No pin and no record.
    #[must_use]
    pub fn none() -> FactScope<'static> {
        static PINS: PinKeep = PinKeep::new();
        static SELECTED: Selected = Selected::new();
        FactScope {
            pins: &PINS,
            selected: &SELECTED,
        }
    }
}

/// [`propagate_port_constants_in`] under `scope`: the pins keep their bits out of the facts and
/// the selected modules take the recorded facts only (the hold step runs the engine again
/// after it replaced registers by constants, and must treat the ports as the lowering did).
///
/// # Errors
/// The errors of [`BitIr::replace_uses_many`]; the Bit IR is then as it was.
pub fn propagate_port_constants_scoped(
    ir: &mut BitIr,
    tops: &[BModuleId],
    fold_in: &[BModuleId],
    scope: FactScope<'_>,
) -> Result<Propagated, Diagnostic> {
    run_engine(ir, tops, fold_in, scope.pins, scope.selected, None)
}

/// [`propagate_port_constants_in`] that applies no fact to the port bits in `pins` (the bits
/// that a constraint names, see [`PinKeep`]): no constant, and no equality of two input bits or
/// two output bits that has one of them as a member.
///
/// # Errors
/// The errors of [`BitIr::replace_uses_many`]; the Bit IR is then as it was.
pub fn propagate_port_constants_keeping(
    ir: &mut BitIr,
    tops: &[BModuleId],
    fold_in: &[BModuleId],
    pins: &PinKeep,
) -> Result<Propagated, Diagnostic> {
    run_engine(ir, tops, fold_in, pins, &Selected::new(), None)
}

/// [`propagate_port_constants_keeping`] where the modules of `selected` take exactly the input
/// facts listed for them, whatever their own instances say, and no other: the golden side of
/// `synth.check` gives a module that the netlist merged into a shared one the facts the
/// netlist applied to it. The facts are not trusted: [`Propagated::verify_premises`] reads
/// them again from the result.
///
/// # Errors
/// The errors of [`BitIr::replace_uses_many`]; the Bit IR is then as it was.
pub fn propagate_port_constants_recorded(
    ir: &mut BitIr,
    tops: &[BModuleId],
    pins: &PinKeep,
    selected: &Selected,
) -> Result<Propagated, Diagnostic> {
    run_engine(ir, tops, &[], pins, selected, None)
}

/// [`propagate_port_constants_keeping`] with a fault of a rule, for the pass cases.
///
/// # Errors
/// The errors of [`BitIr::replace_uses_many`]; the Bit IR is then as it was.
pub fn propagate_port_constants_faulty(
    ir: &mut BitIr,
    tops: &[BModuleId],
    pins: &PinKeep,
    fault: Option<FactFault>,
) -> Result<Propagated, Diagnostic> {
    run_engine(ir, tops, &[], pins, &Selected::new(), fault)
}

fn run_engine(
    ir: &mut BitIr,
    tops: &[BModuleId],
    fold_in: &[BModuleId],
    pins: &PinKeep,
    selected: &Selected,
    fault: Option<FactFault>,
) -> Result<Propagated, Diagnostic> {
    let (done, pairs) = {
        let mut e = Engine::new(ir, tops, pins);
        e.selected.clone_from(selected);
        e.fold_in = fold_in.to_vec();
        e.fault = fault;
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
