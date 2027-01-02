//! The x rules and the seeded mutations of them.
//!
//! [`Rules::exact`] is the rule set of IEEE 1364.1-2002 clause 5.5 with the operator semantics
//! of IEEE 1800-2023 (see `blast::logic`): propagation is exact per the rule, never more and
//! never less x. With the feature `mutation-controls`, `Rules::mutated` makes
//! the rule set with one seeded fault, for the mutation control tests that show the checks can
//! fail. The feature is enabled only through dev-dependency edges, never by a normal dependency.

use crate::blast::mul::MulArch;

/// One seeded fault of the x rules.
#[cfg(feature = "mutation-controls")]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mutation {
    /// An `if` on an x condition takes the else branch instead of merging.
    IfOnXTakesElse,
    /// A `case` on an x selector matches no item.
    CaseOnXNoMatch,
    /// A `?:` on an x condition takes the false value instead of merging.
    CondOnXTakesFalse,
    /// A `case` on an x selector merges the default value even when the labels cover every
    /// value of the x bits.
    CaseOnXDefaultAlwaysReachable,
    /// A bitwise and ignores a definite 0 operand: `0 & x` gives x.
    AndIgnoresDefinite0,
    /// A bitwise exclusive or of an x signal with itself gives 0 instead of x: the x is
    /// treated as one variable that cancels on reconvergence.
    ReconvergentXCancels,
    /// A `unique` violation keeps the old value instead of merging.
    UniqueViolationKeepsOld,
    /// The statements after a `break` or `continue` under a condition that may be x run as if
    /// no jump ran, instead of merging under the guard.
    JumpOnXNotTaken,
    /// An arithmetic operator with an x operand gives x only in the low bits.
    ArithXOnlyLowBits,
    /// An ordering of two equal operands gives x.
    RelationalEqualIsX,
    /// A shift by an amount with an x bit shifts by 0.
    ShiftXAmountIsZero,
    /// A dynamic slice with an x index reads at index 0.
    DynSliceXIndexIsZero,
    /// An x on an asynchronous reset is ignored by the stored next value (the visible output
    /// is a conditional; `CondOnXTakesFalse` covers it).
    AsyncResetOnXIgnored,
    /// An unreset gold register starts at 0 instead of a free value.
    UnresetGoldStartsZero,
    /// An unreset gold register starts at x instead of a free value.
    UnresetGoldStartsX,
    /// A clock gate latch is ignored: the form `clk & (en | te)` without a latch is accepted as a
    /// clock gate.
    ClockGateLatchIgnored,
    /// The logical or of a clock and the latch of a gate is taken for the and of them.
    ClockGateTakesOr,
    /// The bits of a clock that passes a concatenation are counted from the wrong end.
    ClockVectorSwapsBits,
    /// The inverse of a clock is taken for the clock itself.
    ClockInverterDropped,
    /// A choice between clocks whose selector is known hands on the clock of the other value.
    ClockSelectInverted,
    /// The closing edge of a gated clock reads the enable of its own step, and not the one that the latch holds.
    HeldEnableOfNow,
    /// A gated clock that is read as data shows the enable that the latch held before the edge, also at the edge.
    GatedLevelReadsHeld,
    /// A gated clock that is read as data shows the enable of now, also between two edges.
    GatedLevelReadsNext,
    /// The enable of a gated clock at the pin of a cell or at an output port is read as 1.
    ClockEnableDropped,
    /// Nothing asks whether two made clocks that share their edges have one value.
    MadeClockValueUnchecked,
    /// Nothing asks whether gold defines a made clock.
    MadeClockMayBeX,
    /// A made clock that reads the level of a port is paired with one that does not.
    MadeClockPortsIgnored,
    /// Made clocks without a pair share their edges with one of the other design.
    MadeClockSharedUnpaired,
    /// The edges of the made clocks come at any time in a graph from reset.
    MadeClockEdgesFree,
    /// The check of a trace knows only the order of the edges that the trace has.
    MadeClockOneOrder,
    /// An x on a register control (reset, enable or gate enable) makes every bit of the stored
    /// next value x instead of the merge, which keeps the bits where the two values agree. The
    /// visible output of an asynchronous reset is a conditional and is not changed.
    ResetXMakesAllX,
    /// The analysis of constant x and z label bits forgets the constants: a select label with an
    /// x bit that no wildcard covers is not refused.
    LabelXzTaintDropped,
    /// The conversion to a two-state value keeps an x bit instead of reading 0.
    TwoStateKeepsX,
    /// The conversion to a two-state value passes the value rail of an x bit on as a defined bit
    /// instead of reading 0.
    TwoStateReadsValueRail,
    /// The x rail of `==` and `!=` counts a difference of the value rails under an x as a defined
    /// mismatch: an x rail reads the value rail of an x bit.
    EqMismatchReadsX,
    /// The value rail of `==` and `!=` leaves the x bits out: it is not the two-valued comparison
    /// of the value rails (a defined result is the same).
    EqValueSkipsX,
    /// An x condition of a conditional, or an x control of a register, gives a defined bit where
    /// the two values it chooses between are defined but differ.
    CondOnXIgnoresArms,
    /// The free input of the undefined part of a dynamic slice ([`crate::blast::fill`]) is also
    /// read inside the value, where the slice is defined.
    FillInsideTheValue,
    /// The free input of a bit of an arithmetic result ([`crate::blast::fill`]) flips the bit also where
    /// the result is defined.
    FillOnDefinedArith,
    /// A fused sum builds a subtracted bit as a complemented bit without the borrow in the
    /// constant row.
    FuseDropsBorrow,
    /// A fused sum places its terms in reverse order (the function is the same, the structure
    /// is not the one synthesis builds).
    FuseReversesTerms,
    /// A fused sum leaves out the first row of each product.
    FuseDropsProductRow,
    /// A fused sum counts the sign bit of a sign extension with a positive weight.
    FuseSignBitPositive,
    /// A fused sum leaves the x of the factors of a product out of its x rail.
    FuseProductXDropped,
    /// A fused sum counts the x of a bit that a constant shift pushes out of the width.
    FuseShiftedOutBitsMakeX,
    /// A fused sum in the two-valued encoding shares one free input among its result bits.
    FuseTwoSharesFree,
    /// A fused sum does not look through wiring that changes nothing.
    FuseNoLookThrough,
    /// A fused sum ignores the signals that the caller reads outside the nodes.
    FuseIgnoresExternal,
    /// A fused sum leaves out the highest bit that is read of a root with unread bits.
    FuseNarrowsTooFar,
    /// The exact extension join takes a tree whose lower bound is below the range.
    FuseJoinLowerIgnored,
    /// The exact extension join emits a constant with the other extension.
    FuseJoinConstOtherExt,
    /// The exact extension join takes a tree whose upper bound is one above the range.
    FuseJoinBoundTooLarge,
    /// The exact extension join reads the constant factor of a product at the width of its own bits, not at the width of the columns.
    FuseJoinConstNarrow,
    /// The exact extension join bounds a product whose factor is a sign extension as if it were a zero extension.
    FuseJoinSextFactor,
    /// A conditional or a select is a copy of its first arm, whatever the others are.
    FoldsAnyArms,
    /// A conversion to a two-state type reads an x bit as 0 (the rule before the don't care rule). Mapping level.
    ConversionReadsZero,
    /// A conversion to a two-state type makes every bit x, also a defined one. Mapping level.
    ConversionMakesX,
    /// A `unique` or `priority` violation of a two-state variable reads 0 instead of x. Mapping level.
    ViolationReadsZero,
    /// A select by an index that may be x reads 0 for a two-state value instead of x. Mapping level.
    XIndexReadsZero,
    /// A two-state automatic local or function result read before any write is x, not 0. Mapping level.
    FreshReadsX,
    /// The default of a two-state variable without an initial value is x, not 0. Mapping level.
    InitFillX,
    /// A two-state array read through an index outside the array is x, not 0. Mapping level.
    ArrayFillX,
    /// A two-state element select by a constant index outside the value or with x bits is x, not 0. Mapping level.
    ElemSelectFillX,
    /// A two-state register starts at x, not 0. Mapping level.
    RegisterStartsX,
    /// An undriven bit of a two-state variable is x, not 0. Mapping level.
    UndrivenFillX,
    /// A two-state variable written on a violation path counts as defined. Mapping level.
    TwoStateDefinedByType,
    /// A function with a two-state selector that may be x does not carry the statements after its case into the arms. Mapping level.
    CarryReadsType,
    /// `<<` of a streaming concatenation keeps the order of its blocks. Mapping level.
    StreamKeepsOrder,
    /// The blocks of `<<` are cut from the left end of the stream, so the rightmost block holds the bits that remain. Mapping level.
    StreamCutsFromLeft,
    /// A target wider than the stream takes the zeros on the left of the stream. Mapping level.
    StreamFillsLeft,
    /// The elements of an array of interfaces are matched with those of the port, or with the instances of an array, from the right. Mapping level.
    IfaceArrayFromRight,
    /// A two-state variable carries the missing drive of an undriven net that is converted to it. Mapping level.
    ConversionKeepsDrive,
    /// The reset test of a clocked block and the edge of its event list agree when they name the same variable, whatever member of it. Mapping level.
    EdgeIgnoresMember,
    /// `$bits` of an array gives the bits of one element. Mapping level.
    BitsOfOneElement,
    /// The operators of a chain of binary operators are applied in reverse order. Mapping level.
    ChainAppliedInReverse,
    /// The argument of `$bits` and the array query functions is a read of its value. Mapping level.
    TypeQueryReadsValue,
    /// A variable that a constant drives reads 0 in the reset branch of a clocked block. Mapping level.
    ResetReadsUndriven,
    /// An input of the top is a constant for a reset value that follows it. Mapping level.
    ResetFollowsInput,
    /// A reset value that follows an input port is a constant when the first instance of the module connects one. Mapping level.
    ResetReadsOneInstance,
    /// An item of a `case` covers a value of the selector although a constant bit of the extended selector differs from it. Mapping level.
    CoverIgnoresExtension,
    /// An x or z bit of a select of a parameter is a 0 in a pattern, not a wildcard. Mapping level.
    ParameterXReadsZero,
    /// A call that is a statement leaves the variables of the module as they were. Mapping level.
    CallDropsWrites,
    /// Continuous assignments of two constants to the same bits are one driver, also when the constants differ. Mapping level.
    MergesAnyConstant,
    /// The update of the later of two `always` blocks on one clock edge comes last, so a bit that both
    /// write has its value. Mapping level.
    LastBlockWins,
    /// A choice whose arms are one constant with an x is that constant also where it reaches a label.
    FoldIgnoresLabelX,
    /// The loop check and the plan of the copies leave the control of a choice out, also where its arms
    /// differ.
    LoopIgnoresControl,
}

