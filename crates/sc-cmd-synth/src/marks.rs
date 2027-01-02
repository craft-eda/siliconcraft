//! The arithmetic mark across the Bit IR steps: a region whose boundary signal a step removed
//! is dissolved with its note, never silently.

use craft_api::diag::Diagnostic;
use craft_bit::BitIr;
use craft_db::Txn;
use sc_synth::arith::{lost_regions, prune_notes_of, prune_unread_operands, prune_unread_outputs};

/// Takes the roles of unread outputs, and then of the operand bits that only those needed, out
/// of `bit` and returns one note for each region that lost some: `SYN0918` (outputs) and
/// `SYN0923` (operand bits) for an arithmetic region, `SYN0921` for an array region. Call it before the Bit IR is set in the transaction.
pub(super) fn prune_notes(bit: &mut BitIr) -> Vec<Diagnostic> {
    let outputs = prune_unread_outputs(bit);
    let operands = prune_unread_operands(bit);
    prune_notes_of(&outputs, &operands)
}

/// Dissolves, in `t`, the arithmetic regions of `bit` that lost a boundary signal, and returns
/// the notes (`DB0016`). Call it after the transaction has set `bit` as the extension, so the
/// dissolve takes the roles out of the stored value too.
///
/// # Errors
/// The error of the dissolve, which cannot happen for a live region.
pub(super) fn dissolve_lost(t: &mut Txn<'_>, bit: &BitIr) -> Result<Vec<Diagnostic>, Diagnostic> {
    // The caller has pruned the unread outputs (`prune_notes`) before it set the Bit IR.
    dissolve_regions(t, &lost_regions(bit))
}

/// Dissolves, in `t`, the regions `lost` (the regions a run of per-command passes names at its
/// end, `sc_synth::ScriptReport::lost`) and returns the notes (`DB0016`) in region order. A
/// region that is dissolved already, or that the design does not hold, is skipped.
///
/// # Errors
/// The error of the dissolve, which cannot happen for a live region.
pub(super) fn dissolve_regions(
    t: &mut Txn<'_>,
    lost: &[craft_core::id::DpRegionId],
) -> Result<Vec<Diagnostic>, Diagnostic> {
    let mut seen = std::collections::BTreeSet::new();
    let live: Vec<craft_core::id::DpRegionId> = lost
        .iter()
        .copied()
        .filter(|&r| {
            r.raw() < t.design().dp_regions.len()
                && t.design().dp_regions.is_alive(r)
                && seen.insert(r)
        })
        .collect();
    t.dissolve_dp_regions(&live).map_err(Diagnostic::from)
}

#[cfg(test)]
#[allow(
    clippy::many_single_char_names,
    reason = "a, b are inputs, g, h gates, m the module, r the region"
)]
mod tests {
    use std::sync::Arc;

    use craft_bit::{BIT, BitIr};
    use craft_core::id::DpRegionId;
    use craft_db::{ArithKind, ArithRecord, Db, Role};

    use super::dissolve_lost;

    /// A Bit IR with two marked regions; the role signal of the second one is then killed.
    fn fixture() -> (Db, BitIr) {
        let mut ir = BitIr::new();
        let m = ir.add_module("m");
        let a = ir.add_input(m, "a", 0).unwrap();
        let b = ir.add_input(m, "b", 0).unwrap();
        let (r0, r1) = (DpRegionId::new(0), DpRegionId::new(1));
        let g = ir.and(m, a, b, Some(r0)).unwrap();
        let h = ir.xor(m, a, b, Some(r1)).unwrap();
        ir.add_output(m, "o", 0, g).unwrap();
        ir.set_arith_ports(m, r0, vec![(Role::A(0), a), (Role::Sum(0), g)]);
        ir.set_arith_ports(m, r1, vec![(Role::A(0), a), (Role::Sum(0), h)]);
        let mut db = Db::new();
        let mut t = db.begin();
        let rec = ArithRecord {
            kind: ArithKind::Sum,
            width: 1,
            parent: None,
            arch: 0,
        };
        let (d0, d1) = (
            t.add_dp_region_with("r0", rec),
            t.add_dp_region_with("r1", rec),
        );
        // Both close a counter tree: a record of two addends.
        let tree = vec![
            craft_db::Addend {
                neg: false,
                product: false,
                ext: craft_db::Ext::None,
                width_a: 1,
                width_b: 0,
                signed_a: false,
                signed_b: false,
                shift: 0,
                constant: false,
            };
            2
        ];
        t.set_dp_addends(d0, tree.clone()).unwrap();
        t.set_dp_addends(d1, tree).unwrap();
        t.set_extension(Arc::new(ir.clone())).unwrap();
        let _ = t.commit("setup");
        // Nothing reads `h`, so it goes.
        ir.kill_node(h.node()).unwrap();
        (db, ir)
    }

