//! The rule interface of pin access: one check over a small layout.
//!
//! A rule engine answers one question: given a few shapes with owners, of which some are placed
//! by this check (routed) and the rest are fixed, what is the first broken rule that involves a
//! routed shape? Shapes of one owner that touch on a layer form a polygon; a pair of fixed
//! shapes is not checked; a shape rule needs a part of the polygon to be routed.
//! [`crate::access::LocalRules`] is the small implementation over the library rules.

use sc_core::geom::{Dbu, Rect};

/// A shape of a check.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Item {
    /// The layer.
    pub layer: u16,
    /// Who the shape belongs to: shapes of one owner are connected when they touch.
    pub owner: u32,
    /// The rectangle.
    pub rect: Rect,
    /// True for a shape the check places (a via, a stub); false for a fixed shape.
    pub routed: bool,
}

/// The kind of rule a check found broken.
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize, serde::Deserialize,
)]
pub enum RuleKind {
    /// Two owners overlap or touch on a layer.
    Short,
    /// A rectangle is narrower than the minimum width.
    Width,
    /// Metal spacing by width and parallel run length.
    Spacing,
    /// End-of-line spacing.
    EndOfLine,
    /// Minimum step.
    MinStep,
    /// Cut spacing.
    CutSpacing,
    /// Via enclosure.
    Enclosure,
}

impl RuleKind {
    /// The name in messages and reports.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            RuleKind::Short => "short",
            RuleKind::Width => "width",
            RuleKind::Spacing => "spacing",
            RuleKind::EndOfLine => "end of line",
            RuleKind::MinStep => "minimum step",
            RuleKind::CutSpacing => "cut spacing",
            RuleKind::Enclosure => "enclosure",
        }
    }
}

/// A broken rule.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Hit {
    /// The rule.
    pub rule: RuleKind,
    /// The layer it was found on.
    pub layer: u16,
}

/// The rule queries and checks pin access asks for.
pub trait AccessRules: Sync {
    /// The largest distance at which a shape on `layer` can break a rule with another shape:
    /// anything farther is not passed to a check.
    fn reach(&self, layer: u16) -> Dbu;

    /// The first broken rule that involves a routed item of `items`, or `None`. The answer
    /// depends only on the set of items.
    fn first_violation(&self, items: &[Item]) -> Option<Hit>;

    /// One line per rule of the technology on `layers` that this implementation does not check,
    /// for the note that says so.
    fn unchecked(&self, layers: &[u16]) -> Vec<String>;
}
