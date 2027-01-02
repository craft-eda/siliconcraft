//! Design-rule limits: `set_max_transition`, `set_max_capacitance` and `set_max_fanout`.
//!
//! [`Cx::drc_limit`] resolves the objects of one command to [`DrcLimit`]s, in ps, fF and fanout
//! load, in command order. The check that uses them is `Timer::design_rules` (module `drc`).
//! The reading of the objects is the timer's own (SDC 2.2 Table 6, p26, lists the commands and
//! options and gives no semantics): a design (`[current_design]`) limits every pin; a port or
//! pin limits that pin; a clock limits the pins of its clock network (`-clock_path`), the pins
//! outside the clock network that data launched by the clock reaches (`-data_path`), or both.

use craft_db::constraints::{Constraint, ObjSpec, PathClass, RiseFall};

use super::query::{Obj, Want};
use super::{Cx, Resolved};
use crate::source::ObjRef;
use crate::types::{ClockId, VertexId};

/// The quantity a limit is on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum DrcClass {
    /// The slew at a pin, in ps.
    Transition,
    /// The load a pin drives, in fF.
    Capacitance,
    /// The fanout load a pin drives.
    Fanout,
}

/// What a limit is on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DrcScope {
    /// Every pin of the design.
    Design,
    /// The pins of the paths of a clock.
    Clock(ClockId),
    /// One pin or port.
    Pin(VertexId),
}

/// One limit of the constraints.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DrcLimit {
    /// The quantity.
    pub class: DrcClass,
    /// What the limit is on.
    pub scope: DrcScope,
    /// The limit: ps, fF or fanout load.
    pub value: f64,
    /// The transition a transition limit is for, `[rise, fall]`; both for the other classes.
    pub rf: [bool; 2],
    /// The paths of a clock a limit is for.
    pub path: PathClass,
}

fn rf_set(rf: RiseFall) -> [bool; 2] {
    match rf {
        RiseFall::Both => [true, true],
        RiseFall::Rise => [true, false],
        RiseFall::Fall => [false, true],
    }
}

/// What one design-rule command says besides its objects.
#[derive(Clone, Copy)]
pub(super) struct LimitCmd {
    /// The quantity.
    pub class: DrcClass,
    /// The value in the unit of the file.
    pub value: f64,
    /// The transition.
    pub rf: RiseFall,
    /// The paths of a clock.
    pub path: PathClass,
}

impl Cx<'_> {
    /// `set_max_transition`, `set_max_capacitance` and `set_max_fanout`: the limits of the
    /// command go to `r.drc`. `-clock_path` and `-data_path` limit a clock to the pins of its
    /// clock network or to the other pins its data reaches, and a design to the pins in or
    /// outside the clock network; on a port or pin they have no effect.
    pub(super) fn drc_limit(
        &mut self,
        k: &Constraint,
        r: &mut Resolved,
        cmd: LimitCmd,
        specs: &[ObjSpec],
    ) {
        let LimitCmd {
            class,
            value,
            rf,
            path,
        } = cmd;
        let what = match class {
            DrcClass::Transition => "set_max_transition object list",
            DrcClass::Capacitance => "set_max_capacitance object list",
            DrcClass::Fanout => "set_max_fanout object list",
        };
        let value = match class {
            DrcClass::Transition => self.ps(value, k.file, k.at),
            DrcClass::Capacitance => self.ff(value, k.file, k.at),
            DrcClass::Fanout => Some(value),
        };
        let objs = self.object_list(
            specs,
            k.file,
            what,
            &[&[Want::Design], &[Want::Clock], &[Want::Port, Want::Pin]],
        );
        let (Some(value), Some(objs)) = (value, objs) else {
            return;
        };
        for o in objs {
            let scope = match o {
                Obj::Design => DrcScope::Design,
                Obj::Clock(c) => DrcScope::Clock(c),
                Obj::Src(ObjRef::Port(_) | ObjRef::Pin(_)) => match self.vertex_of(o, k) {
                    Some(v) => DrcScope::Pin(v),
                    None => continue,
                },
                Obj::Src(_) | Obj::Hier(_) => continue,
            };
            r.drc.push(DrcLimit {
                class,
                scope,
                value,
                rf: rf_set(rf),
                path,
            });
        }
    }
}