    /// A sum region and the adder inside it share the sum bit `h`; when `h` goes, both lose their
    /// only output, both get `SYN0918` and both are dissolved, each with its own `DB0016`.
    /// Mutation: `is_output` that does not count `Sum` of a region with fused roles, or a
    /// dissolve that stops at the sum region, fails the counts.
    #[test]
    fn a_sum_region_and_its_final_adder_end_together_when_the_sum_bit_goes() {
        let mut ir = BitIr::new();
        let m = ir.add_module("m");
        let a = ir.add_input(m, "a", 0).unwrap();
        let b = ir.add_input(m, "b", 0).unwrap();
        let (r0, r1) = (DpRegionId::new(0), DpRegionId::new(1));
        let g = ir.and(m, a, b, Some(r0)).unwrap();
        let h = ir.xor(m, g, a, Some(r1)).unwrap();
        ir.add_output(m, "o", 0, g).unwrap();
        ir.set_arith_ports(m, r0, vec![(Role::FuseA(0, 0), a), (Role::Sum(0), h)]);
        ir.set_arith_ports(m, r1, vec![(Role::A(0), g), (Role::Sum(0), h)]);
        let mut db = Db::new();
        let mut t = db.begin();
        let sum = ArithRecord {
            kind: ArithKind::Sum,
            width: 1,
            parent: None,
            arch: 0,
        };
        let s = t.add_dp_region_with("top.sum0", sum);
        t.add_dp_region_with(
            "top.add0",
            ArithRecord {
                kind: ArithKind::Add,
                parent: Some(s),
                ..sum
            },
        );
        t.set_dp_addends(
            s,
            vec![craft_db::Addend {
                neg: false,
                product: false,
                ext: craft_db::Ext::None,
                width_a: 1,
                width_b: 0,
                signed_a: false,
                signed_b: false,
                shift: 0,
                constant: false,
            }],
        )
        .unwrap();
        t.set_extension(Arc::new(ir.clone())).unwrap();
        let _ = t.commit("setup");
        // Nothing reads `h`.
        ir.kill_node(h.node()).unwrap();
        let pruned = super::prune_notes(&mut ir);
        let codes: Vec<&str> = pruned.iter().map(|d| d.code().as_str()).collect();
        assert_eq!(codes, ["SYN0918", "SYN0918"]);
        let bit = Arc::new(ir);
        let mut t = db.begin();
        t.set_extension(bit.clone() as Arc<dyn craft_db::Extension>)
            .unwrap();
        let notes = dissolve_lost(&mut t, &bit).unwrap();
        let _ = t.commit("step");
        assert_eq!(notes.len(), 2);
        assert!(
            notes[0].message.contains("top.sum0"),
            "{}",
            notes[0].message
        );
        assert!(
            notes[1].message.contains("top.add0"),
            "{}",
            notes[1].message
        );
        let d = db.snapshot().design;
        assert!(!d.dp_regions.is_alive(r0) && !d.dp_regions.is_alive(r1));
        assert_eq!(d.dp_regions.addends(r0).len(), 0);
    }