/// The rule set the blasters apply.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Rules {
    #[cfg(feature = "mutation-controls")]
    mutation: Option<Mutation>,
    /// The architecture of `*`: a structure, never a function (`blast::mul`).
    mul: MulArch,
    /// Whether a sum of several terms, or a sum with a product, is one counter tree and one
    /// final adder, as synthesis lowers it (`blast::fuse`): a structure, never a function.
    fuse_sums: bool,
    /// Whether what nothing reads is left out of sums and products, and known results are folded
    /// ([`Rules::with_read_bits_only`]).
    read_bits_only: bool,
    /// Whether `?:` over an unpacked aggregate with an x condition merges bit by bit, as over any
    /// other value ([`Rules::with_plain_aggregates`]).
    plain_aggregates: bool,
}

impl Rules {
    /// The exact rules.
    #[must_use]
    pub fn exact() -> Rules {
        Rules {
            #[cfg(feature = "mutation-controls")]
            mutation: None,
            mul: MulArch::default(),
            fuse_sums: true,
            read_bits_only: true,
            plain_aggregates: false,
        }
    }

    /// The same rules with `*` built in `arch`. The function of the model does not change.
    #[must_use]
    pub fn with_mul(mut self, arch: MulArch) -> Rules {
        self.mul = arch;
        self
    }

