//! The transition system and its builder.

use crate::Lit;
use crate::codes::{FCT0001, FCT0005, FCT0007};
use sc_api::diag::Diagnostic;

/// The value of a register before the first cycle.
#[derive(Copy, Clone, Eq, PartialEq, Debug)]
pub enum Init {
    /// 0.
    Zero,
    /// 1.
    One,
    /// Any value: the checker chooses, and a trace records the choice.
    Free,
    /// The value of a literal over the initial values of the other registers. The cone of the
    /// literal holds constants, ANDs and registers with an initial value of `Zero`, `One` or
    /// `Free`, and no input. The builder checks it. AIGER 1.9 cannot hold this form.
    Lit(Lit),
}

/// What a node is.
#[derive(Copy, Clone, Eq, PartialEq, Debug)]
pub enum NodeKind {
    /// The constant 0 (node 0).
    Const,
    /// Input `i`.
    Input(u32),
    /// Register `r`.
    Reg(u32),
    /// An AND gate.
    And,
}

/// The kind of a named item.
#[derive(Copy, Clone, Eq, PartialEq, Ord, PartialOrd, Hash, Debug)]
pub enum NameKind {
    /// An input.
    Input,
    /// A register.
    Reg,
    /// An assumption.
    Assumption,
    /// A safety property.
    Safety,
    /// A justice property.
    Justice,
    /// A fairness literal.
    Fairness,
}

/// The names of items, beside the arrays of the system: no engine reads them. Sorted by
/// `(kind, index)`, one name at most for each.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Names {
    entries: Vec<(NameKind, u32, String)>,
}

impl Names {
    /// The name of item `index` of `kind`.
    #[must_use]
    pub fn get(&self, kind: NameKind, index: u32) -> Option<&str> {
        self.entries
            .binary_search_by(|(k, i, _)| (*k, *i).cmp(&(kind, index)))
            .ok()
            .map(|p| self.entries[p].2.as_str())
    }

    /// All names, sorted by `(kind, index)`.
    pub fn iter(&self) -> impl Iterator<Item = (NameKind, u32, &str)> {
        self.entries.iter().map(|(k, i, s)| (*k, *i, s.as_str()))
    }

    /// Sets a name; a second name for the same item replaces the first.
    pub fn set(&mut self, kind: NameKind, index: u32, name: String) {
        match self
            .entries
            .binary_search_by(|(k, i, _)| (*k, *i).cmp(&(kind, index)))
        {
            Ok(p) => self.entries[p].2 = name,
            Err(p) => self.entries.insert(p, (kind, index, name)),
        }
    }
}

/// A transition system: flat arrays, shared and read-only.
///
/// Node ids are dense: node 0 is the constant 0, nodes `1..=I` the inputs, the next `R` nodes
/// the registers, then the ANDs. The operands of an AND have lower ids, so the order of the ids
/// is a topological order; the larger operand literal comes first. The next-state literal of a register may name any node.
///
/// Semantics (AIGER 1.9, see the crate docs): a cycle is *allowed* when every assumption is
/// true in it; a property is judged over paths of allowed cycles only.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Ts {
    pub(crate) num_inputs: u32,
    pub(crate) reg_next: Vec<Lit>,
    pub(crate) reg_init: Vec<Init>,
    pub(crate) ands: Vec<[Lit; 2]>,
    pub(crate) assumptions: Vec<Lit>,
    pub(crate) safety: Vec<Lit>,
    pub(crate) justice_off: Vec<u32>,
    pub(crate) justice_lits: Vec<Lit>,
    pub(crate) fairness: Vec<Lit>,
    /// The names, beside the arrays.
    pub names: Names,
}

impl Ts {
    /// The number of inputs.
    #[must_use]
    pub fn num_inputs(&self) -> u32 {
        self.num_inputs
    }

    /// The number of registers.
    #[must_use]
    pub fn num_regs(&self) -> u32 {
        len32(self.reg_next.len())
    }

    /// The number of AND gates.
    #[must_use]
    pub fn num_ands(&self) -> u32 {
        len32(self.ands.len())
    }

    /// The number of nodes: the constant, inputs, registers and ANDs. Arrays by node have this
    /// length.
    #[must_use]
    pub fn num_nodes(&self) -> u32 {
        1 + self.num_inputs + self.num_regs() + self.num_ands()
    }

    /// The node of input `i`.
    #[must_use]
    pub fn input_node(&self, i: u32) -> u32 {
        1 + i
    }

    /// The node of register `r`.
    #[must_use]
    pub fn reg_node(&self, r: u32) -> u32 {
        1 + self.num_inputs + r
    }

    /// What `node` is, or `None` when there is no such node.
    #[must_use]
    pub fn kind(&self, node: u32) -> Option<NodeKind> {
        if node >= self.num_nodes() {
            return None;
        }
        let first_reg = 1 + self.num_inputs;
        let first_and = first_reg + self.num_regs();
        Some(if node == 0 {
            NodeKind::Const
        } else if node < first_reg {
            NodeKind::Input(node - 1)
        } else if node < first_and {
            NodeKind::Reg(node - first_reg)
        } else {
            NodeKind::And
        })
    }

