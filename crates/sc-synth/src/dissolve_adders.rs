//! `dissolve_adders`: the adders and carry chains with a constant operand end as regions, so the
//! passes of the logic script optimise their gates with the logic around them. The pass
//! `relax_area` of `sc-opt` runs it when a trial map shows slack: on every region of the rule
//! when the design has the slack, on the regions it names ([`DissolveAdders::only`]) when only
//! they have it.
//!
//! Two things keep an arithmetic region as the lowering built it: every command of the script
//! freezes the gates of a region with roles (class `SWEEP` of `craft_logic::frozen`,
//! `mark_classes`), and the cover holds every role node as a net (`netlist::role_nodes`,
//! `State::select_roles`). For an adder with an operand that is all constant (an incrementer, a
//! counter, an add of a constant, a compare against a constant) that costs area: the constant
//! bits fold half of the adder away and the logic that reads the sum (a multiplexer, as in a
//! counter) would absorb much of the rest. The pass takes the tag and the roles off every gate
//! of the live regions that the rule names, and the stage `logic_opt` ends their records in its
//! transaction ([`DissolveReport::regions`]; the notes `DB0016` come from there).
//!
//! The rule: a live region whose
//! record is of kind `Add` and whose parent is not a `Sum` region (the final adder of a
//! multiplier or add tree stays with its tree), or of kind `CarryOut`, ends when one of its two
//! operands is all constant: it has at least one `A(i)` role and every `A(i)` literal is a
//! constant, or the same for `B`. An adder of two variable operands stays a region: the level
//! rule of `rewrite`, `refactor` and `resub` (the largest level of the whole body) lets a prefix
//! adder that is not on the deepest path grow deeper, so ending it lengthens paths. `Sum`
//! regions, their final adders and array reads stay.
//!
//! Cost: one scan of the region roles of the modules and one pass over the tags of the rows
//! (`BitIr::clear_dp_regions_batch`). Both are serial and linear in the regions and rows, run once
//! and only when `relax_area` applies: an edit-sized part next to the trial map and the script
//! round that surround it, which are parallel. The regions come in ascending order, so the result does not depend
//! on the thread count. The check is [`RewriteRefinement`](crate::rewrite::RewriteRefinement):
//! the function does not change.

use craft_api::diag::Diagnostic;
use craft_api::fact::Fact;
use craft_core::id::DpRegionId;
use craft_db::{ArithKind, Role};
use craft_kernel::Env;
use craft_pass::{CheckKind, IrKind, OutputBy, Pass, PassMeta};

use crate::dce::BitSubject;

/// What the pass did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DissolveReport {
    /// The regions whose tags and roles the pass took off, ascending: the caller ends their
    /// records in its transaction.
    pub regions: Vec<DpRegionId>,
}

/// The test-only faults of the pass, by rule.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DissolveFault {
    /// No region ends.
    KeepAdders,
    /// The constant-operand test is left out: adders of two variable operands end too.
    AnyOperand,
    /// The kind test and the tree test are left out: the final adder of a tree with a constant
    /// operand ends too. The constant-operand test stays, and with its clause "at least one
    /// role" it keeps a `Sum` region or an array read (no `A` or `B` role) out.
    EveryKind,
    /// The clause "at least one role" of the constant-operand test is left out, so a region with
    /// no `A` role passes as an all-constant `A`, and the kind test is left out with it: the kind
    /// test and the clause both keep a `Sum` region out, so only both together show the clause.
    NoRoleClause,
}

impl DissolveFault {
    /// Every fault, in a fixed order.
    pub const ALL: [DissolveFault; 4] = [
        DissolveFault::KeepAdders,
        DissolveFault::AnyOperand,
        DissolveFault::EveryKind,
        DissolveFault::NoRoleClause,
    ];

    /// The name of the fault as the `MUTATE:` line of a case writes it after `dissolve_adders.`.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            DissolveFault::KeepAdders => "keep_adders",
            DissolveFault::AnyOperand => "any_operand",
            DissolveFault::EveryKind => "every_kind",
            DissolveFault::NoRoleClause => "no_role_clause",
        }
    }

    /// The fault called `name`.
    #[must_use]
    pub fn parse(name: &str) -> Option<DissolveFault> {
        DissolveFault::ALL.into_iter().find(|f| f.name() == name)
    }
}

/// The pass: see the module.
#[derive(Debug, Default)]
pub struct DissolveAdders {
    /// What the last run did.
    pub report: DissolveReport,
    /// A test-only fault.
    pub fault: Option<DissolveFault>,
    /// The regions the pass may end, ascending; `None` for every region of the rule. The pass
    /// `relax_area` names the regions that have slack of their own when the design as a whole
    /// has not.
    pub only: Option<Vec<DpRegionId>>,
}