    /// The architecture of `*`.
    #[must_use]
    pub fn mul(&self) -> MulArch {
        self.mul
    }

    /// The same rules with fused sums on (`true`, the default) or off: every `+`, `-` and unary
    /// `-` is then its own adder. The function of the model does not change.
    #[must_use]
    pub fn with_fuse_sums(mut self, on: bool) -> Rules {
        self.fuse_sums = on;
        self
    }

    /// Whether sums are fused into counter trees (`blast::fuse`).
    #[must_use]
    pub fn fuse_sums(&self) -> bool {
        self.fuse_sums
    }

    /// The same rules with `on` (`true` is the default) for what the design reads: sums and products have
    /// the bits that are read (`blast::fuse`), a choice of one signal is a copy of it and wiring of known
    /// bits is a constant with a fill of its own for each x (`seq::fold_known`). The Word IR has them so.
    /// A netlist has the sums that synthesis built from the source, in full width. A structure, and
    /// never less for the values of the undefined bits.
    #[must_use]
    pub fn with_read_bits_only(mut self, on: bool) -> Rules {
        self.read_bits_only = on;
        self
    }

    /// Whether only the bits that are read are built.
    #[must_use]
    pub fn read_bits_only(&self) -> bool {
        self.read_bits_only
    }

    /// The same rules with `on` for the merge of unpacked aggregates. The rule of IEEE 1800-2023
    /// 11.4.11 lets an x match an x, so more x in the operands can make a result bit defined. The
    /// check of one cone at a time needs that this never happens. The plain merge has a defined bit,
    /// with the same value, wherever the rule of the aggregates has one, so what is proved with it
    /// holds under the rule. Read by the RTL mapping.
    #[must_use]
    pub fn with_plain_aggregates(mut self, on: bool) -> Rules {
        self.plain_aggregates = on;
        self
    }

    /// Whether `?:` over an unpacked aggregate is the plain merge.
    #[must_use]
    pub fn plain_aggregates(&self) -> bool {
        self.plain_aggregates
    }

    /// The exact rules with one seeded fault.
    #[cfg(feature = "mutation-controls")]
    #[must_use]
    pub fn mutated(mutation: Mutation) -> Rules {
        Rules {
            mutation: Some(mutation),
            mul: MulArch::default(),
            fuse_sums: true,
            read_bits_only: true,
            plain_aggregates: false,
        }
    }

    /// The seeded fault, if any.
    #[cfg(feature = "mutation-controls")]
    #[must_use]
    pub fn mutation(&self) -> Option<Mutation> {
        self.mutation
    }
}
