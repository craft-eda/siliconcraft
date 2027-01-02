//! Equality of the live structure of two Word IRs.
//!
//! [`WordIr::content_eq`] compares rows, so an IR with killed ops is not equal to the IR that
//! its text reads back as: the text drops the dead ops and numbers the rest densely. This
//! module compares what the text can say: the live modules in ID order, the live ops of each
//! in ID order, and for each op its kind, operands, widths, attributes (names and constants by
//! content), region tag and place. It does not use the printer, so a printer that drops
//! information is seen.

use crate::ir::WordIr;

/// Whether `a` and `b` have the same live structure: modules, ops, operands (by position,
/// forward operands included), widths, names, constants, region tags and source places. Killed
/// ops, dead modules and the numbering of rows do not count. A region tag counts as the rank of
/// its region among the regions that live ops use, in region ID order, as the printer numbers
/// them, so two IRs compare equal whatever their region IDs are.
///
/// The role is not part of a text, so a golden IR and a working IR with the same structure are
/// equal.
///
/// The cost is linear in the rows of both, plus `n log n` for the string pool of each copy (an
/// interned name is looked up in an ordered map) and for the region ranks. Each IR is copied
/// once without its dead rows, so the peak memory is the two IRs and their two copies.
#[must_use]
pub fn structurally_equal(a: &WordIr, b: &WordIr) -> bool {
    match (a.compacted(), b.compacted()) {
        (Some(a), Some(b)) => a.content_eq(&b),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bits::Bits;
    use crate::ids::{OpId, StrId, ValueId};
    use crate::op::{OpKind, OpSpec};

    fn build(dead_first: bool, width: u32) -> WordIr {
        let mut ir = WordIr::new();
        let m = ir.add_module("m").unwrap();
        ir.add_module("junk").unwrap();
        let k = Bits::from_words(8, &[5]).unwrap();
        let dead = dead_first.then(|| ir.add_op(m, OpSpec::Const(&k), None, None).unwrap());
        let a = ir
            .add_op(m, OpSpec::Input { name: "a", width }, None, None)
            .unwrap();
        let v = ValueId::new(ir.op_results(a).start);
        ir.add_op(
            m,
            OpSpec::Output {
                name: "y",
                value: v,
            },
            None,
            None,
        )
        .unwrap();
        if let Some(d) = dead {
            ir.kill_op(d).unwrap();
        }
        ir
    }

    #[test]
    fn a_dead_op_does_not_count_but_content_eq_sees_it() {
        let with_dead = build(true, 8);
        let clean = build(false, 8);
        assert!(!with_dead.content_eq(&clean));
        assert!(structurally_equal(&with_dead, &clean));
    }

    #[test]
    fn a_different_width_or_name_is_seen() {
        assert!(!structurally_equal(&build(true, 8), &build(false, 9)));
        let mut other = WordIr::new();
        let m = other.add_module("m2").unwrap();
        let a = other
            .add_op(
                m,
                OpSpec::Input {
                    name: "a",
                    width: 8,
                },
                None,
                None,
            )
            .unwrap();
        let v = ValueId::new(other.op_results(a).start);
        other
            .add_op(
                m,
                OpSpec::Output {
                    name: "y",
                    value: v,
                },
                None,
                None,
            )
            .unwrap();
        other.add_module("junk").unwrap();
        assert!(!structurally_equal(&build(false, 8), &other));
    }

    /// Compacting an IR that the reader built (no dead rows, ops grouped by module) changes
    /// nothing. A column that `compacted` drops or changes (flags, names, constants, callees,
    /// regions, places, port indexes) is seen here, and is not hidden by being dropped on both
    /// sides of `structurally_equal`.
    #[test]
    fn compacting_an_ir_without_dead_rows_keeps_every_column() {
        for seed in crate::fuzz::seeds() {
            let mut db = craft_db::Db::new();
            let mut txn = db.begin();
            let (ir, _) = crate::text::parse(seed, "seed", &mut txn).unwrap();
            let _ = txn.commit("parse");
            assert!(ir.content_eq(&ir.compacted().unwrap()), "{seed}");
        }
    }

    fn read(text: &str) -> WordIr {
        let mut db = craft_db::Db::new();
        let mut txn = db.begin();
        let (ir, _) = crate::text::parse(text, "t", &mut txn).unwrap();
        let _ = txn.commit("parse");
        ir
    }

    const FEEDBACK: &str = "sc.word 1\nmodule \"m\" {\n  %0 = input \"clk\" : i1\n  %1 = reg \"q\" %0, %2 : i1\n  %2 = not %1 : i1\n  output \"q\" %1\n}\n";

    /// A forward operand (`%2` is read by `%1` before it is defined) is compared.
    #[test]
    fn a_forward_operand_is_compared() {
        let a = read(FEEDBACK);
        assert!(structurally_equal(&a, &read(FEEDBACK)));
        // Only the data operand of the register differs.
        let b = read(&FEEDBACK.replace("reg \"q\" %0, %2", "reg \"q\" %0, %1"));
        assert!(!structurally_equal(&a, &b));
        // Only the clock operand differs, it is a backward one.
        let c = read(&FEEDBACK.replace("reg \"q\" %0, %2", "reg \"q\" %2, %2"));
        assert!(!structurally_equal(&a, &c));
    }

    fn with_regions(ids: [u32; 2]) -> WordIr {
        let mut ir = WordIr::new();
        let m = ir.add_module("m").unwrap();
        for (i, r) in ids.into_iter().enumerate() {
            let name = if i == 0 { "a" } else { "b" };
            let a = ir
                .add_op(m, OpSpec::Input { name, width: 4 }, None, None)
                .unwrap();
            let v = ValueId::new(ir.op_results(a).start);
            ir.add_op(
                m,
                OpSpec::Nary {
                    kind: OpKind::Not,
                    args: &[v],
                },
                Some(craft_core::id::DpRegionId::new(r)),
                None,
            )
            .unwrap();
        }
        ir
    }

    /// A region tag counts as the rank of its region among the used regions, in region ID
    /// order: the IDs themselves do not matter, their order does.
    #[test]
    fn region_tags_are_compared_by_rank() {
        assert!(structurally_equal(
            &with_regions([3, 9]),
            &with_regions([0, 1])
        ));
        assert!(structurally_equal(
            &with_regions([9, 3]),
            &with_regions([1, 0])
        ));
        assert!(!structurally_equal(
            &with_regions([3, 9]),
            &with_regions([1, 0])
        ));
        assert!(!structurally_equal(
            &with_regions([3, 3]),
            &with_regions([3, 9])
        ));
    }

    #[test]
    fn the_same_ir_is_equal_to_itself_and_a_clone() {
        let ir = build(true, 8);
        assert!(structurally_equal(&ir, &ir.clone()));
    }

    /// Only the regions of live modules take a rank, as the printer numbers them.
    #[test]
    fn a_dead_module_does_not_take_a_region_rank() {
        let clean = with_regions([5, 7]);
        // The same ops, plus a module with a tagged op that is not live.
        let mut with_dead = with_regions([5, 7]);
        let dead = with_dead.add_module("dead").unwrap();
        with_dead
            .add_op(
                dead,
                OpSpec::Input {
                    name: "x",
                    width: 1,
                },
                Some(craft_core::id::DpRegionId::new(1)),
                None,
            )
            .unwrap();
        with_dead.modules_alive.set(dead.raw(), false);
        assert_eq!(with_dead.modules().len(), 1);
        assert!(structurally_equal(&clean, &with_dead));
    }

    const MEMORY: &str = "sc.word 1\nmodule \"m\" {\n  %0 = input \"a\" : i1\n  %1 = memory \"ram[0:1][3:0]\" : !array<2 x i4>\n  %2 = read_port %1, %0 : i4\n  output \"q\" %2\n}\n";

    /// The name of a memory is compared by its text: two texts that differ only in it put the
    /// two names in the same row of their string pools.
    #[test]
    fn a_memory_with_another_name_is_seen() {
        let a = read(MEMORY);
        let b = read(&MEMORY.replace("\"ram[", "\"rom["));
        assert!(!a.content_eq(&b));
        assert!(!structurally_equal(&a, &b));
        assert!(a.content_eq(&read(MEMORY)));
    }

    /// The copy gives a memory its name, also when a killed op left strings in the pool that
    /// the copy does not have.
    #[test]
    fn compacting_keeps_the_name_of_a_memory() {
        let mut ir = WordIr::new();
        let m = ir.add_module("m").unwrap();
        let memory = |name| OpSpec::Memory {
            name,
            rows: 2,
            width: 4,
        };
        let dead = ir.add_op(m, memory("old[0:1][3:0]"), None, None).unwrap();
        ir.add_op(m, memory("ram[0:1][3:0]"), None, None).unwrap();
        ir.kill_op(dead).unwrap();
        let copy = ir.compacted().unwrap();
        let [_, name] = copy.op_attr(OpId::new(0));
        assert_eq!(copy.str(StrId::new(name)), "ram[0:1][3:0]");
    }

    /// The role is not in the text, so a golden copy equals the working value.
    #[test]
    fn a_golden_ir_equals_the_working_one() {
        let ir = read(FEEDBACK);
        let golden = ir.golden();
        assert!(!ir.content_eq(&golden));
        assert!(structurally_equal(&ir, &golden));
        assert!(structurally_equal(&golden, &golden.clone()));
    }
}