    #[test]
    fn a_region_whose_unread_top_operand_bit_goes_keeps_its_mark_with_syn0923() {
        // Sum 0 = a0 ^ b0 is read; sum 1 and the operand gate a1 that only it reads go.
        let mut ir = BitIr::new();
        let m = ir.add_module("m");
        let [a0, b0, x, y] = ["a0", "b0", "x", "y"].map(|n| ir.add_input(m, n, 0).unwrap());
        let r = DpRegionId::new(0);
        let a1 = ir.and(m, x, y, None).unwrap();
        let s0 = ir.xor(m, a0, b0, Some(r)).unwrap();
        let s1 = ir.xor(m, a1, a0, Some(r)).unwrap();
        ir.add_output(m, "o", 0, s0).unwrap();
        ir.set_arith_ports(
            m,
            r,
            vec![
                (Role::A(0), a0),
                (Role::B(0), b0),
                (Role::A(1), a1),
                (Role::Sum(0), s0),
                (Role::Sum(1), s1),
            ],
        );
        let mut db = Db::new();
        let mut t = db.begin();
        let rec = ArithRecord {
            kind: ArithKind::Add,
            width: 2,
            parent: None,
            arch: 0,
        };
        t.add_dp_region_with("r0", rec);
        t.set_extension(Arc::new(ir.clone())).unwrap();
        let _ = t.commit("setup");
        ir.kill_node(s1.node()).unwrap();
        ir.kill_node(a1.node()).unwrap();
        let pruned = super::prune_notes(&mut ir);
        let codes: Vec<&str> = pruned.iter().map(|d| d.code().as_str()).collect();
        assert_eq!(codes, ["SYN0918", "SYN0923"]);
        assert_eq!(
            pruned[1].message,
            format!("arithmetic region {r} lost the roles of 1 operand bit that nothing reads")
        );
        let bit = Arc::new(ir);
        let mut t = db.begin();
        t.set_extension(bit.clone() as Arc<dyn craft_db::Extension>)
            .unwrap();
        assert_eq!(dissolve_lost(&mut t, &bit).unwrap().len(), 0);
        let _ = t.commit("step");
        let d = db.snapshot().design;
        assert!(d.dp_regions.is_alive(r));
        let stored = d.ext::<BitIr>(&BIT).unwrap();
        let roles: Vec<Role> = stored.arith_ports(m, r).iter().map(|p| p.0).collect();
        assert_eq!(roles, [Role::A(0), Role::B(0), Role::Sum(0)]);
    }

    #[test]
    fn a_region_that_lost_a_role_is_dissolved_with_a_note_and_the_other_stays() {
        let (mut db, mut ir) = fixture();
        let pruned = super::prune_notes(&mut ir);
        assert_eq!(pruned.len(), 1);
        assert_eq!(pruned[0].code().as_str(), "SYN0918");
        assert_eq!(
            pruned[0].message,
            format!(
                "arithmetic region {} lost the roles of 1 outputs that nothing reads",
                DpRegionId::new(1)
            )
        );
        let bit = Arc::new(ir);
        let mut t = db.begin();
        t.set_extension(bit.clone() as Arc<dyn craft_db::Extension>)
            .unwrap();
        let notes = dissolve_lost(&mut t, &bit).unwrap();
        let _ = t.commit("step");
        assert_eq!(notes.len(), 1);
        assert_eq!(notes[0].code().as_str(), "DB0016");
        assert!(notes[0].message.contains("r1"), "{}", notes[0].message);
        let d = db.snapshot().design;
        assert!(d.dp_regions.is_alive(DpRegionId::new(0)));
        assert!(!d.dp_regions.is_alive(DpRegionId::new(1)));
        assert!(d.dp_regions.record(DpRegionId::new(1)).is_none());
        // The pass that broke the tree took its record with the region: no stale addends.
        assert_eq!(d.dp_regions.addends(DpRegionId::new(1)).len(), 0);
        assert!(d.dp_regions.addends.get(1).is_none());
        assert_eq!(d.dp_regions.addends(DpRegionId::new(0)).len(), 2);
        // The stored Bit IR lost the roles of the dissolved region only.
        let stored = d.ext::<BitIr>(&BIT).unwrap();
        let m = stored.modules()[0];
        assert_eq!(stored.arith_ports(m, DpRegionId::new(0)).len(), 2);
        assert_eq!(stored.arith_ports(m, DpRegionId::new(1)).len(), 0);
    }

