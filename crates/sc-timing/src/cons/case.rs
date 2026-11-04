//! `set_case_analysis`: the objects of the command as vertices with a constant value.
//!
//! [`case_analysis`](super::case_analysis) reads only these commands, before
//! [`resolve`](super::resolve); [`crate::constants::propagate`] then applies the values to the
//! graph.

use sc_db::constraints::{Constraint, ObjSpec};

use super::query::Want;
use super::{Cx, Obj};

impl Cx<'_> {
    /// The ports and pins of one `set_case_analysis` get `value`.
    pub(super) fn case_seeds(&mut self, k: &Constraint, value: bool, specs: &[ObjSpec]) {
        let Some(objs) = self.object_list(
            specs,
            k.file,
            "set_case_analysis object list",
            &[&[Want::Port, Want::Pin]],
        ) else {
            return;
        };
        for o in objs {
            if let Obj::Src(_) = o
                && let Some(v) = self.vertex_of(o, k)
            {
                self.case.push((v, value));
            }
        }
    }
}
