//! The reset values that come from outside the block: each has to be a constant.
//!
//! A register with an asynchronous reset has a reset value that never changes. A simulator loads the
//! value at the edges of the block only (IEEE 1800-2023 \[@ieee1800-2023\] 9.4.2), and a flip-flop with an
//! asynchronous load follows it as long as the reset is active: for a value that varies these are two
//! designs, for a constant they are one. [`crate::map::proc_ff`] folds what is constant in the block.
//! Any other value is a signal of its module (`Reg::async_rst`), and [`check`] accepts it only when each
//! bit of it is a constant in every instance of the module, below the top of the run:
//!
//! - a bit of a constant is one;
//! - a bit of wiring is one when the bit that it copies is;
//! - a bit of any other operator is one when every bit of all its operands is;
//! - a bit of an input port is one when the bit that each instance of the module connects is. The instances may
//!   connect different constants: each has its own reset value;
//! - everything else varies: an input of the top, a register, a latch, a gated clock, the output of an
//!   instance, a net that nothing or a three-state driver drives, and a bit that depends on itself.
//!
//! So the value that the encoder reads after the hierarchy is inlined is an operator tree on constants. An
//! input that the run holds at a constant (`equiv.constants`) is an input all the same.
//!
//! The check reads the finished modules and every register of them, not only those with a signal that the
//! mapping knows of. Cost: one pass over the registers, and for the values that are no constant of
//! their module each bit behind them once, for all registers together; the walk has its own stack.

use std::collections::BTreeMap;

use sc_api::diag::Diagnostic;
use sc_equiv_model::ir::{Dir, InstTarget, Module, Node, Op, SigId};
use sc_equiv_model::rules::Rules;

use crate::codes::EQV0126;

type R<T> = Result<T, Vec<Diagnostic>>;

/// A register whose reset value is a signal of its module.
#[derive(Clone, Debug)]
pub(crate) struct Loaded {
    /// The register, by its number in the module.
    pub reg: usize,
    /// The name of the variable, and the bit of it that is bit 0 of the register.
    pub name: String,
    pub lo: usize,
    /// The position of the block.
    pub place: serde_json::Value,
}

/// A bit of a signal of a module.
type Bit = (usize, SigId, u32);

/// What drives the signals of a module, by signal.
struct Drivers {
    node: Vec<u32>,
    /// The text of the name of the input port, which an instance binds.
    input: BTreeMap<SigId, String>,
}

const NONE: u32 = u32::MAX;

impl Drivers {
    fn new(m: &Module) -> Drivers {
        let mut node = vec![NONE; m.sigs.len()];
        for (n, k) in m.nodes.iter().zip(0..) {
            if let Some(slot) = node.get_mut(n.out.index()) {
                *slot = k;
            }
        }
        let inputs = m.ports.iter().filter(|p| p.dir == Dir::In);
        Drivers {
            node,
            input: inputs.map(|p| (p.sig, p.name.to_string())).collect(),
        }
    }

    fn of<'m>(&self, m: &'m Module, s: SigId) -> Option<&'m Node> {
        m.nodes.get(*self.node.get(s.index())? as usize)
    }
}

struct Walk<'m> {
    modules: &'m [Module],
    top: usize,
    rules: Rules,
    drivers: BTreeMap<usize, Drivers>,
    /// The instances of each module: the module that holds one, and its number there. Made when a
    /// value follows an input port.
    held_by: Option<Vec<Vec<(usize, usize)>>>,
    /// The bits that the walk has seen: `true` for a constant, `false` for one that is still open.
    seen: BTreeMap<Bit, bool>,
}

/// Refuses the first register of the bodies `modules` whose asynchronous reset value is not a constant in
/// every instance below `top`. `loaded` has what the message says for the registers of a module.
///
/// # Errors
///
/// `EQV0126`.
pub(crate) fn check(
    modules: &[Module],
    top: usize,
    loaded: &BTreeMap<usize, Vec<Loaded>>,
    rules: Rules,
) -> R<()> {
    let mut walk = Walk {
        modules,
        top,
        rules,
        drivers: BTreeMap::new(),
        held_by: None,
        seen: BTreeMap::new(),
    };
    for (k, m) in modules.iter().enumerate() {
        for (i, r) in m.regs.iter().enumerate() {
            let Some((_, _, value)) = r.async_rst else {
                continue;
            };
            for b in 0..width(m, value) {
                let Err(from) = walk.constant((k, value, b)) else {
                    continue;
                };
                let known = loaded.get(&k).into_iter().flatten().find(|l| l.reg == i);
                let (name, lo) =
                    known.map_or_else(|| (r.name.to_string(), 0), |l| (l.name.clone(), l.lo));
                let text = format!(
                    "the reset branch assigns bit {} of `{name}` a value that is not a constant (it follows {from})",
                    lo + b as usize
                );
                let place = known.map_or(serde_json::Value::Null, |l| l.place.clone());
                return Err(vec![Diagnostic::new(EQV0126, text).with_payload(place)]);
            }
        }
    }
    Ok(())
}

fn width(m: &Module, s: SigId) -> u32 {
    m.sigs.get(s.index()).map_or(0, |g| g.width)
}

