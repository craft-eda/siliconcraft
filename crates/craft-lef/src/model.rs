//! The LEF model. Lengths are microns, as written in the file.

use crate::{LayerRules, NonDefaultRule, PinAntenna};

use crate::{Span, Spanned};

/// The spans of the statements of one block, by keyword (`PITCH`, `SIZE`, ...).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Stmts(Vec<(Box<str>, Span)>);

impl Stmts {
    /// Records a statement.
    pub(crate) fn record(&mut self, kw: &str, span: Span) {
        self.0.push((kw.into(), span));
    }

    /// The span of the last statement with this keyword.
    #[must_use]
    pub fn get(&self, kw: &str) -> Option<Span> {
        self.0
            .iter()
            .rev()
            .find(|(k, _)| &**k == kw)
            .map(|(_, s)| *s)
    }
}

/// A LEF file: the technology part, the cell part, or both.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Lef {
    /// The `VERSION` text.
    pub version: Option<String>,
    /// `UNITS DATABASE MICRONS`.
    pub dbu_per_micron: Option<Spanned<u32>>,
    /// `MANUFACTURINGGRID`, in microns.
    pub manufacturing_grid: Option<Spanned<f64>>,
    /// `BUSBITCHARS`: the two bus bit delimiters, as written. Use [`Lef::bus_bit_chars`] for
    /// the value with the published default.
    pub busbitchars: Option<Spanned<String>>,
    /// `DIVIDERCHAR`: the hierarchy divider, as written. Use [`Lef::divider_char`] for the
    /// value with the published default.
    pub dividerchar: Option<Spanned<String>>,
    /// Placement sites.
    pub sites: Vec<Site>,
    /// Layers, in file order.
    pub layers: Vec<Layer>,
    /// Cell masters.
    pub macros: Vec<Macro>,
    /// Vias, in file order.
    pub vias: Vec<Via>,
    /// Via rules, in file order.
    pub via_rules: Vec<ViaRule>,
    /// Non-default rules, in file order.
    pub non_default_rules: Vec<NonDefault>,
    /// `FIXEDMASK`: no mask shifting; every macro of the database keeps its masks (LEF/DEF
    /// 6.0 p14).
    pub fixed_mask: bool,
    /// The `LAYERMASKSHIFT` statements of the library property `LEF58_LAYERMASKSHIFT`
    /// (`LEF_CDN_LAYERMASKSHIFT`), in file order.
    pub mask_shift: Vec<LayerMaskShift>,
    /// The length of the file in bytes, which bounds what may be made from it.
    pub bytes: u64,
}

/// `LAYERMASKSHIFT layer1 [layer2 ...] [MACROCLASS {RING | BLOCK | PAD | CORE | ENDCAP}...] ;`
/// of the library property: the layers on which a mask may be shifted.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LayerMaskShift {
    /// The layer names.
    pub layers: Vec<String>,
    /// The `MACROCLASS` words; empty for every class.
    pub macro_classes: Vec<String>,
    /// The `PROPERTYDEFINITIONS` statement of the value.
    pub span: Span,
}

/// The `BUSBITCHARS` value when the statement is absent (LEF/DEF 5.7, p15).
pub const DEFAULT_BUSBITCHARS: &str = "[]";

/// The `DIVIDERCHAR` value when the statement is absent (LEF/DEF 5.7, p15).
pub const DEFAULT_DIVIDERCHAR: &str = "/";

impl Lef {
    /// The bus bit delimiters: `BUSBITCHARS`, or `"[]"` when the file has none.
    #[must_use]
    pub fn bus_bit_chars(&self) -> &str {
        self.busbitchars
            .as_ref()
            .map_or(DEFAULT_BUSBITCHARS, |s| s.value.as_str())
    }

    /// The hierarchy divider: `DIVIDERCHAR`, or `"/"` when the file has none.
    #[must_use]
    pub fn divider_char(&self) -> &str {
        self.dividerchar
            .as_ref()
            .map_or(DEFAULT_DIVIDERCHAR, |s| s.value.as_str())
    }
}