impl DissolveAdders {
    /// The description of the pass.
    pub const META: PassMeta = PassMeta::new(
        "dissolve_adders",
        "End the adder regions with a constant operand before the logic script",
        IrKind::Bit,
    )
    .with_parts(&[Fact::Bit], &[Fact::Bit])
    .with_knobs(&["synth.self_check_patterns", "run.self_check"])
    .with_phases(&["dissolve_adders"])
    .with_facts(&[Fact::Bit], &[], &[Fact::Netlist])
    .with_check(CheckKind::Output {
        by: OutputBy::Simulate {
            patterns: "synth.self_check_patterns",
        },
    });

    /// The regions the pass ends in `subject`, ascending.
    #[must_use]
    pub fn regions(&self, subject: &BitSubject) -> Vec<DpRegionId> {
        let every_kind = self.fault == Some(DissolveFault::EveryKind);
        let any_operand = self.fault == Some(DissolveFault::AnyOperand);
        let no_clause = self.fault == Some(DissolveFault::NoRoleClause);
        let table = &subject.regions;
        let in_table = |r: DpRegionId| r.raw() < table.len() && table.is_alive(r);
        let kind_ends = |r: DpRegionId| {
            let Some(rec) = table.record(r) else {
                return false;
            };
            if every_kind || no_clause {
                return true;
            }
            match rec.kind {
                ArithKind::CarryOut => true,
                ArithKind::Add => !rec.parent.is_some_and(|p| {
                    in_table(p) && table.record(p).is_some_and(|q| q.kind == ArithKind::Sum)
                }),
                ArithKind::Sum | ArithKind::ArrayRead => false,
            }
        };
        let mut out: Vec<DpRegionId> = subject
            .ir
            .arith_regions()
            .filter(|&(_, r, _)| in_table(r) && kind_ends(r))
            .filter(|&(_, _, ports)| any_operand || constant_operand(ports, !no_clause))
            .map(|(_, r, _)| r)
            .filter(|r| {
                self.only
                    .as_ref()
                    .is_none_or(|only| only.binary_search(r).is_ok())
            })
            .collect();
        out.sort_unstable();
        out.dedup();
        out
    }
}

/// Whether one of the two operands of the roles `ports` is all constant: at least one `A(i)`
/// role and every `A(i)` literal a constant, or the same for `B`. Without `need_role` (a test
/// fault) an operand with no role is constant.
fn constant_operand(ports: &[(Role, craft_bit::Lit)], need_role: bool) -> bool {
    let all_constant = |pick: fn(&Role) -> bool| {
        let mut any = !need_role;
        for (role, lit) in ports {
            if pick(role) {
                if lit.node() != craft_bit::Lit::FALSE.node() {
                    return false;
                }
                any = true;
            }
        }
        any
    };
    all_constant(|r| matches!(r, Role::A(_))) || all_constant(|r| matches!(r, Role::B(_)))
}

impl Pass<BitSubject> for DissolveAdders {
    type Evidence = ();

    fn meta(&self) -> PassMeta {
        Self::META
    }

    fn run(&mut self, subject: &mut BitSubject, env: &mut Env) -> Result<(), Diagnostic> {
        let _phase = env.live.phase("dissolve_adders");
        self.report = DissolveReport::default();
        if self.fault == Some(DissolveFault::KeepAdders) {
            return Ok(());
        }
        env.job.check()?;
        let regions = self.regions(subject);
        if regions.is_empty() {
            return Ok(());
        }
        if let (Some(ir), _) = subject.ir.clear_dp_regions_batch(&regions) {
            subject.ir = ir;
        }
        self.report.regions = regions;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use craft_bit::Lit;

    /// The clause "at least one role" of the constant-operand rule, on the ports directly (the
    /// case `a_product_keeps_its_sum_region...` shows it through a `Sum` region): with it dropped
    /// a region with no `A` role passes as an all-constant `A`.
    #[test]
    fn an_operand_with_no_role_is_not_constant() {
        let var = Lit::new(craft_bit::NodeId::new(5), false);
        assert!(!constant_operand(&[], true));
        assert!(constant_operand(&[], false));
        assert!(!constant_operand(
            &[(Role::B(0), var), (Role::Sum(0), var)],
            true
        ));
        assert!(!constant_operand(
            &[(Role::A(0), var), (Role::Sum(0), var)],
            true
        ));
        // One operand all constant, the other not: the region ends.
        assert!(constant_operand(
            &[
                (Role::A(0), Lit::TRUE),
                (Role::A(1), Lit::FALSE),
                (Role::B(0), var),
            ],
            true
        ));
        // One variable bit in the operand keeps the region.
        assert!(!constant_operand(
            &[
                (Role::A(0), Lit::FALSE),
                (Role::A(1), var),
                (Role::B(0), var),
            ],
            true
        ));
    }
}
