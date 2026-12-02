//! The rules of the analysis, each with a name, a count-free identity and a mutation.
//!
//! A mutation is one wrong variant of a rule (a wrong constant, a swapped predicate, a dropped
//! side condition) that the analysis takes when it is asked to, so a test can show that the
//! oracle fails on it. A run without a mutation never takes a mutated branch.

macro_rules! fact_rules {
    ($($variant:ident => $name:literal, $what:literal;)*) => {
        /// A rule of the analysis.
        #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub enum FactRule {
            $(
                #[doc = $what]
                $variant,
            )*
        }

        impl FactRule {
            /// Every rule, in declaration order.
            pub const ALL: &'static [FactRule] = &[$(FactRule::$variant),*];

            /// The name that tests use.
            #[must_use]
            pub const fn name(self) -> &'static str {
                match self {
                    $(FactRule::$variant => $name,)*
                }
            }
        }
    };
}

fact_rules! {
    UndefFree => "undef_free", "An `undef` has no facts: it is a free value shared by its readers (mutation: it is read as 0).";
    AddKnown => "add_known", "Known bits of a sum: the carry into each bit (mutation: the carry in is 1).";
    SubKnown => "sub_known", "Known bits of a difference: `a + !b + 1` (mutation: without the 1, so `a + !b`).";
    NegKnown => "neg_known", "Known bits of a negation: `0 - a` (mutation: `!a`).";
    AddRange => "add_range", "Interval of a sum that cannot wrap (mutation: the sum of the low ends is taken as the high end).";
    SubRange => "sub_range", "Interval of a difference (mutation: the high ends are swapped).";
    MulTrailing => "mul_trailing", "A product has the trailing zeros of both factors (mutation: one more).";
    MulRange => "mul_range", "Interval of a product that cannot wrap (mutation: the high end is the sum).";
    DivRange => "div_range", "Interval of `divu` by a divisor that is not 0 (mutation: the high end uses the high divisor).";
    ModRange => "mod_range", "Interval of `modu` by a divisor that is not 0 (mutation: the bound is `b.hi - 2`).";
    AndKnown => "and_known", "Known bits of `and` (mutation: a known one if any operand has it).";
    OrKnown => "or_known", "Known bits of `or` (mutation: a known zero if any operand has it).";
    XorKnown => "xor_known", "Known bits of `xor` (mutation: known when any operand is).";
    NotKnown => "not_known", "Known bits of `not` (mutation: not swapped).";
    ReduceKnown => "reduce_known", "Result of `and_r`, `or_r` and `xor_r` (mutation: `and_r` is 1 when any bit is a known 1).";
    EqKnown => "eq_known", "An `icmp eq` or `ne` of operands that differ in a known bit (mutation: two known zeros count as different).";
    OrderKnown => "order_known", "An order compare decided by the intervals (mutation: the strict bound is not strict).";
    ShlKnown => "shl_known", "Known bits of `shl` (mutation: the fill is a known 1).";
    ShrUKnown => "shru_known", "Known bits of `shru` (mutation: the fill is a known 1).";
    ShrSKnown => "shrs_known", "Known bits of `shrs` (mutation: the fill is a known 0).";
    ShiftRange => "shift_range", "Interval of a shift by a range of amounts (mutation: the amounts swapped).";
    ExtractKnown => "extract_known", "Known bits of an `extract` (mutation: one bit too high).";
    ConcatKnown => "concat_known", "Known bits of a `concat` (mutation: the operands swapped).";
    ReplicateKnown => "replicate_known", "Known bits of a `replicate` (mutation: one copy).";
    ZextKnown => "zext_known", "Known bits of a `zext` (mutation: the added bits are a known 1).";
    SextKnown => "sext_known", "Known bits of a `sext` (mutation: the added bits are a known 0).";
    MuxKnown => "mux_known", "Known bits of a `mux` (mutation: the union of the arms).";
    OnehotFull => "onehot_full", "A `onehot_mux` is a free value unless its select is known one-hot (mutation: the facts of the arms).";
    DemandAdd => "demand_add", "Demanded bits of `add`, `sub`, `neg`, `mul`: the low bits (mutation: one bit fewer).";
    DemandShl => "demand_shl", "Demanded bits of `shl`: the low bits of the value, all of the amount (mutation: no amount).";
    DemandShr => "demand_shr", "Demanded bits of `shru` and `shrs`: the bits from the lowest demanded one (mutation: one bit higher).";
    DemandAnd => "demand_and", "Demanded bits of `and` beside a constant (mutation: the bits that the constant clears).";
    DemandOr => "demand_or", "Demanded bits of `or` beside a constant (mutation: the bits that the constant sets).";
    DemandExtract => "demand_extract", "Demanded bits of an `extract` (mutation: not shifted by the low bit).";
    DemandConcat => "demand_concat", "Demanded bits of a `concat` (mutation: the offsets swapped).";
    DemandExt => "demand_ext", "Demanded bits of `zext` and `sext`, with the sign bit for `sext` (mutation: no sign bit).";
    DemandReplicate => "demand_replicate", "Demanded bits of a `replicate` (mutation: the first copy only).";
    DemandMux => "demand_mux", "Demanded bits of a `mux`: the select when the result is read (mutation: no select).";
    DemandAll => "demand_all", "Operands of compares, reductions and divisions are demanded whole (mutation: none).";
}