/// A placement site.
#[derive(Clone, Debug, PartialEq)]
pub struct Site {
    /// The site name.
    pub name: String,
    /// The `CLASS` words, joined by single spaces.
    pub class: Option<String>,
    /// The `SYMMETRY` words.
    pub symmetry: Vec<String>,
    /// Width and height.
    pub size: (f64, f64),
    /// From the `SITE` keyword to the end of `END <name>`.
    pub span: Span,
    /// The statements of the block, by keyword.
    pub stmts: Stmts,
}

/// A layer.
#[derive(Clone, Debug, PartialEq)]
pub struct Layer {
    /// The layer name.
    pub name: String,
    /// The `TYPE` word, such as `ROUTING` or `CUT`.
    pub kind: String,
    /// `DIRECTION`.
    pub direction: Option<String>,
    /// `PITCH`; a single value is stored as `(v, v)`.
    pub pitch: Option<(f64, f64)>,
    /// `OFFSET`; a single value is stored as `(v, v)`.
    pub offset: Option<(f64, f64)>,
    /// `WIDTH`.
    pub width: Option<f64>,
    /// `RESISTANCE RPERSQ`.
    pub rpersq: Option<f64>,
    /// `CAPACITANCE CPERSQDIST`.
    pub cpersqdist: Option<f64>,
    /// `EDGECAPACITANCE`.
    pub edge_capacitance: Option<f64>,
    /// Plain `RESISTANCE` on a `CUT` layer.
    pub cut_resistance: Option<f64>,
    /// `MASK maskNum`: how many masks the layer uses, at least 2; `None` without the
    /// statement (LEF/DEF 6.0 p108).
    pub masks: Option<u32>,
    /// The routing rules, in microns, with layers by name.
    pub rules: LayerRules,
    /// The oxide model of the last `ANTENNAMODEL` statement, 1 to 32.
    pub antenna_model: Option<u8>,
    /// From the `LAYER` keyword to the end of `END <name>`.
    pub span: Span,
    /// The statements of the block, by keyword.
    pub stmts: Stmts,
}

/// `FOREIGN foreignCellName [pt [orient]]` (LEF/DEF 6.0 p23, Macro): the layout structure of
/// a macro.
#[derive(Clone, Debug, PartialEq)]
pub struct Foreign {
    /// The structure name.
    pub name: String,
    /// The offset of the macro origin (its lower left corner when it is north) from the foreign
    /// origin; `(0, 0)` when absent.
    pub offset: (f64, f64),
    /// The orientation word of the foreign cell when the macro is north; `None` is `N`.
    pub orient: Option<String>,
    /// Where the statement is.
    pub span: Span,
}

/// A cell master.
#[derive(Clone, Debug, PartialEq)]
pub struct Macro {
    /// The macro name.
    pub name: String,
    /// The `CLASS` words, joined by single spaces.
    pub class: Option<String>,
    /// `ORIGIN`; `(0, 0)` when absent.
    pub origin: (f64, f64),
    /// The `FOREIGN` statements in file order.
    pub foreign: Vec<Foreign>,
    /// `SIZE`: width and height.
    pub size: Option<(f64, f64)>,
    /// The `SYMMETRY` words.
    pub symmetry: Vec<String>,
    /// The `SITE` name.
    pub site: Option<String>,
    /// Pins, in file order.
    pub pins: Vec<Pin>,
    /// Obstruction rectangles.
    pub obs: Vec<Shape>,
    /// Obstruction polygons, in file order.
    pub obs_polygons: Vec<PolygonShape>,
    /// `FIXEDMASK`: the macro allows no mask shifting (LEF/DEF 6.0 p23).
    pub fixed_mask: bool,
    /// The layers of the macro property `LEF58_LAYERMASKSHIFT`, as written; each span is that of
    /// the property.
    pub mask_shift: Vec<Spanned<String>>,
    /// The `PROPERTY` statements as (name, value) pairs, in file order. A string value is
    /// stored without its quotes.
    pub properties: Vec<(String, String)>,
    /// From the `MACRO` keyword to the end of `END <name>`.
    pub span: Span,
    /// The statements of the block, by keyword.
    pub stmts: Stmts,
}

/// The name of the macro property that marks an abstract, estimated view. The value is free
/// text: the name of the model and its error bounds.
pub const ABSTRACT_PROPERTY: &str = "sc_abstract";

