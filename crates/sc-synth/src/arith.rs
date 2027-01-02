//! The arithmetic mark on the Bit IR: which regions lost a boundary signal.
//!
//! A region of an adder or carry chain names its boundary signals by role (`craft_db::Role`) as
//! Bit IR literals. A role whose node a pass removed because nothing reads it is taken out and
//! the region stays: an unread output ([`prune_unread_outputs`]) and an operand bit that only
//! unread outputs needed ([`prune_unread_operands`], the top bits of a product wider than what
//! the design keeps). A region left with no output, or that lost an operand that is still read
//! elsewhere (no such pass exists), ends: the caller dissolves it with
//! `Txn::dissolve_dp_region`, which gives the note `DB0016`, so a mark is never lost without a
//! trace.

use craft_api::diag::Diagnostic;
use craft_bit::BitIr;
use craft_core::id::DpRegionId;
use craft_db::Role;

use crate::codes::{SYN0918, SYN0921, SYN0923};

/// A region whose roles were pruned: region, the roles left, the number taken out, whether it
/// is an array region.
type Pruned = (DpRegionId, Vec<(Role, craft_bit::Lit)>, u32, bool);

/// Takes out the roles of the outputs of an arithmetic region (a sum bit or the carry-out) or
/// of an array region (a data bit) whose node a pass removed because nothing reads it: the
/// adder is still an adder with fewer outputs. Returns, per region and in region order, the
/// number of roles taken out and whether the region is an array region; the caller notes it
/// (`SYN0918`, `SYN0921`). One pass over the role literals of every module.
pub fn prune_unread_outputs(ir: &mut BitIr) -> Vec<(DpRegionId, u32, bool)> {
    let mut out = Vec::new();
    for m in ir.modules() {
        out.extend(prune_unread_outputs_in(ir, m));
    }
    out
}

/// [`prune_unread_outputs`] for the regions of module `m`: the cost follows the regions of the
/// module, never the regions of the design.
pub fn prune_unread_outputs_in(
    ir: &mut BitIr,
    m: craft_bit::BModuleId,
) -> Vec<(DpRegionId, u32, bool)> {
    let mut changes: Vec<Pruned> = Vec::new();
    for (r, ports) in ir.arith_regions_of(m) {
        let array = ports.iter().any(|(role, _)| matches!(role, Role::RData(_)));
        let keep: Vec<(Role, craft_bit::Lit)> = ports
            .iter()
            .copied()
            .filter(|(role, l)| !role.is_prunable(array) || ir.is_alive(l.node()))
            .collect();
        if keep.len() != ports.len() {
            let n = u32::try_from(ports.len() - keep.len()).unwrap_or(u32::MAX);
            changes.push((r, keep, n, array));
        }
    }
    let mut out = Vec::with_capacity(changes.len());
    for (r, keep, n, array) in changes {
        ir.set_arith_ports(m, r, keep);
        out.push((r, n, array));
    }
    out
}

/// Takes out the operand roles (`A`, `B`, `Cin`, `FuseA`, `FuseB`) of an arithmetic region whose
/// node a pass removed because nothing reads it, when the region keeps a live output role: no
/// output of the region reads such a bit (the bit is dead), so the region computes the same
/// outputs from the operands left. An array region keeps its rule (a lost row select dissolves
/// it). Returns, per region and in region order, the number of roles taken out; the caller
/// notes it (`SYN0923`). One pass over the role literals of every module. Call it after
/// [`prune_unread_outputs`].
pub fn prune_unread_operands(ir: &mut BitIr) -> Vec<(DpRegionId, u32)> {
    let mut out = Vec::new();
    for m in ir.modules() {
        out.extend(prune_unread_operands_in(ir, m));
    }
    out
}

