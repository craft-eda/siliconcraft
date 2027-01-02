//! A guessed relation between register bits of the two designs (untrusted).

use craft_model_aig::Lit;

/// The relation. The literals are positive.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub enum Candidate {
    /// The two literals always have the same value.
    Equal(Lit, Lit),
    /// The two literals always have opposite values.
    Inverse(Lit, Lit),
    /// The literal always has this value.
    Const(Lit, bool),
}