impl Macro {
    /// The value of the first `PROPERTY` with this name.
    #[must_use]
    pub fn property(&self, name: &str) -> Option<&str> {
        self.properties
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.as_str())
    }

    /// Whether the macro is an abstract, estimated view (the property [`ABSTRACT_PROPERTY`]).
    #[must_use]
    pub fn is_abstract(&self) -> bool {
        self.property(ABSTRACT_PROPERTY).is_some()
    }
}

/// A macro pin.
#[derive(Clone, Debug, PartialEq)]
pub struct Pin {
    /// The pin name.
    pub name: String,
    /// The `DIRECTION` words, joined by single spaces.
    pub direction: Option<String>,
    /// The `USE` word.
    pub use_: Option<String>,
    /// The rectangles of all `PORT` blocks, in file order.
    pub shapes: Vec<Shape>,
    /// The polygons of all `PORT` blocks, in file order.
    pub polygons: Vec<PolygonShape>,
    /// The end of each `PORT` block, in file order.
    pub ports: Vec<PortEnd>,
    /// `LEF58_MUSTJOINALLPORTS` (`LEF_CDN_MUSTJOINALLPORTS`): every port of the pin is
    /// connected on its own by routed metal (LEF/DEF 5.8, November 2024, Must Join All Ports
    /// Rule). The shapes of one port are joined in the cell; two ports are not.
    pub must_join: bool,
    /// `LEF58_VIAINPINONLY` (`LEF_CDN_VIAINPINONLY`): the pin is reached only by a via with a
    /// cut inside its shapes, never by a planar connection (LEF/DEF 5.8, November 2024, Via In
    /// Pin Only Rule).
    pub via_in_pin_only: bool,
    /// The antenna statements of the pin, layers by name.
    pub antenna: PinAntenna,
    /// The oxide model of the last `ANTENNAMODEL` statement of the pin, 1 to 4.
    pub antenna_model: Option<u8>,
    /// From the `PIN` keyword to the end of `END <name>`.
    pub span: Span,
    /// The statements of the block, by keyword.
    pub stmts: Stmts,
}

/// Where a `PORT` ends: the shapes and polygons of the pin read up to its `END`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PortEnd {
    /// The length of [`Pin::shapes`].
    pub shapes: usize,
    /// The length of [`Pin::polygons`].
    pub polygons: usize,
}

/// A rectangle on a layer.
#[derive(Clone, Debug, PartialEq)]
pub struct Shape {
    /// The layer name.
    pub layer: String,
    /// `[x1, y1, x2, y2]` as written.
    pub rect: [f64; 4],
    /// The mask of `RECT MASK maskNum`, as written; `None` when the shape names none
    /// (LEF/DEF 5.8 What's New p10, Macro Layer Geometries Support Masks).
    pub mask: Option<u32>,
    /// The value of the `SPACING` clause of the obstruction `LAYER` of the shape.
    pub spacing: Option<f64>,
    /// The `RECT` statement.
    pub span: Span,
}

/// A polygon on a layer (LEF/DEF 6.0 p49, Macro Port or Obs Layer Geometries).
#[derive(Clone, Debug, PartialEq)]
pub struct PolygonShape {
    /// The layer name.
    pub layer: String,
    /// The points as written, at least three.
    pub points: Vec<(f64, f64)>,
    /// The mask of `POLYGON MASK maskNum`, as written; `None` when the shape names none.
    pub mask: Option<u32>,
    /// The value of the `SPACING` clause of the obstruction `LAYER` of the shape.
    pub spacing: Option<f64>,
    /// The `POLYGON` statement.
    pub span: Span,
}

/// A via (LEF/DEF 6.0 p88, Via).
#[derive(Clone, Debug, PartialEq)]
pub struct Via {
    /// The via name.
    pub name: String,
    /// `DEFAULT` after the name.
    pub default: bool,
    /// `RESISTANCE`: the resistance of the whole via in ohms.
    pub resistance: Option<f64>,
    /// The `LAYER` blocks of a fixed via, in file order.
    pub layers: Vec<ViaLayer>,
    /// The parameters of a generated via (`VIARULE`).
    pub generated: Option<ViaGen>,
    /// From the `VIA` keyword to the end of `END <name>`.
    pub span: Span,
    /// The statements of the block, by keyword.
    pub stmts: Stmts,
}