/// [`prune_unread_operands`] for the regions of module `m`.
pub fn prune_unread_operands_in(ir: &mut BitIr, m: craft_bit::BModuleId) -> Vec<(DpRegionId, u32)> {
    /// A region whose roles change: region, the roles it keeps, the roles taken out.
    type RoleChange = (DpRegionId, Vec<(Role, craft_bit::Lit)>, u32);
    let mut changes: Vec<RoleChange> = Vec::new();
    for (r, ports) in ir.arith_regions_of(m) {
        let array = ports
            .iter()
            .any(|(role, _)| matches!(role, Role::RData(_) | Role::Row(..)));
        let live_output = ports
            .iter()
            .any(|(role, l)| role.is_output() && ir.is_alive(l.node()));
        if array || !live_output {
            continue;
        }
        let keep: Vec<(Role, craft_bit::Lit)> = ports
            .iter()
            .copied()
            .filter(|(role, l)| role.is_output() || ir.is_alive(l.node()))
            .collect();
        if keep.len() != ports.len() {
            let n = u32::try_from(ports.len() - keep.len()).unwrap_or(u32::MAX);
            changes.push((r, keep, n));
        }
    }
    let mut out = Vec::with_capacity(changes.len());
    for (r, keep, n) in changes {
        ir.set_arith_ports(m, r, keep);
        out.push((r, n));
    }
    out
}

/// The regions that lost what makes them an adder, in region order: an operand or carry-in
/// literal on a node that is no longer live, or no output role left (every sum bit and the
/// carry-out are gone, or there were none left to record). Constants are never lost. One pass
/// over the role literals of every module. Call [`prune_unread_outputs`] and
/// [`prune_unread_operands`] first.
#[must_use]
pub fn lost_regions(ir: &BitIr) -> Vec<DpRegionId> {
    let mut out: Vec<DpRegionId> = Vec::new();
    for m in ir.modules() {
        out.extend(lost_regions_in(ir, m));
    }
    out.sort_unstable();
    out.dedup();
    out
}

/// [`lost_regions`] for the regions of module `m`, in region order.
#[must_use]
pub fn lost_regions_in(ir: &BitIr, m: craft_bit::BModuleId) -> Vec<DpRegionId> {
    let mut out: Vec<DpRegionId> = Vec::new();
    for (r, ports) in ir.arith_regions_of(m) {
        let array = ports.iter().any(|(role, _)| matches!(role, Role::RData(_)));
        let input_gone = ports
            .iter()
            .any(|(role, l)| !role.is_prunable(array) && !ir.is_alive(l.node()));
        let no_output = !ports.iter().any(|(role, _)| role.is_output());
        if input_gone || no_output {
            out.push(r);
        }
    }
    out.sort_unstable();
    out.dedup();
    out
}

/// The notes of a prune, in the order of the lists: `SYN0918` (outputs of an arithmetic region)
/// or `SYN0921` (signals of an array region) for each region that lost output roles, then
/// `SYN0923` for each region that lost operand roles.
#[must_use]
pub fn prune_notes_of(
    outputs: &[(DpRegionId, u32, bool)],
    operands: &[(DpRegionId, u32)],
) -> Vec<Diagnostic> {
    outputs
        .iter()
        .map(|&(r, n, array)| {
            if array {
                Diagnostic::new(
                    SYN0921,
                    format!(
                        "array region {r} lost the roles of {n} {} that nothing reads",
                        if n == 1 { "signal" } else { "signals" }
                    ),
                )
            } else {
                Diagnostic::new(
                    SYN0918,
                    format!(
                        "arithmetic region {r} lost the roles of {n} outputs that nothing reads"
                    ),
                )
            }
        })
        .chain(operands.iter().map(|&(r, n)| {
            Diagnostic::new(
                SYN0923,
                format!(
                    "arithmetic region {r} lost the roles of {n} operand {} that nothing reads",
                    if n == 1 { "bit" } else { "bits" }
                ),
            )
        }))
        .collect()
}

/// What the prune of one module did: the roles taken out and the regions that are lost.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ModulePrune {
    /// Per region, the roles of unread outputs taken out and whether it is an array region.
    pub outputs: Vec<(DpRegionId, u32, bool)>,
    /// Per region, the roles of unread operand bits taken out.
    pub operands: Vec<(DpRegionId, u32)>,
    /// The regions of the module that lost an input or every output, in region order: their
    /// roles are taken out here and the caller dissolves them.
    pub lost: Vec<DpRegionId>,
}

