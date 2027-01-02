//! `set_dont_touch`: the cells and nets that optimisation and mapping leave alone.
//!
//! [`Cx::dont_touch`] resolves the objects of one command to [`TouchRec`]s in command order.
//! `Timer::dont_touch` turns them into design instances and nets; the timer itself does not read
//! them.

use craft_db::constraints::{Constraint, ObjSpec};

use super::query::{Obj, Want};
use super::{Cx, Resolved};
use crate::source::ObjRef;

/// What a `set_dont_touch` names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Touch {
    /// The cell at this index of the graph input.
    Cell(u32),
    /// The net at this index of the graph input.
    Net(u32),
}

/// One object of a `set_dont_touch`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TouchRec {
    /// The object.
    pub object: Touch,
    /// Marked (`true`) or unmarked (`false`).
    pub value: bool,
}

impl Cx<'_> {
    /// `set_dont_touch`: the cells and nets of the command go to `r.dont_touch`.
    pub(super) fn dont_touch(
        &mut self,
        k: &Constraint,
        r: &mut Resolved,
        value: bool,
        specs: &[ObjSpec],
    ) {
        let Some(objs) = self.object_list(
            specs,
            k.file,
            "set_dont_touch object list",
            &[&[Want::Cell, Want::Net]],
        ) else {
            return;
        };
        for o in objs {
            let object = match o {
                Obj::Src(ObjRef::Cell(c)) => Touch::Cell(c),
                Obj::Src(ObjRef::Net(n)) => Touch::Net(n),
                _ => continue,
            };
            r.dont_touch.push(TouchRec { object, value });
        }
    }
}
