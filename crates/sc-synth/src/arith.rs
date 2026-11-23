//! The arithmetic mark on the Bit IR: which regions lost a boundary signal.
//!
//! A region of an adder or carry chain names its boundary signals by role (`sc_db::Role`) as
//! Bit IR literals. A pass that removes the node of a role literal ends the region: the caller
//! dissolves it with `Txn::dissolve_dp_region`, which gives the note `DB0016`, so a mark is
//! never lost without a trace.

use sc_bit::BitIr;
use sc_core::id::DpRegionId;
use sc_db::Role;

/// A region whose roles were pruned: module, region, the roles left, the number taken out.
type Pruned = (
    sc_bit::BModuleId,
    DpRegionId,
    Vec<(Role, sc_bit::Lit)>,
    u32,
    bool,
);

fn is_output(role: Role) -> bool {
    matches!(role, Role::Sum(_) | Role::Cout | Role::RData(_))
}

/// Whether the pass may take out the role of an unread node: the outputs of an adder, the data
/// bits of an array read, and the row selects of an array read (a row whose data is constant
/// has no gate that reads its select).
fn prunable(role: Role, array: bool) -> bool {
    is_output(role) || (array && matches!(role, Role::Row(..)))
}

/// Takes out the roles of the outputs of an arithmetic region (a sum bit or the carry-out) or
/// of an array region (a data bit) whose node a pass removed because nothing reads it: the
/// adder is still an adder with fewer outputs. Returns, per region and in region order, the
/// number of roles taken out and whether the region is an array region; the caller notes it
/// (`SYN0918`, `SYN0921`). One pass over the role literals.
pub fn prune_unread_outputs(ir: &mut BitIr) -> Vec<(DpRegionId, u32, bool)> {
    let mut changes: Vec<Pruned> = Vec::new();
    for (m, r, ports) in ir.arith_regions() {
        let array = ports.iter().any(|(role, _)| matches!(role, Role::RData(_)));
        let keep: Vec<(Role, sc_bit::Lit)> = ports
            .iter()
            .copied()
            .filter(|(role, l)| !prunable(*role, array) || ir.is_alive(l.node()))
            .collect();
        if keep.len() != ports.len() {
            let n = u32::try_from(ports.len() - keep.len()).unwrap_or(u32::MAX);
            changes.push((m, r, keep, n, array));
        }
    }
    let mut out = Vec::with_capacity(changes.len());
    for (m, r, keep, n, array) in changes {
        ir.set_arith_ports(m, r, keep);
        out.push((r, n, array));
    }
    out
}

/// The regions that lost what makes them an adder, in region order: an operand or carry-in
/// literal on a node that is no longer live, or no output role left (every sum bit and the
/// carry-out are gone, or there were none left to record). Constants are never lost. One pass
/// over the role literals. Call [`prune_unread_outputs`] first.
#[must_use]
pub fn lost_regions(ir: &BitIr) -> Vec<DpRegionId> {
    let mut out: Vec<DpRegionId> = Vec::new();
    for (_, r, ports) in ir.arith_regions() {
        let array = ports.iter().any(|(role, _)| matches!(role, Role::RData(_)));
        let input_gone = ports
            .iter()
            .any(|(role, l)| !prunable(*role, array) && !ir.is_alive(l.node()));
        let no_output = !ports.iter().any(|(role, _)| is_output(*role));
        if input_gone || no_output {
            out.push(r);
        }
    }
    out.sort_unstable();
    out.dedup();
    out
}

#[cfg(test)]
#[allow(
    clippy::many_single_char_names,
    reason = "a, b are operands, g, h gates, m the module, r the region"
)]
mod tests {
    use sc_bit::BitIr;
    use sc_core::id::DpRegionId;
    use sc_db::Role;

    use super::lost_regions;

    /// A module with two inputs and the gates `g = a & b` and `h = g ^ a`, the region 2 with
    /// the roles `A(0)` on `a`, `Sum(0)` on `g` and `Cout` on `!h`.
    fn fixture() -> (BitIr, sc_bit::BModuleId, [sc_bit::Lit; 4]) {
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
