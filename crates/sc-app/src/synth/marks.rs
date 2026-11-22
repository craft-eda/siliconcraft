//! The arithmetic mark across the Bit IR steps: a region whose boundary signal a step removed
//! is dissolved with its note, never silently.

use sc_api::diag::Diagnostic;
use sc_bit::BitIr;
use sc_db::Txn;
use sc_synth::arith::{lost_regions, prune_unread_outputs};
use sc_synth::codes::SYN0918;

/// Takes the roles of unread outputs out of `bit` and returns one note `SYN0918` for each
/// region that lost some. Call it before the Bit IR is set in the transaction.
pub(super) fn prune_notes(bit: &mut BitIr) -> Vec<Diagnostic> {
    prune_unread_outputs(bit)
        .into_iter()
        .map(|(r, n)| {
            Diagnostic::new(
                SYN0918,
                format!("arithmetic region {r} lost the roles of {n} outputs that nothing reads"),
            )
        })
        .collect()
}

/// Dissolves, in `t`, the arithmetic regions of `bit` that lost a boundary signal, and returns
/// the notes (`DB0016`). Call it after the transaction has set `bit` as the extension, so the
/// dissolve takes the roles out of the stored value too.
///
/// # Errors
/// The error of the dissolve, which cannot happen for a live region.
pub(super) fn dissolve_lost(t: &mut Txn<'_>, bit: &BitIr) -> Result<Vec<Diagnostic>, Diagnostic> {
    // The caller has pruned the unread outputs (`prune_notes`) before it set the Bit IR.
    let mut notes = Vec::new();
    for r in lost_regions(bit) {
        if r.raw() >= t.design().dp_regions.len() || !t.design().dp_regions.is_alive(r) {
            continue;
        }
        notes.push(t.dissolve_dp_region(r).map_err(Diagnostic::from)?);
    }
    Ok(notes)
}

#[cfg(test)]
#[allow(
    clippy::many_single_char_names,
    reason = "a, b are inputs, g, h gates, m the module, r the region"
)]
mod tests {
    use std::sync::Arc;

    use sc_bit::{BIT, BitIr};
    use sc_core::id::DpRegionId;
    use sc_db::{ArithKind, ArithRecord, Db, Role};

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
            kind: ArithKind::Add,
            width: 1,
            parent: None,
        };
        let (d0, d1) = (
            t.add_dp_region_with("r0", rec),
            t.add_dp_region_with("r1", rec),
        );
        // Both close a counter tree: a record of two addends.
        let tree = vec![
            sc_db::Addend {
                neg: false,
                product: false,
                ext: sc_db::Ext::None,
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
        t.set_extension(bit.clone() as Arc<dyn sc_db::Extension>)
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

    #[test]
    fn nothing_is_dissolved_when_every_role_is_live() {
        let (mut db, _) = fixture();
        let snap = db.snapshot();
        let bit = snap.design.ext::<BitIr>(&BIT).unwrap().clone();
        let mut t = db.begin();
        assert_eq!(dissolve_lost(&mut t, &bit).unwrap().len(), 0);
    }
}
