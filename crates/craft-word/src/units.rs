//! The units of the Word IR: which row chunks an edit changed.
//!
//! The same rule as the Bit IR (`craft_bit::BitIr::changed_units`): a unit is one chunk of one
//! copy-on-write column (`craft_db::unit`), listed when it is not the same allocation as in an
//! older clone. The column numbers are the order of [`COLUMNS`]. The derived parts (`intern`,
//! `ports`, `mod_ops`) are not units; they follow the columns.

#![allow(
    clippy::many_single_char_names,
    reason = "the new and the old value are n and s, the wire tables w and v"
)]

use craft_db::Column;

use crate::ir::WordIr;

/// The columns, in the order of their numbers.
pub const COLUMNS: [&str; 27] = [
    "args_value",
    "consts_words",
    "modules_alive",
    "modules_library",
    "modules_name",
    "ops_alive",
    "ops_args",
    "ops_attr",
    "ops_kind",
    "ops_module",
    "ops_dp_region",
    "ops_anchor",
    "ops_results",
    "ops_span",
    "ops_span_file",
    "strings",
    "values_op",
    "values_elem",
    "values_width",
    "wires.inout_module",
    "wires.inout_name",
    "wires.inout_width",
    "wires.entry_module",
    "wires.entry_name",
    "wires.entry_members",
    "wires.member_a",
    "wires.member_b",
];

/// The name of the column of `unit`, or `?` past the last.
#[must_use]
pub fn column_name(unit: u32) -> &'static str {
    let c = usize::from(craft_db::unit_parts(unit).0);
    if c == COLUMNS.len() {
        "wires.member_hi"
    } else {
        COLUMNS.get(c).copied().unwrap_or("?")
    }
}

struct Acc {
    out: Vec<u32>,
    next: u16,
}

impl Acc {
    fn col<T: Clone>(&mut self, now: &Column<T>, since: &Column<T>) {
        now.push_changed_units(since, self.next, &mut self.out);
        self.next += 1;
    }
}

impl WordIr {
    /// The units that differ from `since`, an older clone of this value, sorted and without
    /// repeats. A unit that is not listed holds the same rows in both values. A value with
    /// another role is not a clone of `since`: use the units only for the same role.
    #[must_use]
    pub fn changed_units(&self, since: &WordIr) -> Vec<u32> {
        let mut a = Acc {
            out: Vec::new(),
            next: 0,
        };
        let (n, s) = (self, since);
        a.col(&n.args_value, &s.args_value);
        a.col(&n.consts_words, &s.consts_words);
        a.col(&n.modules_alive, &s.modules_alive);
        a.col(&n.modules_library, &s.modules_library);
        a.col(&n.modules_name, &s.modules_name);
        a.col(&n.ops_alive, &s.ops_alive);
        a.col(&n.ops_args, &s.ops_args);
        a.col(&n.ops_attr, &s.ops_attr);
        a.col(&n.ops_kind, &s.ops_kind);
        a.col(&n.ops_module, &s.ops_module);
        a.col(&n.ops_dp_region, &s.ops_dp_region);
        a.col(&n.ops_anchor, &s.ops_anchor);
        a.col(&n.ops_results, &s.ops_results);
        a.col(&n.ops_span, &s.ops_span);
        a.col(&n.ops_span_file, &s.ops_span_file);
        a.col(&n.strings, &s.strings);
        a.col(&n.values_op, &s.values_op);
        a.col(&n.values_elem, &s.values_elem);
        a.col(&n.values_width, &s.values_width);
        let (w, v) = (&n.wires, &s.wires);
        a.col(&w.inout_module, &v.inout_module);
        a.col(&w.inout_name, &v.inout_name);
        a.col(&w.inout_width, &v.inout_width);
        a.col(&w.entry_module, &v.entry_module);
        a.col(&w.entry_name, &v.entry_name);
        a.col(&w.entry_members, &v.entry_members);
        a.col(&w.member_a, &v.member_a);
        a.col(&w.member_b, &v.member_b);
        debug_assert_eq!(usize::from(a.next), COLUMNS.len());
        a.col(&w.member_hi, &v.member_hi);
        let mut out = a.out;
        out.sort_unstable();
        out.dedup();
        out
    }
}