impl Walk<'_> {
    /// Whether the bit is a constant in every instance; the error says what it follows.
    fn constant(&mut self, root: Bit) -> Result<(), String> {
        enum Step {
            Enter(Bit),
            Leave(Bit),
        }
        let mut steps = vec![Step::Enter(root)];
        while let Some(step) = steps.pop() {
            match step {
                Step::Leave(bit) => {
                    self.seen.insert(bit, true);
                }
                Step::Enter(bit) => match self.seen.get(&bit) {
                    Some(true) => {}
                    // The bit is on the path that leads here.
                    Some(false) => return Err(format!("itself through {}", self.shown(bit))),
                    None => {
                        self.seen.insert(bit, false);
                        steps.push(Step::Leave(bit));
                        let from = self.sources(bit).ok_or_else(|| self.shown(bit))?;
                        steps.extend(from.into_iter().map(Step::Enter));
                    }
                },
            }
        }
        Ok(())
    }

    /// The bits that make `bit` a constant when they are; `None` for a bit that varies.
    fn sources(&mut self, (module, sig, bit): Bit) -> Option<Vec<Bit>> {
        let m = self.modules.get(module)?;
        let drivers = { self.drivers.entry(module) }.or_insert_with(|| Drivers::new(m));
        let Some(node) = drivers.of(m, sig) else {
            let port = drivers.input.get(&sig)?.clone();
            return self.connected(module, &port, bit);
        };
        let first = || node.args.first().copied();
        let of = |sig: SigId, bit: u32| Some(vec![(module, sig, bit)]);
        match &node.op {
            Op::Const(_) => Some(Vec::new()),
            Op::Tristate { .. } | Op::Resolve | Op::Undriven | Op::Free => None,
            Op::Slice { lo, .. } => of(first()?, lo + bit),
            Op::Repl(_) => of(first()?, bit.checked_rem(width(m, first()?))?),
            Op::Ext { signed, .. } => {
                let last = width(m, first()?).checked_sub(1)?;
                if bit > last && !signed {
                    return Some(Vec::new());
                }
                of(first()?, bit.min(last))
            }
            Op::Concat => {
                let mut rest = bit;
                for arg in node.args.iter().rev() {
                    if rest < width(m, *arg) {
                        return of(*arg, rest);
                    }
                    rest -= width(m, *arg);
                }
                None
            }
            // An operator without an operand is none that is known to be a constant.
            _ if node.args.is_empty() => None,
            _ => {
                let args = node.args.iter();
                let bits = args.flat_map(|arg| (0..width(m, *arg)).map(|bit| (module, *arg, bit)));
                Some(bits.collect())
            }
        }
    }

    /// Bit `b` of what each instance of module `k` connects to the input `port`.
    fn connected(&mut self, k: usize, port: &str, b: u32) -> Option<Vec<Bit>> {
        if k == self.top {
            return self.has_fault(false).then(Vec::new);
        }
        let modules = self.modules;
        let held_by = self.held_by.get_or_insert_with(|| {
            let mut by = vec![Vec::new(); modules.len()];
            for (p, m) in modules.iter().enumerate() {
                for (i, inst) in m.insts.iter().enumerate() {
                    if let InstTarget::Module(id) = &inst.target
                        && let Some(slot) = by.get_mut(id.index())
                    {
                        slot.push((p, i));
                    }
                }
            }
            by
        });
        let mut out = Vec::new();
        for (p, i) in held_by.get(k)? {
            let conns = &self.modules.get(*p)?.insts.get(*i)?.conns;
            let c = conns.iter().find(|c| c.dir == Dir::In && c.port == port)?;
            out.push((*p, c.sig, b));
        }
        if self.has_fault(true) {
            out.truncate(1);
        }
        (!out.is_empty()).then_some(out)
    }

    /// The seeded faults: an input of the top is a constant, or with `one_instance` the first
    /// instance of a module speaks for all.
    #[cfg(feature = "mutation-controls")]
    fn has_fault(&self, one_instance: bool) -> bool {
        use sc_equiv_model::rules::Mutation;
        self.rules.mutation()
            == Some(if one_instance {
                Mutation::ResetReadsOneInstance
            } else {
                Mutation::ResetFollowsInput
            })
    }

    #[cfg(not(feature = "mutation-controls"))]
    #[allow(clippy::unused_self, reason = "the seeded faults read the rules")]
    fn has_fault(&self, _one_instance: bool) -> bool {
        let _ = self.rules;
        false
    }

    /// What a message calls a bit that is no constant.
    fn shown(&self, (k, s, _): Bit) -> String {
        let Some(m) = self.modules.get(k) else {
            return "an unknown signal".to_owned();
        };
        let port = m.ports.iter().find(|p| p.dir == Dir::In && p.sig == s);
        let declared = m.sigs.get(s.index()).and_then(|g| g.name.as_ref());
        let reg = m.regs.iter().find(|r| r.q == s && !r.name.0.is_empty());
        let name = port
            .map(|p| p.name.key())
            .or_else(|| declared.map(sc_equiv_model::name::DeclName::key))
            .or_else(|| reg.map(|r| r.name.to_string()));
        name.map_or_else(
            || format!("logic of module `{}`", m.name),
            |n| format!("`{n}` of module `{}`", m.name),
        )
    }
}

#[cfg(test)]
mod tests;