/// The prune of module `m` that a compaction needs: [`prune_unread_outputs_in`], then
/// [`prune_unread_operands_in`], then the roles of the regions of [`lost_regions_in`] are taken
/// out (a lost region keeps no role, so none is left on a row that goes). The cost follows the
/// regions of the module. It is the hook of `BitBody::commit_compact_hooked`.
pub fn prune_module(ir: &mut BitIr, m: craft_bit::BModuleId) -> ModulePrune {
    let outputs = prune_unread_outputs_in(ir, m);
    let operands = prune_unread_operands_in(ir, m);
    let lost = lost_regions_in(ir, m);
    for &r in &lost {
        ir.set_arith_ports(m, r, Vec::new());
    }
    ModulePrune {
        outputs,
        operands,
        lost,
    }
}

#[cfg(test)]
#[allow(
    clippy::many_single_char_names,
    reason = "a, b are operands, g, h gates, m the module, r the region"
)]
mod tests {
    use craft_bit::BitIr;
    use craft_core::id::DpRegionId;
    use craft_db::Role;

    use super::lost_regions;

    /// A module with two inputs and the gates `g = a & b` and `h = g ^ a`, the region 2 with
    /// the roles `A(0)` on `a`, `Sum(0)` on `g` and `Cout` on `!h`.
    fn fixture() -> (BitIr, craft_bit::BModuleId, [craft_bit::Lit; 4]) {
        let mut ir = BitIr::new();
        let m = ir.add_module("m");
        let a = ir.add_input(m, "a", 0).unwrap();
        let b = ir.add_input(m, "b", 0).unwrap();
        let r = Some(DpRegionId::new(2));
        let g = ir.and(m, a, b, r).unwrap();
        let h = ir.xor(m, g, a, r).unwrap();
        ir.add_output(m, "o", 0, h).unwrap();
        ir.set_arith_ports(
            m,
            DpRegionId::new(2),
            vec![(Role::A(0), a), (Role::Sum(0), g), (Role::Cout, h.not())],
        );
        (ir, m, [a, b, g, h])
    }

    #[test]
    fn a_region_with_live_roles_is_not_lost() {
        let (ir, ..) = fixture();
        assert_eq!(lost_regions(&ir).len(), 0);
    }

    #[test]
    fn a_replaced_node_takes_its_role_with_it_and_the_polarity_follows() {
        let (mut ir, m, [a, b, g, h]) = fixture();
        // `g` is replaced by the complement of a new equal gate; the role goes to it.
        let g2 = ir.and(m, b, a, None).unwrap();
        ir.replace_uses(g, g2.not()).unwrap();
        let ports = ir.arith_ports(m, DpRegionId::new(2));
        let sum = ports.iter().find(|p| p.0 == Role::Sum(0)).unwrap().1;
        assert_eq!(sum, g2.not());
        // The role of an unchanged node stays.
        let cout = ports.iter().find(|p| p.0 == Role::Cout).unwrap().1;
        assert_eq!(cout, h.not());
        assert_eq!(lost_regions(&ir).len(), 0);
    }

    #[test]
    fn an_unread_output_role_is_taken_out_and_the_region_stays() {
        let (mut ir, m, [a, b, ..]) = fixture();
        // A second sum bit that nothing reads: its role goes when the node does.
        let extra = ir.xor(m, a, b, Some(DpRegionId::new(2))).unwrap();
        let mut roles = ir.arith_ports(m, DpRegionId::new(2)).to_vec();
        roles.push((Role::Sum(1), extra));
        ir.set_arith_ports(m, DpRegionId::new(2), roles);
        ir.kill_node(extra.node()).unwrap();
        let pruned = super::prune_unread_outputs(&mut ir);
        assert_eq!(pruned, vec![(DpRegionId::new(2), 1, false)]);
        let left: Vec<Role> = ir
            .arith_ports(m, DpRegionId::new(2))
            .iter()
            .map(|p| p.0)
            .collect();
        assert_eq!(left, vec![Role::A(0), Role::Sum(0), Role::Cout]);
        assert_eq!(lost_regions(&ir).len(), 0);
    }