/// The shapes of a fixed via on one layer.
#[derive(Clone, Debug, PartialEq)]
pub struct ViaLayer {
    /// The layer name.
    pub name: String,
    /// `RECT` shapes, in file order.
    pub rects: Vec<ViaRect>,
    /// `POLYGON` shapes, in file order.
    pub polygons: Vec<ViaPolygon>,
    /// The `LAYER` statement.
    pub span: Span,
}

/// `RECT [MASK maskNum] pt pt` of a fixed via.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ViaRect {
    /// `[x1, y1, x2, y2]` as written.
    pub rect: [f64; 4],
    /// The mask, as written; `None` when the shape names none.
    pub mask: Option<u32>,
}

/// `POLYGON [MASK maskNum] pt pt pt ...` of a fixed via.
#[derive(Clone, Debug, PartialEq)]
pub struct ViaPolygon {
    /// The points as written.
    pub points: Vec<(f64, f64)>,
    /// The mask, as written; `None` when the shape names none.
    pub mask: Option<u32>,
}

/// The parameters of a generated via, as written.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ViaGen {
    /// `VIARULE viaRuleName`.
    pub rule: String,
    /// `CUTSIZE xSize ySize`.
    pub cut_size: Option<(f64, f64)>,
    /// `LAYERS botMetalLayer cutLayer topMetalLayer`.
    pub layers: Option<[String; 3]>,
    /// `CUTSPACING xCutSpacing yCutSpacing`.
    pub cut_spacing: Option<(f64, f64)>,
    /// `ENCLOSURE xBotEnc yBotEnc xTopEnc yTopEnc`.
    pub enclosure: Option<[f64; 4]>,
    /// `ROWCOL numCutRows numCutCols`.
    pub rowcol: Option<(u32, u32)>,
    /// `ORIGIN xOffset yOffset`.
    pub origin: Option<(f64, f64)>,
    /// `OFFSET xBotOffset yBotOffset xTopOffset yTopOffset`.
    pub offset: Option<[f64; 4]>,
    /// `PATTERN cutPattern`.
    pub pattern: Option<String>,
}

/// A via rule (LEF/DEF 6.0 p99, Via Rule; p101, Via Rule Generate).
#[derive(Clone, Debug, PartialEq)]
pub struct ViaRule {
    /// The rule name.
    pub name: String,
    /// `GENERATE`.
    pub generate: bool,
    /// `DEFAULT` after `GENERATE`.
    pub default: bool,
    /// The `LAYER` statements and what follows each, in file order.
    pub layers: Vec<ViaRuleLayer>,
    /// The `VIA` statements of a rule without `GENERATE`: name and span.
    pub vias: Vec<(String, Span)>,
    /// From the `VIARULE` keyword to the end of `END <name>`.
    pub span: Span,
    /// The statements of the block, by keyword.
    pub stmts: Stmts,
}

/// One layer of a via rule.
#[derive(Clone, Debug, PartialEq)]
pub struct ViaRuleLayer {
    /// The layer name.
    pub name: String,
    /// `DIRECTION`.
    pub direction: Option<String>,
    /// `WIDTH minWidth TO maxWidth`.
    pub width: Option<(f64, f64)>,
    /// `ENCLOSURE overhang1 overhang2`.
    pub enclosure: Option<(f64, f64)>,
    /// `RECT pt pt`.
    pub rect: Option<[f64; 4]>,
    /// `SPACING xSpacing BY ySpacing`.
    pub spacing: Option<(f64, f64)>,
    /// `RESISTANCE resistancePerCut` in ohms.
    pub resistance: Option<f64>,
    /// The `LAYER` statement.
    pub span: Span,
}

/// A non-default rule (LEF/DEF 6.0 p76, Nondefault Rule), in microns with layers by name.
#[derive(Clone, Debug, PartialEq)]
pub struct NonDefault {
    /// The rule.
    pub rule: NonDefaultRule,
    /// From the `NONDEFAULTRULE` keyword to the end of `END <name>`.
    pub span: Span,
}