    /// An array region over two data bits: the rows 0 and 1 (the second a gate that nothing
    /// reads, so a test can remove it) and the data bits `o0` and `o1`. Returns the nodes
    /// `(sel1, o1)`.
    fn array_fixture() -> (Db, BitIr, craft_bit::Lit, craft_bit::Lit) {
        let mut ir = BitIr::new();
        let m = ir.add_module("m");
        let s0 = ir.add_input(m, "s0", 0).unwrap();
        let x = ir.add_input(m, "x", 0).unwrap();
        let d0 = ir.add_input(m, "d0", 0).unwrap();
        let d1 = ir.add_input(m, "d1", 0).unwrap();
        let r = DpRegionId::new(0);
        let sel1 = ir.and(m, s0, x, None).unwrap();
        let o0 = ir.and(m, s0, d0, Some(r)).unwrap();
        let o1 = ir.and(m, s0, d1, Some(r)).unwrap();
        ir.set_arith_ports(
            m,
            r,
            vec![
                (Role::Row(0, 0), s0),
                (Role::Row(0, 1), sel1),
                (Role::RData(0), o0),
                (Role::RData(1), o1),
            ],
        );
        let mut db = Db::new();
        let mut t = db.begin();
        let rec = ArithRecord {
            kind: ArithKind::ArrayRead,
            width: 2,
            parent: None,
            arch: 0,
        };
        t.add_dp_region_with("mem", rec);
        t.set_extension(Arc::new(ir.clone())).unwrap();
        let _ = t.commit("setup");
        (db, ir, sel1, o1)
    }

    #[test]
    fn an_unread_data_bit_of_an_array_region_loses_its_role_with_its_own_note() {
        let (mut db, mut ir, _, o1) = array_fixture();
        ir.kill_node(o1.node()).unwrap();
        let pruned = super::prune_notes(&mut ir);
        assert_eq!(pruned.len(), 1);
        assert_eq!(pruned[0].code().as_str(), "SYN0921");
        assert_eq!(
            pruned[0].message,
            format!(
                "array region {} lost the roles of 1 signal that nothing reads",
                DpRegionId::new(0)
            )
        );
        // The read is still a read with one data bit: nothing is dissolved.
        let bit = Arc::new(ir);
        let mut t = db.begin();
        t.set_extension(bit.clone() as Arc<dyn craft_db::Extension>)
            .unwrap();
        assert_eq!(dissolve_lost(&mut t, &bit).unwrap().len(), 0);
        let _ = t.commit("step");
        let d = db.snapshot().design;
        assert!(d.dp_regions.is_alive(DpRegionId::new(0)));
        let m = bit.modules()[0];
        let roles: Vec<Role> = bit
            .arith_ports(m, DpRegionId::new(0))
            .iter()
            .map(|p| p.0)
            .collect();
        assert_eq!(
            roles,
            vec![Role::Row(0, 0), Role::Row(0, 1), Role::RData(0)]
        );
    }

    #[test]
    fn an_unread_row_select_of_an_array_region_loses_its_role_and_the_region_stays() {
        let (mut db, mut ir, sel1, _) = array_fixture();
        ir.kill_node(sel1.node()).unwrap();
        let pruned = super::prune_notes(&mut ir);
        assert_eq!(pruned.len(), 1);
        assert_eq!(pruned[0].code().as_str(), "SYN0921");
        let bit = Arc::new(ir);
        let mut t = db.begin();
        t.set_extension(bit.clone() as Arc<dyn craft_db::Extension>)
            .unwrap();
        assert_eq!(dissolve_lost(&mut t, &bit).unwrap().len(), 0);
        let _ = t.commit("step");
        let m = bit.modules()[0];
        let roles: Vec<Role> = bit
            .arith_ports(m, DpRegionId::new(0))
            .iter()
            .map(|p| p.0)
            .collect();
        assert_eq!(roles, vec![Role::Row(0, 0), Role::RData(0), Role::RData(1)]);
    }