    /// The operands of the AND `node`, or `None` when it is not an AND.
    #[must_use]
    pub fn and_fanins(&self, node: u32) -> Option<[Lit; 2]> {
        let first_and = 1 + self.num_inputs + self.num_regs();
        let k = node.checked_sub(first_and)?;
        self.ands.get(k as usize).copied()
    }

    /// The next-state literals, by register.
    #[must_use]
    pub fn reg_nexts(&self) -> &[Lit] {
        &self.reg_next
    }

    /// The initial values, by register.
    #[must_use]
    pub fn reg_inits(&self) -> &[Init] {
        &self.reg_init
    }

    /// The assumptions: each must be true in every cycle.
    #[must_use]
    pub fn assumptions(&self) -> &[Lit] {
        &self.assumptions
    }

    /// The bad literals of the safety properties: property `k` fails when `safety()[k]` is true
    /// in an allowed cycle that a path of allowed cycles from an initial state reaches.
    #[must_use]
    pub fn safety(&self) -> &[Lit] {
        &self.safety
    }

    /// The number of justice properties.
    #[must_use]
    pub fn num_justice(&self) -> u32 {
        len32(self.justice_off.len().saturating_sub(1))
    }

    /// The literals of justice property `k`, or an empty slice for an index out of range. The
    /// property fails when a fair path makes all of them true infinitely often.
    #[must_use]
    pub fn justice(&self, k: u32) -> &[Lit] {
        let k = k as usize;
        match (self.justice_off.get(k), self.justice_off.get(k + 1)) {
            (Some(&a), Some(&b)) => &self.justice_lits[a as usize..b as usize],
            _ => &[],
        }
    }

    /// The fairness literals: each must be true infinitely often on a path that counts for a
    /// justice property.
    #[must_use]
    pub fn fairness(&self) -> &[Lit] {
        &self.fairness
    }

    /// Whether `lit` names a node of the system.
    #[must_use]
    pub fn has_lit(&self, lit: Lit) -> bool {
        lit.node() < self.num_nodes()
    }
}

