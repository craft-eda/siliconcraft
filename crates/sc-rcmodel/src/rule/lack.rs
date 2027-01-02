//! Why there is no number, and what stands behind one.

use std::fmt;

/// Why the file gives no number for a question.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Kind {
    /// The file has nothing for it.
    Absent,
    /// A drawn size beyond the limit of its layer, or nothing left of the metal or of a gap.
    Size,
    /// Outside what was solved.
    Range,
    /// Points without a result.
    Unsolved,
}

impl Kind {
    /// The word on the page of the rule.
    #[must_use]
    pub fn word(self) -> &'static str {
        match self {
            Self::Absent => "absent",
            Self::Size => "size",
            Self::Range => "range",
            Self::Unsolved => "unsolved",
        }
    }
}

/// A number that the file does not give.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Lack {
    /// The kind.
    pub kind: Kind,
    /// Why, without numbers.
    pub why: &'static str,
}

impl fmt::Display for Lack {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.kind.word(), self.why)
    }
}

impl std::error::Error for Lack {}

pub(crate) const fn absent(why: &'static str) -> Lack {
    let kind = Kind::Absent;
    Lack { kind, why }
}

pub(crate) const fn size(why: &'static str) -> Lack {
    let kind = Kind::Size;
    Lack { kind, why }
}

pub(crate) const fn range(why: &'static str) -> Lack {
    let kind = Kind::Range;
    Lack { kind, why }
}

pub(crate) const fn unsolved(why: &'static str) -> Lack {
    let kind = Kind::Unsolved;
    Lack { kind, why }
}

/// The numbers of a file can be so far apart that a sum or a ratio of them is no number any more.
const NO_NUMBER: Lack = range("the numbers of the file are too far apart for an answer");

/// A number that is none, or has no end, is no answer. Each answer comes through here, and what is held to a limit before it
/// does: a limit would make a number of it.
pub(crate) fn number(x: f64) -> Result<f64, Lack> {
    if x.is_finite() { Ok(x) } else { Err(NO_NUMBER) }
}

/// The same for all of them.
pub(crate) fn numbers<'a>(all: impl IntoIterator<Item = &'a f64>) -> Result<(), Lack> {
    if all.into_iter().all(|x| x.is_finite()) {
        Ok(())
    } else {
        Err(NO_NUMBER)
    }
}

/// A number that is no less than a limit. One that is none stays so, where `max` would make the limit of it, and with that a
/// quiet 0 of what is lost.
pub(crate) fn at_least(x: f64, limit: f64) -> f64 {
    if x > limit || x.is_nan() { x } else { limit }
}

/// The same for no more than a limit.
pub(crate) fn at_most(x: f64, limit: f64) -> f64 {
    if x < limit || x.is_nan() { x } else { limit }
}

/// What stands behind a number.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Word {
    /// A size is beyond the solved ones, and the nearest one or the line counts.
    Beyond,
    /// Crossing wires were smaller than drawn ones and were scaled.
    Scaled,
    /// Something else stands in for what the file does not have.
    Replaced,
    /// The wire is wider than the rules allow.
    Wide,
    /// The capacitance is for the nominal thickness.
    Nominal,
}

/// What a mark is about.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Where {
    /// The side below.
    Below,
    /// The side above.
    Above,
    /// The wire.
    Wire,
    /// Its ends.
    Ends,
}

impl Word {
    const ALL: [Self; 5] = [
        Self::Beyond,
        Self::Scaled,
        Self::Replaced,
        Self::Wide,
        Self::Nominal,
    ];

    /// The word on the page of the rule.
    #[must_use]
    pub fn word(self) -> &'static str {
        match self {
            Self::Beyond => "beyond",
            Self::Scaled => "scaled",
            Self::Replaced => "replaced",
            Self::Wide => "wide",
            Self::Nominal => "nominal",
        }
    }
}

impl Where {
    const ALL: [Self; 4] = [Self::Below, Self::Above, Self::Wire, Self::Ends];

    /// The word on the page of the rule.
    #[must_use]
    pub fn word(self) -> &'static str {
        match self {
            Self::Below => "below",
            Self::Above => "above",
            Self::Wire => "wire",
            Self::Ends => "ends",
        }
    }
}

/// A set of marks.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Marks(u32);

impl Marks {
    fn bit(word: Word, place: Where) -> u32 {
        1 << (word as u32 * 4 + place as u32)
    }

    pub(crate) fn add(&mut self, word: Word, place: Where) {
        self.0 |= Self::bit(word, place);
    }

    /// Adds all of another set.
    pub fn extend(&mut self, other: Self) {
        self.0 |= other.0;
    }

    /// Whether there is none.
    #[must_use]
    pub fn is_empty(self) -> bool {
        self.0 == 0
    }

    /// Whether this one is there.
    #[must_use]
    pub fn has(self, word: Word, place: Where) -> bool {
        self.0 & Self::bit(word, place) != 0
    }

    /// All marks, in a fixed order.
    pub fn iter(self) -> impl Iterator<Item = (Word, Where)> {
        let all = Word::ALL.into_iter();
        let all = all.flat_map(|w| Where::ALL.map(|p| (w, p)));
        all.filter(move |(w, p)| self.has(*w, *p))
    }
}
