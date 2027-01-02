//! The rows of global and detailed routing (`route.global.iter`, `route.detailed.iter`), sent
//! from the serial point of an iteration, in program order, from figures the iteration already
//! has. Nothing here sweeps the design.
//!
//! A `Track` lives for one loop. It tells whether a row went out (a loop that failed before
//! its first row sends no stop), the iteration of the last row (a later row of the kept state
//! repeats it) and whether the stop went out (a stop is sent once).

use std::cell::{Cell, RefCell};

use craft_api::diag::Diagnostic;
use craft_api::live::Live;
use craft_api::progress::{Kind, MAX_FIELDS, route_detailed_iter};
use sc_drc::Rule;

use crate::codes::LAYERS_CUT;

/// What the rows need to say about the design: the DBU per um and the names of the routing
/// layers, lowest first.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RowUnits {
    /// The DBU per um.
    pub dbu_per_um: u32,
    /// The names of the routing layers, lowest first.
    pub layers: Vec<String>,
}

impl RowUnits {
    /// DBU as um.
    #[must_use]
    #[allow(clippy::cast_precision_loss, reason = "lengths for reporting")]
    pub fn um(&self, dbu: f64) -> f64 {
        dbu / f64::from(self.dbu_per_um.max(1))
    }

    /// The labels of the first `n` layers, at most [`MAX_FIELDS`]; a layer without a name is
    /// left out.
    #[must_use]
    pub fn labels(&self, n: usize) -> Vec<&str> {
        self.layers
            .iter()
            .take(n.min(MAX_FIELDS))
            .map(String::as_str)
            .collect()
    }
}

/// The note that the detail shows the lowest [`MAX_FIELDS`] of `total` routing layers, when it
/// has to.
#[must_use]
pub fn layers_note(total: usize) -> Option<Diagnostic> {
    (total > MAX_FIELDS).then(|| {
        Diagnostic::new(
            LAYERS_CUT,
            format!(
                "the design has {total} routing layers; the layer detail of the rows shows the lowest {MAX_FIELDS}"
            ),
        )
    })
}

/// What a loop has told the view so far.
#[derive(Default)]
pub(crate) struct Track {
    started: Cell<bool>,
    stopped: Cell<bool>,
    last: Cell<u32>,
    values: RefCell<Vec<f64>>,
}

impl Track {
    /// A row of iteration `it`.
    pub(crate) fn row(
        &self,
        live: &Live,
        kind: &'static Kind,
        (it, limit): (u32, u32),
        values: &[f64],
    ) {
        self.started.set(true);
        self.last.set(it);
        values.clone_into(&mut self.values.borrow_mut());
        live.row(kind, it, Some(limit), values);
    }

    /// The values of the last row.
    pub(crate) fn values(&self) -> Vec<f64> {
        self.values.borrow().clone()
    }

    /// The iteration of the last row, or `None` before the first.
    pub(crate) fn last(&self) -> Option<u32> {
        self.started.get().then(|| self.last.get())
    }

    /// The loop ended with `code`; nothing is sent before a row or after a stop.
    pub(crate) fn stop(&self, live: &Live, kind: &'static Kind, code: &'static str) {
        if self.started.get() && !self.stopped.get() {
            self.stopped.set(true);
            live.stop(kind, code);
        }
    }
}

/// The classes of the violation kinds of a row, as the router's own groups (`NsMetal` is a
/// spacing): the checker has more rule kinds than a row has
/// fields, so a row counts them in these classes (the fields `short` to `other`).
pub const CLASSES: usize = 6;

/// The class of a rule kind: 0 short, 1 spacing, 2 minimum area, 3 width and shape, 4
/// enclosure and cuts, 5 other. No rule falls through: a new rule kind must name its class.
#[must_use]
pub fn class_of(r: Rule) -> usize {
    match r {
        Rule::Short | Rule::CutShort | Rule::CutJoin | Rule::OpenPort | Rule::ViaInPin => 0,
        Rule::MetalSpacing
        | Rule::NsMetal
        | Rule::EolSpacing
        | Rule::CutSpacing
        | Rule::Lef58Eol
        | Rule::EolKeepOut
        | Rule::CornerSpacing
        | Rule::CutClassSpacing
        | Rule::CutLayerSpacing
        | Rule::AdjacentCutSpacing => 1,
        Rule::MinArea | Rule::MinEnclosedArea => 2,
        Rule::MinWidth | Rule::MinStep | Rule::RectOnly => 3,
        Rule::Enclosure | Rule::CutClassEnclosure | Rule::MinimumCut | Rule::LineEndEnclosure => 4,
        Rule::OffGrid | Rule::RightWayOnGrid | Rule::NoMask | Rule::TrackMask => 5,
    }
}

