//! The Bookshelf model: what the readers return. Lengths are in Bookshelf units as finite
//! `f64`; names are as written.

use craft_format::{Span, Spanned};

/// How a node is placed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NodeKind {
    /// A movable cell.
    Movable,
    /// A fixed terminal (`terminal`).
    Terminal,
    /// A fixed terminal that does not block placement (`terminal_NI`).
    TerminalNi,
}

/// One line of a `.nodes` file.
#[derive(Clone, Debug, PartialEq)]
pub struct Node {
    /// The node name.
    pub name: Spanned<String>,
    /// Width and height.
    pub size: (f64, f64),
    /// Movable or terminal.
    pub kind: NodeKind,
}

/// The direction of a pin.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PinDir {
    /// `I`.
    In,
    /// `O`.
    Out,
    /// `B`.
    Both,
}

/// One pin line of a net.
#[derive(Clone, Debug, PartialEq)]
pub struct NetPin {
    /// The node that owns the pin.
    pub node: Spanned<String>,
    /// The pin direction.
    pub dir: PinDir,
    /// The offset from the node centre, if the line gives one.
    pub offset: Option<(f64, f64)>,
}

/// A net and its pins, in file order.
#[derive(Clone, Debug, PartialEq)]
pub struct Net {
    /// The net name.
    pub name: Spanned<String>,
    /// The pins.
    pub pins: Vec<NetPin>,
}

/// The fixed state of a node in a `.pl` file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fixed {
    /// Not fixed.
    No,
    /// `/FIXED`.
    Fixed,
    /// `/FIXED_NI`.
    FixedNi,
}

/// An orientation of a `.pl` line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BsOrient {
    /// `N`.
    N,
    /// `S`.
    S,
    /// `E`.
    E,
    /// `W`.
    W,
    /// `FN`.
    FN,
    /// `FS`.
    FS,
    /// `FE`.
    FE,
    /// `FW`.
    FW,
}

/// One line of a `.pl` file: where a node sits.
#[derive(Clone, Debug, PartialEq)]
pub struct Place {
    /// The node name.
    pub node: Spanned<String>,
    /// The lower left corner.
    pub at: (f64, f64),
    /// The orientation.
    pub orient: BsOrient,
    /// The fixed state.
    pub fixed: Fixed,
}

/// One `CoreRow` of a `.scl` file.
#[derive(Clone, Debug, PartialEq)]
pub struct SclRow {
    /// `Coordinate`: the y of the row.
    pub y: f64,
    /// `Height`.
    pub height: f64,
    /// `Sitewidth`.
    pub site_width: f64,
    /// `Sitespacing`.
    pub site_spacing: f64,
    /// `SubrowOrigin`: the x of the first site.
    pub x: f64,
    /// `NumSites`.
    pub sites: u32,
    /// The `CoreRow` through `End` lines.
    pub span: Span,
}

/// The kind of a file in an `.aux` file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileKind {
    /// `.nodes`.
    Nodes,
    /// `.nets`.
    Nets,
    /// `.wts`.
    Wts,
    /// `.pl`.
    Pl,
    /// `.scl`.
    Scl,
    /// `.shapes`.
    Shapes,
    /// `.route`.
    Route,
}

/// An `.aux` file: the files of a design.
#[derive(Clone, Debug, PartialEq)]
pub struct Aux {
    /// The files by kind, in file order.
    pub files: Vec<(FileKind, Spanned<String>)>,
}

/// A whole design read from the files.
#[derive(Clone, Debug, PartialEq)]
pub struct Bookshelf {
    /// The nodes.
    pub nodes: Vec<Node>,
    /// The nets.
    pub nets: Vec<Net>,
    /// The positions.
    pub places: Vec<Place>,
    /// The rows.
    pub rows: Vec<SclRow>,
}
