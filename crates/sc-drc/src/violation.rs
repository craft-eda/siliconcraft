//! A violation: the rule kind, the layer, the rectangle and the owners.

use craft_api::diag::Code;
use craft_core::geom::Rect;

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
    /// `LEF58_RIGHTWAYONGRIDONLY`.
    RightWayOnGrid,
    /// An obstruction cut that joins the metal of two owners.
    CutJoin,
    /// `LEF58_ENCLOSUREWITHEOL`.
    LineEndEnclosure,
    /// `LEF58_SPACINGTABLE` between two cut layers (`LAYER`).
    CutLayerSpacing,
    /// `SPACING ... ADJACENTCUTS`, classic or `LEF58_SPACING`.
    AdjacentCutSpacing,
    /// A shape without a mask on a layer with several masks.
    NoMask,
    /// A wire of another mask than its track (`CHECKMASK`).
    TrackMask,
    /// A port of a pin that must be joined (`MUSTJOINALLPORTS`) with no connection by routed
    /// metal to the rest of its net.
    OpenPort,
    /// A pin with `VIAINPINONLY` with a planar connection or a via outside it.
    ViaInPin,
}

impl Rule {
    /// Every rule kind, in code order.
    pub const ALL: [Rule; 28] = [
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
        Rule::RightWayOnGrid,
        Rule::CutJoin,
        Rule::LineEndEnclosure,
        Rule::CutLayerSpacing,
        Rule::AdjacentCutSpacing,
        Rule::NoMask,
        Rule::TrackMask,
        Rule::OpenPort,
        Rule::ViaInPin,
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
            Rule::RightWayOnGrid => codes::RIGHT_WAY_ON_GRID,
            Rule::CutJoin => codes::CUT_JOIN,
            Rule::LineEndEnclosure => codes::LINE_END_ENCLOSURE,
            Rule::CutLayerSpacing => codes::CUT_LAYER_SPACING,
            Rule::AdjacentCutSpacing => codes::ADJACENT_CUT_SPACING,
            Rule::NoMask => codes::NO_MASK,
            Rule::TrackMask => codes::TRACK_MASK,
            Rule::OpenPort => codes::OPEN_PORT,
            Rule::ViaInPin => codes::VIA_IN_PIN,
        }
    }

    /// The name a viewer shows: the name of the kind in upper camel case, `MetalSpacing`.
    #[must_use]
    pub fn title(self) -> &'static str {
        match self {
            Rule::Short => "Short",
            Rule::CutShort => "CutShort",
            Rule::MinWidth => "MinWidth",
            Rule::MetalSpacing => "MetalSpacing",
            Rule::EolSpacing => "EolSpacing",
            Rule::CutSpacing => "CutSpacing",
            Rule::Enclosure => "Enclosure",
            Rule::MinArea => "MinArea",
            Rule::MinEnclosedArea => "MinEnclosedArea",
            Rule::MinStep => "MinStep",
            Rule::OffGrid => "OffGrid",
            Rule::NsMetal => "NsMetal",
            Rule::Lef58Eol => "Lef58Eol",
            Rule::EolKeepOut => "EolKeepOut",
            Rule::CornerSpacing => "CornerSpacing",
            Rule::RectOnly => "RectOnly",
            Rule::CutClassSpacing => "CutClassSpacing",
            Rule::CutClassEnclosure => "CutClassEnclosure",
            Rule::MinimumCut => "MinimumCut",
            Rule::RightWayOnGrid => "RightWayOnGrid",
            Rule::CutJoin => "CutJoin",
            Rule::LineEndEnclosure => "LineEndEnclosure",
            Rule::CutLayerSpacing => "CutLayerSpacing",
            Rule::AdjacentCutSpacing => "AdjacentCutSpacing",
            Rule::NoMask => "NoMask",
            Rule::TrackMask => "TrackMask",
            Rule::OpenPort => "OpenPort",
            Rule::ViaInPin => "ViaInPin",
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
            Rule::RightWayOnGrid => "right_way_on_grid",
            Rule::CutJoin => "cut_join",
            Rule::LineEndEnclosure => "line_end_enclosure",
            Rule::CutLayerSpacing => "cut_layer_spacing",
            Rule::AdjacentCutSpacing => "adjacent_cut_spacing",
            Rule::NoMask => "no_mask",
            Rule::TrackMask => "track_mask",
            Rule::OpenPort => "open_port",
            Rule::ViaInPin => "via_in_pin",
        }
    }
}

/// What a check measured and what the rule requires, in whole database units so a violation
/// stays exact and ordered. The required value comes first in each kind, so of two violations
/// that differ only here the larger requirement sorts last.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Measure {
    /// A distance along one axis, in DBU.
    Spacing {
        /// The rule's distance.
        required: i64,
        /// The distance found.
        value: i64,
    },
    /// A distance between corners: the found distance is `hypot(dx, dy)`, in DBU.
    Diagonal {
        /// The rule's distance.
        required: i64,
        /// The distance found along x.
        dx: i64,
        /// The distance found along y.
        dy: i64,
    },
    /// A width, in DBU.
    Width {
        /// The rule's width.
        required: i64,
        /// The width found.
        value: i64,
    },
    /// An area, in DBU squared.
    Area {
        /// The rule's area.
        required: i64,
        /// The area found.
        value: i64,
    },
}

impl Measure {
    /// The spacing between two rectangles `dx` and `dy` apart: along one axis when one of them
    /// is zero, else between corners.
    #[must_use]
    pub fn gap(required: i64, dx: i64, dy: i64) -> Measure {
        if dx == 0 || dy == 0 {
            Measure::Spacing {
                required,
                value: dx.max(dy),
            }
        } else {
            Measure::Diagonal { required, dx, dy }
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
    /// The measured and the required value, for the rules that compare one number with a
    /// limit: metal spacing, end-of-line spacing, edge-to-edge cut spacing, corner spacing,
    /// minimum width, minimum area, minimum enclosed area and line end enclosure. `None` for the
    /// others.
    pub measure: Option<Measure>,
}

/// Sorts `v` and keeps one violation per (layer, rectangle, rule, owners): the one with the
/// largest requirement.
pub fn canonical(v: &mut Vec<Violation>) {
    craft_kernel::sort_by_key(v, |x| *x);
    v.dedup_by(|later, kept| {
        let same = (later.layer, later.rect, later.rule, later.owners)
            == (kept.layer, kept.rect, kept.rule, kept.owners);
        if same {
            *kept = *later;
        }
        same
    });
}