    #[test]
    fn an_array_region_with_no_data_bit_left_is_dissolved_with_db0016() {
        let (mut db, mut ir, _, o1) = array_fixture();
        // Both data bits go.
        let o0 = ir.arith_ports(ir.modules()[0], DpRegionId::new(0))[2].1;
        ir.kill_node(o1.node()).unwrap();
        ir.kill_node(o0.node()).unwrap();
        assert_eq!(super::prune_notes(&mut ir).len(), 1);
        let bit = Arc::new(ir);
        let mut t = db.begin();
        t.set_extension(bit.clone() as Arc<dyn craft_db::Extension>)
            .unwrap();
        let notes = dissolve_lost(&mut t, &bit).unwrap();
        let _ = t.commit("step");
        assert_eq!(notes.len(), 1);
        assert_eq!(notes[0].code().as_str(), "DB0016");
        assert!(notes[0].message.contains("mem"), "{}", notes[0].message);
        let d = db.snapshot().design;
        assert!(!d.dp_regions.is_alive(DpRegionId::new(0)));
        assert!(d.dp_regions.record(DpRegionId::new(0)).is_none());
    }

    /// A script of per-command passes: the notes of the roles come with each pass in order, the
    /// region that lost its last output has no role left in the Bit IR after the pass, and the
    /// stage dissolves the regions the script names once, at its end, in its transaction.
    #[test]
    fn a_script_of_passes_dissolves_its_lost_regions_at_the_end() {
        use sc_synth::{BitSubject, ScriptCommand, StepFaults, run_script};
        let (mut db, ir) = fixture();
        let snap = db.snapshot();
        let mut env = craft_kernel::Env::default();
        for d in sc_synth::dev_knob_defs() {
            env.knobs.insert(d.name, d.default);
        }
        let mut subject = BitSubject {
            ir,
            regions: snap.design.dp_regions.clone(),
            libs: None,
            tops: Vec::new(),
            kept: Vec::new(),
        };
        let script = [ScriptCommand::Balance, ScriptCommand::Rewrite];
        let rep = run_script(&mut env, &mut subject, &script, StepFaults::default()).unwrap();
        // the note is the one of the first command; the second finds nothing left to prune
        let codes: Vec<&str> = rep.notes.iter().map(|d| d.code().as_str()).collect();
        assert_eq!(codes, ["SYN0918"]);
        assert_eq!(rep.lost, [DpRegionId::new(1)]);
        let m = subject.ir.modules()[0];
        assert_eq!(subject.ir.arith_ports(m, DpRegionId::new(1)).len(), 0);
        assert_eq!(subject.ir.arith_ports(m, DpRegionId::new(0)).len(), 2);
        // the stage sets the Bit IR and dissolves the lost regions in one transaction
        let mut t = db.begin();
        t.set_extension(Arc::new(subject.ir) as Arc<dyn craft_db::Extension>)
            .unwrap();
        let notes = super::dissolve_regions(&mut t, &rep.lost).unwrap();
        let _ = t.commit("synth.logic_opt");
        assert_eq!(notes.len(), 1);
        assert_eq!(notes[0].code().as_str(), "DB0016");
        let d = db.snapshot().design;
        assert!(d.dp_regions.is_alive(DpRegionId::new(0)));
        assert!(!d.dp_regions.is_alive(DpRegionId::new(1)));
    }

    #[test]
    fn nothing_is_dissolved_when_every_role_is_live() {
        let (mut db, _) = fixture();
        let snap = db.snapshot();
        let bit = snap.design.ext::<BitIr>(&BIT).unwrap().clone();
        let mut t = db.begin();
        assert_eq!(dissolve_lost(&mut t, &bit).unwrap().len(), 0);
    }
}