fn len32(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

/// Makes a [`Ts`]. The inputs and registers are declared by their counts, the ANDs are added
/// in topological order, the rest is set. Every misuse (a literal of no node, a bad initial
/// literal) is a diagnostic of [`TsBuilder::build`], never a panic.
#[derive(Clone, Debug)]
pub struct TsBuilder {
    ts: Ts,
    errors: Vec<Diagnostic>,
}

/// The most diagnostics of one build.
const MAX_ERRORS: usize = 16;

impl TsBuilder {
    /// A builder with `inputs` inputs and `regs` registers. Each register starts with next
    /// literal 0 and initial value `Zero`.
    #[must_use]
    pub fn new(inputs: u32, regs: u32) -> TsBuilder {
        let too_large = u64::from(inputs) + u64::from(regs) >= 1 << 30;
        let regs_now = if too_large { 0 } else { regs as usize };
        let mut b = TsBuilder {
            ts: Ts {
                num_inputs: if too_large { 0 } else { inputs },
                reg_next: vec![Lit::FALSE; regs_now],
                reg_init: vec![Init::Zero; regs_now],
                justice_off: vec![0],
                ..Ts::default()
            },
            errors: Vec::new(),
        };
        if too_large {
            b.error(Diagnostic::new(FCT0007, "too many inputs and registers"));
        }
        b
    }

    fn error(&mut self, d: Diagnostic) {
        if self.errors.len() < MAX_ERRORS {
            self.errors.push(d);
        }
    }

    fn nodes_now(&self) -> u32 {
        self.ts.num_nodes()
    }

    fn check(&mut self, lit: Lit, what: &str) -> Lit {
        if lit.node() >= self.nodes_now() {
            self.error(Diagnostic::new(
                FCT0001,
                format!("{what}: literal {} names no node", lit.raw()),
            ));
            return Lit::FALSE;
        }
        lit
    }

    /// The literal of input `i` (0 for an index out of range, with a diagnostic at build).
    pub fn input(&mut self, i: u32) -> Lit {
        if i >= self.ts.num_inputs {
            self.error(Diagnostic::new(FCT0001, format!("no input {i}")));
            return Lit::FALSE;
        }
        Lit::new(self.ts.input_node(i), false)
    }

    /// The literal of register `r` (0 for an index out of range, with a diagnostic at build).
    pub fn reg(&mut self, r: u32) -> Lit {
        if r >= self.ts.num_regs() {
            self.error(Diagnostic::new(FCT0001, format!("no register {r}")));
            return Lit::FALSE;
        }
        Lit::new(self.ts.reg_node(r), false)
    }

    /// Adds the AND of `a` and `b` and returns its literal. The operands must exist already. The
    /// system stores the larger literal first.
    pub fn and(&mut self, a: Lit, b: Lit) -> Lit {
        let (a, b) = (self.check(a, "and"), self.check(b, "and"));
        if self.nodes_now() >= 1 << 30 {
            self.error(Diagnostic::new(FCT0007, "too many nodes"));
            return Lit::FALSE;
        }
        self.ts.ands.push([a.max(b), a.min(b)]);
        Lit::new(self.nodes_now() - 1, false)
    }

    /// `a | b`.
    pub fn or(&mut self, a: Lit, b: Lit) -> Lit {
        !self.and(!a, !b)
    }

    /// `a ^ b`.
    pub fn xor(&mut self, a: Lit, b: Lit) -> Lit {
        let x = self.and(a, !b);
        let y = self.and(!a, b);
        self.or(x, y)
    }

    /// `s ? a : b`.
    pub fn mux(&mut self, s: Lit, a: Lit, b: Lit) -> Lit {
        let x = self.and(s, a);
        let y = self.and(!s, b);
        self.or(x, y)
    }

    /// Sets the next-state literal of register `r`.
    pub fn set_next(&mut self, r: u32, next: Lit) {
        let next = self.check(next, "next");
        match self.ts.reg_next.get_mut(r as usize) {
            Some(slot) => *slot = next,
            None => self.error(Diagnostic::new(FCT0001, format!("no register {r}"))),
        }
    }

    /// Sets the initial value of register `r`.
    pub fn set_init(&mut self, r: u32, init: Init) {
        match self.ts.reg_init.get_mut(r as usize) {
            Some(slot) => *slot = init,
            None => self.error(Diagnostic::new(FCT0001, format!("no register {r}"))),
        }
    }

    /// Adds an assumption.
    pub fn assume(&mut self, lit: Lit) {
        let lit = self.check(lit, "assumption");
        self.ts.assumptions.push(lit);
    }

    /// Adds a safety property with bad literal `bad`; returns its index.
    pub fn safety(&mut self, bad: Lit) -> u32 {
        let bad = self.check(bad, "safety");
        self.ts.safety.push(bad);
        len32(self.ts.safety.len() - 1)
    }

    /// Adds a justice property; returns its index.
    pub fn justice(&mut self, lits: &[Lit]) -> u32 {
        for &l in lits {
            let l = self.check(l, "justice");
            self.ts.justice_lits.push(l);
        }
        self.ts.justice_off.push(len32(self.ts.justice_lits.len()));
        len32(self.ts.justice_off.len() - 2)
    }

    /// Adds a fairness literal.
    pub fn fairness(&mut self, lit: Lit) {
        let lit = self.check(lit, "fairness");
        self.ts.fairness.push(lit);
    }

    /// Sets a name beside the arrays.
    pub fn name(&mut self, kind: NameKind, index: u32, name: &str) {
        self.ts.names.set(kind, index, name.to_owned());
    }

    /// The system, or the diagnostics of the first misuses.
    ///
    /// # Errors
    ///
    /// `FCT0001` for a literal of no node, `FCT0005` for an initial literal that is not valid,
    /// `FCT0007` for a system too large.
    pub fn build(mut self) -> Result<Ts, Vec<Diagnostic>> {
        self.check_inits();
        if self.errors.is_empty() {
            Ok(self.ts)
        } else {
            Err(self.errors)
        }
    }

    /// The cone of an initial literal holds no input and no register with an initial literal.
    fn check_inits(&mut self) {
        let ts = &self.ts;
        let mut bad: Vec<(u32, String)> = Vec::new();
        for (r, init) in ts.reg_init.iter().enumerate() {
            let Init::Lit(l) = *init else { continue };
            if !ts.has_lit(l) {
                bad.push((r as u32, format!("literal {} names no node", l.raw())));
                continue;
            }
            let mut seen = std::collections::HashSet::new();
            let mut stack = vec![l.node()];
            while let Some(n) = stack.pop() {
                if !seen.insert(n) {
                    continue;
                }
                match ts.kind(n) {
                    Some(NodeKind::Input(_)) => {
                        bad.push((r as u32, "its cone holds an input".to_owned()));
                        break;
                    }
                    Some(NodeKind::Reg(q)) if matches!(ts.reg_init[q as usize], Init::Lit(_)) => {
                        bad.push((
                            r as u32,
                            format!("its cone holds register {q}, which has an initial literal"),
                        ));
                        break;
                    }
                    Some(NodeKind::And) => {
                        if let Some(f) = ts.and_fanins(n) {
                            stack.extend(f.iter().map(|x| x.node()));
                        }
                    }
                    _ => {}
                }
            }
        }
        for (r, why) in bad {
            self.error(Diagnostic::new(
                FCT0005,
                format!("initial literal of register {r}: {why}"),
            ));
        }
    }
}
