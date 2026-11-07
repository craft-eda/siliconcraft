//! A violation: the rule kind, the layer, the rectangle and the owners.

use sc_api::diag::Code;
use sc_core::geom::Rect;

use crate::codes;
use crate::shape::Owner;

/// The kind of rule a violation breaks; one diagnostic code each.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Rule {
    /// Metal of two owners overlaps or touches.
    Short,
    /// Cuts of two owners overlap or touch.
    CutShort,
    /// Minimum width.
    MinWidth,
    /// Metal spacing.
    MetalSpacing,
    /// End-of-line spacing.
    EolSpacing,
    /// Cut spacing.
    CutSpacing,
    /// Via enclosure.
    Enclosure,
    /// Minimum area.
    MinArea,
    /// Minimum enclosed area.
    MinEnclosedArea,
    /// Minimum step.
    MinStep,
    /// Off the manufacturing grid.
    OffGrid,
    /// Non-sufficient metal overlap.
    NsMetal,
    /// `LEF58_SPACING` end-of-line spacing.
    Lef58Eol,
    /// `LEF58_EOLKEEPOUT`.
    EolKeepOut,
    /// `LEF58_CORNERSPACING`.
    CornerSpacing,
    /// `LEF58_RECTONLY`.
    RectOnly,
    /// `LEF58_SPACINGTABLE` of cut classes.
    CutClassSpacing,
    /// `LEF58_ENCLOSURE` of a cut class.
    CutClassEnclosure,
    /// `MINIMUMCUT`.
    MinimumCut,
}

impl Rule {
    /// Every rule kind, in code order.
    pub const ALL: [Rule; 19] = [
        Rule::Short,
        Rule::CutShort,
        Rule::MinWidth,
        Rule::MetalSpacing,
        Rule::EolSpacing,
        Rule::CutSpacing,
        Rule::Enclosure,
        Rule::MinArea,
        Rule::MinEnclosedArea,
        Rule::MinStep,
        Rule::OffGrid,
        Rule::NsMetal,
        Rule::Lef58Eol,
        Rule::EolKeepOut,
        Rule::CornerSpacing,
        Rule::RectOnly,
        Rule::CutClassSpacing,
        Rule::CutClassEnclosure,
        Rule::MinimumCut,
    ];

    /// The diagnostic code.
    #[must_use]
    pub fn code(self) -> Code {
        match self {
            Rule::Short => codes::SHORT,
            Rule::CutShort => codes::CUT_SHORT,
            Rule::MinWidth => codes::MIN_WIDTH,
            Rule::MetalSpacing => codes::METAL_SPACING,
            Rule::EolSpacing => codes::EOL_SPACING,
            Rule::CutSpacing => codes::CUT_SPACING,
            Rule::Enclosure => codes::ENCLOSURE,
            Rule::MinArea => codes::MIN_AREA,
            Rule::MinEnclosedArea => codes::MIN_ENCLOSED_AREA,
            Rule::MinStep => codes::MIN_STEP,
            Rule::OffGrid => codes::OFF_GRID,
            Rule::NsMetal => codes::NS_METAL,
            Rule::Lef58Eol => codes::LEF58_EOL,
            Rule::EolKeepOut => codes::EOL_KEEPOUT,
            Rule::CornerSpacing => codes::CORNER_SPACING,
            Rule::RectOnly => codes::RECT_ONLY,
            Rule::CutClassSpacing => codes::CUT_CLASS_SPACING,
            Rule::CutClassEnclosure => codes::CUT_CLASS_ENCLOSURE,
            Rule::MinimumCut => codes::MINIMUM_CUT,
        }
    }

    /// A short name.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Rule::Short => "short",
            Rule::CutShort => "cut_short",
            Rule::MinWidth => "min_width",
            Rule::MetalSpacing => "metal_spacing",
            Rule::EolSpacing => "eol_spacing",
            Rule::CutSpacing => "cut_spacing",
            Rule::Enclosure => "enclosure",
            Rule::MinArea => "min_area",
            Rule::MinEnclosedArea => "min_enclosed_area",
            Rule::MinStep => "min_step",
            Rule::OffGrid => "off_grid",
            Rule::NsMetal => "ns_metal",
            Rule::Lef58Eol => "lef58_eol",
            Rule::EolKeepOut => "eol_keepout",
            Rule::CornerSpacing => "corner_spacing",
            Rule::RectOnly => "rect_only",
            Rule::CutClassSpacing => "cut_class_spacing",
            Rule::CutClassEnclosure => "cut_class_enclosure",
            Rule::MinimumCut => "minimum_cut",
        }
    }
}

/// One violation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Violation {
    /// The layer, an index into the library layers.
    pub layer: u16,
    /// The rectangle.
    pub rect: Rect,
    /// The rule kind.
    pub rule: Rule,
    /// The owners: one for a shape rule, two (in order) for a pair rule.
    pub owners: [Option<Owner>; 2],
}

/// Sorts `v` and drops repeats of one (rule, layer, rectangle, owners).
pub fn canonical(v: &mut Vec<Violation>) {
    sc_kernel::sort_by_key(v, |x| *x);
    v.dedup();
}