    #[test]
    fn an_unread_top_operand_bit_loses_its_role_and_the_region_stays() {
        // Two bits: sum 0 = a0 ^ b0 is read, sum 1 = a1 ^ b1 ^ (a0 & b0) is not, and the
        // operand bits 1 are gates (as the rows of a product) that only sum 1 reads.
        let mut ir = BitIr::new();
        let m = ir.add_module("m");
        let r = DpRegionId::new(0);
        let [a0, b0, x, y] = ["a0", "b0", "x", "y"].map(|n| ir.add_input(m, n, 0).unwrap());
        let a1 = ir.and(m, x, y, None).unwrap();
        let b1 = ir.xor(m, x, y, None).unwrap();
        let s0 = ir.xor(m, a0, b0, Some(r)).unwrap();
        let c0 = ir.and(m, a0, b0, Some(r)).unwrap();
        let p1 = ir.xor(m, a1, b1, Some(r)).unwrap();
        let s1 = ir.xor(m, p1, c0, Some(r)).unwrap();
        ir.add_output(m, "o", 0, s0).unwrap();
        ir.set_arith_ports(
            m,
            r,
            vec![
                (Role::A(0), a0),
                (Role::B(0), b0),
                (Role::A(1), a1),
                (Role::B(1), b1),
                (Role::Sum(0), s0),
                (Role::Sum(1), s1),
            ],
        );
        // What nothing reads goes, as the removal of unread logic does it.
        for n in [s1, p1, c0, a1, b1] {
            ir.kill_node(n.node()).unwrap();
        }
        assert_eq!(super::prune_unread_outputs(&mut ir), vec![(r, 1, false)]);
        assert_eq!(super::prune_unread_operands(&mut ir), vec![(r, 2)]);
        let left: Vec<Role> = ir.arith_ports(m, r).iter().map(|p| p.0).collect();
        assert_eq!(left, vec![Role::A(0), Role::B(0), Role::Sum(0)]);
        assert_eq!(lost_regions(&ir), Vec::<DpRegionId>::new());
    }

    #[test]
    fn a_region_with_no_output_left_is_lost() {
        let (mut ir, m, [_, _, g, h]) = fixture();
        let c = ir.add_input(m, "c", 0).unwrap();
        let port = ir.ports_of(m)[2];
        ir.set_port_driver(m, port, c).unwrap();
        ir.kill_node(h.node()).unwrap();
        ir.kill_node(g.node()).unwrap();
        assert_eq!(super::prune_unread_outputs(&mut ir).len(), 1);
        assert_eq!(lost_regions(&ir), vec![DpRegionId::new(2)]);
    }

    #[test]
    fn a_killed_role_node_loses_the_region() {
        let (mut ir, m, [_, _, _, h]) = fixture();
        // Nothing reads `h` after the port is cut loose, so it can be killed.
        let c = ir.add_input(m, "c", 0).unwrap();
        let port = ir.ports_of(m)[2];
        ir.set_port_driver(m, port, c).unwrap();
        ir.kill_node(h.node()).unwrap();
        // The operand of the region is dead too: the input role is gone.
        assert_eq!(
            lost_regions(&ir).len(),
            0,
            "an output role alone is pruned, not lost"
        );
        let x = ir.add_input(m, "x", 0).unwrap();
        // Replace the operand role by a killed gate: the region loses an input role.
        let dead = ir.and(m, x, c, None).unwrap();
        ir.set_arith_ports(
            m,
            DpRegionId::new(2),
            vec![(Role::A(0), dead), (Role::Sum(0), x)],
        );
        ir.kill_node(dead.node()).unwrap();
        assert_eq!(lost_regions(&ir), vec![DpRegionId::new(2)]);
    }
}
