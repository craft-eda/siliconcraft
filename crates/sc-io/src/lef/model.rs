//! The LEF model. Lengths are microns, as written in the file.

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
    /// From the `LAYER` keyword to the end of `END <name>`.
    pub span: Span,
    /// The statements of the block, by keyword.
    pub stmts: Stmts,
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
    /// From the `PIN` keyword to the end of `END <name>`.
    pub span: Span,
    /// The statements of the block, by keyword.
    pub stmts: Stmts,
}

/// A rectangle on a layer.
#[derive(Clone, Debug, PartialEq)]
pub struct Shape {
    /// The layer name.
    pub layer: String,
    /// `[x1, y1, x2, y2]` as written.
    pub rect: [f64; 4],
    /// The `RECT` statement.
    pub span: Span,
}