/// What a detailed loop leaves for the command: the iteration, limit and values of its last
/// row and the stop it ended with. The command sends the stop after it has stored and counted
/// the routes ([`RowEnd::finish`]), so the last row, the output and the result line agree.
#[derive(Clone, Debug, PartialEq)]
pub struct RowEnd {
    /// The iteration of the last row.
    pub iter: u32,
    /// The iteration limit of the loop.
    pub limit: u32,
    /// The values of the last row.
    pub last: Vec<f64>,
    /// The stop code.
    pub stop: &'static str,
}

/// The figures of the routes as the command has them after the loop: the rule engine's
/// violations by class, the wire in DBU and the vias with their access vias, and the wire in
/// DBU of each routing layer (lowest first).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FinalFigures {
    /// The violations by class ([`class_of`]).
    pub kinds: [u64; CLASSES],
    /// The wire in DBU.
    pub wire_dbu: u64,
    /// The vias.
    pub vias: u64,
    /// The wire in DBU of each routing layer.
    pub wire_by_layer: Vec<u64>,
}

impl RowEnd {
    /// Sends one more row at the iteration of the last row when `f` differs from it, with the
    /// detail of the wire by layer, then the stop. The row keeps the `rerouted` of the row it
    /// replaces and has the figures of `f`.
    #[allow(
        clippy::cast_precision_loss,
        reason = "counts and lengths for reporting"
    )]
    pub fn finish(self, live: &Live, units: &RowUnits, f: &FinalFigures) {
        let kind = route_detailed_iter();
        let violations: u64 = f.kinds.iter().sum();
        let mut v = vec![self.last.first().copied().unwrap_or(0.0), violations as f64];
        v.extend(f.kinds.iter().map(|&n| n as f64));
        v.push(units.um(f.wire_dbu as f64));
        v.push(f.vias as f64);
        if self.last.get(1..) != v.get(1..) {
            live.row(kind, self.iter, Some(self.limit), &v);
            let labels = units.labels(f.wire_by_layer.len());
            let by: Vec<f64> = f.wire_by_layer[..labels.len()]
                .iter()
                .map(|&d| units.um(d as f64))
                .collect();
            live.detail(kind, self.iter, Some(&labels), &by);
        }
        live.stop(kind, self.stop);
    }
}

/// Sends the stop `failed` when dropped before [`EndGuard::finish`]: an error of the command
/// between the loop and its end.
pub struct EndGuard {
    live: Live,
    end: Option<RowEnd>,
}

impl EndGuard {
    /// Guards the end of a loop that left `end` (none: it sent no row).
    #[must_use]
    pub fn new(live: &Live, end: Option<RowEnd>) -> EndGuard {
        EndGuard {
            live: live.clone(),
            end,
        }
    }

    /// The loop ended well: [`RowEnd::finish`].
    pub fn finish(&mut self, units: &RowUnits, f: &FinalFigures) {
        if let Some(e) = self.end.take() {
            e.finish(&self.live, units, f);
        }
    }
}

impl Drop for EndGuard {
    fn drop(&mut self) {
        if self.end.take().is_some() {
            self.live.stop(route_detailed_iter(), "failed");
        }
    }
}

/// The counts per class of the counts per rule.
#[must_use]
pub fn classes(rules: &[(Rule, u64)]) -> [u64; CLASSES] {
    let mut out = [0; CLASSES];
    for &(r, n) in rules {
        out[class_of(r)] += n;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_rule_has_a_class_and_the_counts_add_up() {
        let all: Vec<(Rule, u64)> = Rule::ALL.iter().map(|&r| (r, 3)).collect();
        let c = classes(&all);
        assert_eq!(c.iter().sum::<u64>(), 3 * Rule::ALL.len() as u64);
        assert!(c.iter().all(|&n| n > 0), "{c:?}");
        assert_eq!(classes(&[(Rule::CutShort, 2), (Rule::Short, 5)])[0], 7);
        assert_eq!(classes(&[(Rule::MinStep, 1)])[3], 1);
        // As the router's own group: a non-sufficient metal overlap is a spacing.
        assert_eq!(class_of(Rule::NsMetal), 1);
    }

    #[test]
    fn more_layers_than_the_detail_holds_say_so_once_and_keep_the_lowest() {
        assert!(layers_note(MAX_FIELDS).is_none());
        let n = layers_note(MAX_FIELDS + 3).unwrap();
        assert_eq!(n.code().as_str(), "RTE0042");
        assert!(n.message.contains("15 routing layers"), "{}", n.message);
        let u = RowUnits {
            dbu_per_um: 1000,
            layers: (0..15).map(|i| format!("m{i}")).collect(),
        };
        let l = u.labels(15);
        assert_eq!((l.len(), l[0], l[11]), (MAX_FIELDS, "m0", "m11"));
    }
}
