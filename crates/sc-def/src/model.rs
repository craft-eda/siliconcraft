//! The DEF model. Coordinates are in DEF database units, as written in the file; the loader
//! scales them. Names are unescaped. The model uses format-local types only,
//! apart from the masks.

use craft_core::mask::{Mask, ViaMask};

use crate::Version;
pub use crate::components::{Component, Components};
use crate::{Span, Spanned};

/// The `DIVIDERCHAR` when the statement is absent (LEF/DEF 5.8 p535).
pub const DEFAULT_DIVIDERCHAR: char = '/';

/// The `BUSBITCHARS` when the statement is absent (LEF/DEF 5.8 p535).
pub const DEFAULT_BUSBITCHARS: (char, char) = ('[', ']');

/// A point in DEF database units.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Pt {
    /// X coordinate.
    pub x: i32,
    /// Y coordinate.
    pub y: i32,
}

/// An orientation (LEF/DEF 5.8 p551).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DefOrient {
    /// `N`.
    N,
    /// `S`.
    S,
    /// `E`.
    E,
    /// `W`.
    W,
    /// `FN`.
    Fn,
    /// `FS`.
    Fs,
    /// `FE`.
    Fe,
    /// `FW`.
    Fw,
}

/// A pin direction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DefDir {
    /// `INPUT`.
    Input,
    /// `OUTPUT`.
    Output,
    /// `INOUT`.
    Inout,
    /// `FEEDTHRU`.
    Feedthru,
}

/// The direction of a `TRACKS` statement: `X` makes vertical lines, `Y` horizontal lines.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DefTrackDir {
    /// `X`.
    X,
    /// `Y`.
    Y,
}

/// The kind of a blockage.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DefBlockageKind {
    /// A blockage on a layer (`- LAYER`).
    Layer,
    /// A hard placement blockage (`- PLACEMENT`).
    Placement,
    /// A placement blockage that only the initial placement respects (`+ SOFT`).
    Soft,
    /// A placement blockage that allows some density (`+ PARTIAL`).
    Partial,
}

/// The kind of a region.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DefRegionKind {
    /// `TYPE FENCE`: exclusive to its instances.
    Fence,
    /// `TYPE GUIDE`: a preference for its instances.
    Guide,
    /// No `TYPE`: the published default (LEF/DEF 5.8 p604), where the assigned instances are
    /// placed inside the region and other cells may be inside too.
    Untyped,
}

/// A name with an optional bus bit: `a[3]` is name `a`, bit 3.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NameBit {
    /// The unescaped name without the bit suffix.
    pub name: String,
    /// The bus bit, if the name ends in an unescaped bus bit suffix.
    pub bit: Option<i32>,
}

/// A placement status with its location.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Placement {
    /// `UNPLACED`, or no status.
    Unplaced,
    /// `PLACED`.
    Placed(Pt, DefOrient),
    /// `FIXED`.
    Fixed(Pt, DefOrient),
    /// `COVER`.
    Cover(Pt, DefOrient),
}

/// The use of a net or pin (`USE`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NetUse {
    /// `SIGNAL`.
    Signal,
    /// `CLOCK`.
    Clock,
    /// `GROUND`.
    Ground,
    /// `POWER`.
    Power,
    /// `ANALOG`, `RESET`, `SCAN` or `TIEOFF`, as written.
    Other(String),
}

/// A `ROW` statement.
#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    /// The row name.
    pub name: Spanned<String>,
    /// The LEF site.
    pub site: Spanned<String>,
    /// The location of the first site.
    pub origin: Pt,
    /// The orientation of the sites.
    pub orient: DefOrient,
    /// `DO numX`; 1 when the row has no `DO` (LEF/DEF 5.8 p605).
    pub do_x: u32,
    /// `BY numY`; 1 when the row has no `DO` (LEF/DEF 5.8 p605).
    pub do_y: u32,
    /// `STEP`, if given.
    pub step: Option<Pt>,
}

/// A `TRACKS` statement.
#[derive(Clone, Debug, PartialEq)]
pub struct Tracks {
    /// `X` or `Y`.
    pub dir: DefTrackDir,
    /// The coordinate of the first track.
    pub start: i32,
    /// `DO numTracks`.
    pub count: u32,
    /// `STEP space`.
    pub step: i32,
    /// `MASK maskNum` of the first track, as written: the loader checks it against the layers.
    pub mask: Option<Spanned<u32>>,
    /// `SAMEMASK`, which follows `MASK maskNum`.
    pub same_mask: bool,
    /// `LAYER`, the layers that use the tracks.
    pub layers: Vec<Spanned<String>>,
}

/// A pin in `PINS`.
#[derive(Clone, Debug, PartialEq)]
pub struct Pin {
    /// The pin name.
    pub name: Spanned<NameBit>,
    /// The net it connects to.
    pub net: Spanned<NameBit>,
    /// `DIRECTION`.
    pub dir: Option<DefDir>,
    /// `USE`.
    pub use_: Option<NetUse>,
    /// `+ SPECIAL`.
    pub special: bool,
    /// The ports, in file order. The shapes and status written before the first `+ PORT`, or
    /// in a pin without `+ PORT`, are the first port. A pin without shapes and status has none.
    pub ports: Vec<PinPort>,
}

/// One port of a pin in `PINS` (LEF/DEF 6.0 pp. 585 and 586): its shapes and its status.
#[derive(Clone, Debug, PartialEq)]
pub struct PinPort {
    /// The `LAYER` shapes in file order: layer and the two corners, relative to the placement
    /// point of the port. A DEF 6.0 port writes absolute shapes and no point; the reader places
    /// such a port at the lower left corner of the bounding box of its shapes with orientation
    /// `N` and makes the shapes relative.
    pub shapes: Vec<(Spanned<String>, Pt, Pt)>,
    /// `PLACED`, `FIXED` or `COVER`.
    pub place: Placement,
    /// The `+ PORT` keyword, or the first clause of an implicit first port.
    pub span: Span,
}

/// The component of a connection of a net.
#[derive(Clone, Debug, PartialEq)]
pub enum CompName {
    /// The first component of the name in [`Def::components`], by its number: a large
    /// netlist names each component in several connections.
    Declared(u32),
    /// A name that `COMPONENTS` does not declare when the connection is read.
    Other(Name),
}

/// A connection of a net.
#[derive(Clone, Debug, PartialEq)]
pub enum NetConn {
    /// `( comp pin )`.
    Comp {
        /// The component.
        comp: Spanned<CompName>,
        /// The pin name of the component's master. Equal names share one text: a large netlist
        /// names the same few pins many million times.
        pin: Spanned<Name>,
    },
    /// `( PIN pin )`.
    Pin(Spanned<NameBit>),
}

/// A net in `NETS`.
#[derive(Clone, Debug, PartialEq)]
pub struct Net {
    /// The net name.
    pub name: Spanned<NameBit>,
    /// The connections, in file order: a range of [`Def::conns`].
    pub conns: std::ops::Range<usize>,
    /// `USE`.
    pub use_: Option<NetUse>,
    /// True when `SPECIALNETS` also declares a net with this name and bit.
    pub special: bool,
    /// The regular wiring, in file order.
    pub wiring: crate::Wires,
    /// `NONDEFAULTRULE`: the name of the non-default rule of the net.
    pub ndr: Option<Spanned<String>>,
}

/// A rule of the `NONDEFAULTRULES` section: the wire width per layer.
#[derive(Clone, Debug, PartialEq)]
pub struct NonDefaultRule {
    /// The rule name.
    pub name: Spanned<String>,
    /// The `LAYER name WIDTH width` statements, in file order.
    pub layers: Vec<(Spanned<String>, i32)>,
}

/// A net of `SPECIALNETS` that has wiring.
#[derive(Clone, Debug, PartialEq)]
pub struct SpecialNet {
    /// The net name.
    pub name: Spanned<NameBit>,
    /// The special wiring, in file order.
    pub wiring: crate::Wires,
}

/// The supply connections of a net of `SPECIALNETS`: the pin names of its `( * pin )`
/// connections, which connect every pin of that name, and its `USE`.
#[derive(Clone, Debug, PartialEq)]
pub struct SpecialSupply {
    /// The net name.
    pub name: Spanned<NameBit>,
    /// The `USE` of the net.
    pub use_: Option<NetUse>,
    /// The pin names of the `( * pin )` connections, in file order.
    pub pins: Vec<Spanned<String>>,
}

/// The status of wiring: `ROUTED`, `FIXED`, `COVER` or the 5.8 `NOSHIELD`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WireStatus {
    /// `ROUTED`.
    Routed,
    /// `FIXED`.
    Fixed,
    /// `COVER`.
    Cover,
    /// `NOSHIELD` (regular wiring, DEF 5.8).
    NoShield,
}

/// The name of a layer, a via or a rule in the wiring. Equal names share one text: the wiring of
/// a large file repeats a few names many million times.
pub type Name = std::sync::Arc<str>;

/// One wiring statement: a path of routing points on a layer, or a special `RECT` or `VIA`.
#[derive(Clone, Debug, PartialEq)]
pub enum Wire {
    /// `layerName [routeWidth] routingPoints`: a path that the loader walks.
    Path {
        /// The status.
        status: WireStatus,
        /// The layer the path starts on.
        layer: Spanned<Name>,
        /// The `routeWidth` of special wiring; `None` for regular wiring.
        width: Option<i32>,
        /// The special wiring `SHAPE` keyword.
        shape: Option<&'static str>,
        /// The points, vias, rectangles and virtual points, in order.
        items: PathItems,
    },
    /// `+ RECT layerName pt pt` of special wiring.
    Rect {
        /// The status.
        status: WireStatus,
        /// The layer.
        layer: Spanned<Name>,
        /// The two corners as written.
        corners: (Pt, Pt),
        /// The `SHAPE` keyword.
        shape: Option<&'static str>,
        /// `MASK maskNum`.
        mask: Mask,
    },
    /// `+ VIA viaName [orient] pt ...` of special wiring.
    Vias {
        /// The status.
        status: WireStatus,
        /// The via name.
        name: Spanned<Name>,
        /// The orientation; `None` for the default `N`.
        orient: Option<DefOrient>,
        /// The points.
        at: Vec<Pt>,
        /// The `SHAPE` keyword.
        shape: Option<&'static str>,
        /// `MASK viaMaskNum`.
        mask: ViaMask,
    },
}

/// An item of a path.
#[derive(Clone, Debug, PartialEq)]
pub enum WireItem {
    /// `( x y [extValue] )` with `*` resolved.
    Point {
        /// The point.
        at: Pt,
        /// The extension.
        ext: Option<i32>,
        /// `MASK maskNum` before the point: the mask of the next wire.
        mask: Mask,
        /// The text of the point.
        span: Span,
    },
    /// `WIDTH width` of regular wiring: the width of the next wire.
    Width(i32),
    /// `TAPER` (`None`: the default rule) or `TAPERRULE name` of regular wiring: the rule of the
    /// wires of this path.
    Taper(Option<Spanned<Name>>),
    /// A via at the last point: name, orientation and a `DO numX BY numY STEP x y` array.
    Via {
        /// The via name.
        name: Spanned<Name>,
        /// The orientation; `None` for the default `N`.
        orient: Option<DefOrient>,
        /// `DO numX BY numY STEP stepX stepY`; boxed, since few vias have one and every item
        /// of a path is as large as its largest kind.
        array: Option<Box<(u32, u32, i32, i32)>>,
        /// `MASK viaMaskNum` before the via.
        mask: ViaMask,
    },
    /// `[MASK maskNum] RECT ( dx1 dy1 dx2 dy2 )`: a rectangle relative to the last point.
    Rect(Pt, Pt, Mask, Span),
    /// `VIRTUAL ( x y )` with `*` resolved.
    Virtual(Pt, Span),
}

/// The items of a path, in order. Nearly every path of a large file has one or two items, so up
/// to two are kept in the path itself: many million paths make no allocation each, and the
/// memory of the wiring goes back in one piece when it is dropped.
#[derive(Clone, Debug)]
pub struct PathItems(Items);

#[derive(Clone, Debug)]
enum Items {
    /// Up to two items: the number used, then the items (a slot past the number holds
    /// [`FILLER`]).
    Inline(u8, [WireItem; 2]),
    /// More than two.
    Heap(Vec<WireItem>),
}

/// What an unused inline slot of [`PathItems`] holds.
const FILLER: WireItem = WireItem::Width(0);

impl PathItems {
    /// No items.
    #[must_use]
    pub const fn new() -> Self {
        Self(Items::Inline(0, [FILLER, FILLER]))
    }

    /// Adds an item at the end.
    pub fn push(&mut self, item: WireItem) {
        match &mut self.0 {
            Items::Inline(n @ (0 | 1), slots) => {
                slots[usize::from(*n)] = item;
                *n += 1;
            }
            Items::Inline(_, slots) => {
                let [a, b] = std::mem::replace(slots, [FILLER, FILLER]);
                self.0 = Items::Heap(vec![a, b, item]);
            }
            Items::Heap(v) => v.push(item),
        }
    }

    /// The items.
    #[must_use]
    pub fn as_slice(&self) -> &[WireItem] {
        match &self.0 {
            Items::Inline(n, slots) => &slots[..usize::from(*n)],
            Items::Heap(v) => v,
        }
    }

    /// Gives back the spare room of a path of more than two items.
    pub fn shrink_to_fit(&mut self) {
        if let Items::Heap(v) = &mut self.0 {
            v.shrink_to_fit();
        }
    }
}

impl Default for PathItems {
    fn default() -> Self {
        Self::new()
    }
}

impl std::ops::Deref for PathItems {
    type Target = [WireItem];

    fn deref(&self) -> &[WireItem] {
        self.as_slice()
    }
}

impl PartialEq for PathItems {
    fn eq(&self, other: &Self) -> bool {
        self.as_slice() == other.as_slice()
    }
}

impl FromIterator<WireItem> for PathItems {
    fn from_iter<I: IntoIterator<Item = WireItem>>(iter: I) -> Self {
        let mut items = Self::new();
        for i in iter {
            items.push(i);
        }
        items.shrink_to_fit();
        items
    }
}

impl From<Vec<WireItem>> for PathItems {
    fn from(v: Vec<WireItem>) -> Self {
        v.into_iter().collect()
    }
}

impl<'a> IntoIterator for &'a PathItems {
    type Item = &'a WireItem;
    type IntoIter = std::slice::Iter<'a, WireItem>;

    fn into_iter(self) -> Self::IntoIter {
        self.as_slice().iter()
    }
}

/// A via of `VIAS`.
#[derive(Clone, Debug, PartialEq)]
pub struct DefVia {
    /// The via name.
    pub name: Spanned<String>,
    /// The `+ RECT layer [+ MASK maskNum] pt pt` shapes.
    pub rects: Vec<(Spanned<String>, Mask, Pt, Pt)>,
    /// The `+ VIARULE` parameters.
    pub rule: Option<DefViaRule>,
}

/// The parameters of a generated via of `VIAS`, as written.
#[derive(Clone, Debug, PartialEq)]
pub struct DefViaRule {
    /// `VIARULE viaRuleName`.
    pub rule: String,
    /// `CUTSIZE xSize ySize`.
    pub cut_size: Option<Pt>,
    /// `LAYERS botMetalLayer cutLayer topMetalLayer`.
    pub layers: Option<[Spanned<String>; 3]>,
    /// `CUTSPACING xCutSpacing yCutSpacing`.
    pub cut_spacing: Option<Pt>,
    /// `ENCLOSURE xBotEnc yBotEnc xTopEnc yTopEnc`.
    pub enclosure: Option<(Pt, Pt)>,
    /// `ROWCOL numCutRows numCutCols`.
    pub rowcol: Option<(u32, u32)>,
    /// `ORIGIN xOffset yOffset`.
    pub origin: Option<Pt>,
    /// `OFFSET xBotOffset yBotOffset xTopOffset yTopOffset`.
    pub offset: Option<(Pt, Pt)>,
    /// `PATTERN cutPattern`.
    pub pattern: Option<String>,
}

/// One `GCELLGRID` statement.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GcellLine {
    /// `X` or `Y`.
    pub axis: DefTrackDir,
    /// The first line.
    pub start: i32,
    /// `DO numColumns+1`.
    pub count: u32,
    /// `STEP space`.
    pub step: i32,
}

/// A blockage in `BLOCKAGES`.
#[derive(Clone, Debug, PartialEq)]
pub struct Blockage {
    /// The kind.
    pub kind: DefBlockageKind,
    /// The layer of a layer blockage.
    pub layer: Option<Spanned<String>>,
    /// The share of the blockage area, in percent, that cells may use: the value of `PARTIAL`
    /// (or of `SOFT` in DEF 6.0; 100 for a `SOFT` without a density, as in DEF 5.8), else 0.
    pub max_density: f64,
    /// The rectangles, as two corners each, in the order the file gives them.
    pub rects: Vec<(Pt, Pt)>,
    /// The whole entry, up to its `;`.
    pub span: Span,
}

/// A region in `REGIONS`.
#[derive(Clone, Debug, PartialEq)]
pub struct Region {
    /// The region name.
    pub name: Spanned<String>,
    /// The kind.
    pub kind: DefRegionKind,
    /// The rectangles, as two corners each.
    pub rects: Vec<(Pt, Pt)>,
}

/// A group in `GROUPS`.
#[derive(Clone, Debug, PartialEq)]
pub struct Group {
    /// The group name.
    pub name: Spanned<String>,
    /// The members as written: component names or patterns with `*` (LEF/DEF 5.8 p560),
    /// escapes kept, so that `\*` is a literal star.
    pub members: Vec<Spanned<String>>,
    /// `+ REGION`.
    pub region: Option<Spanned<String>>,
}

/// An element of a scan chain: a component with its scan pins (LEF/DEF 5.8 p606 to p608).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScanItem {
    /// The component name, unescaped.
    pub comp: String,
    /// `( IN pin )`; `None` takes the common scan-in pin.
    pub in_pin: Option<String>,
    /// `( OUT pin )`; `None` takes the common scan-out pin.
    pub out_pin: Option<String>,
    /// `( BITS numBits )`, the sequential bits of the element; `None` is the published
    /// default of 1.
    pub bits: Option<u32>,
}

/// A scan chain of the `SCANCHAINS` section. `START` and `STOP` name a component and a pin, or
/// the word `PIN` and the name of an I/O pin.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DefScanChain {
    /// The chain name.
    pub name: String,
    /// `+ PARTITION name [MAXBITS n]`.
    pub partition: Option<(String, Option<u32>)>,
    /// `+ COMMONSCANPINS [( IN pin )] [( OUT pin )]`: the scan-in and scan-out pin of an
    /// element that gives none. `Some((None, None))` is the statement with no pin.
    pub common: Option<(Option<String>, Option<String>)>,
    /// `+ START {comp | PIN} [outPin]`.
    pub start: (String, Option<String>),
    /// The `+ FLOATING` list, empty when there is none.
    pub floating: Vec<ScanItem>,
    /// The `+ ORDERED` lists in file order.
    pub ordered: Vec<Vec<ScanItem>>,
    /// `+ STOP {comp | PIN} [inPin]`.
    pub stop: (String, Option<String>),
}

/// The `SCANCHAINS` section: the chains in file order.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ScanChains {
    /// The chains.
    pub chains: Vec<DefScanChain>,
}

/// A DEF file.
#[derive(Clone, Debug, PartialEq)]
pub struct Def {
    /// The file name the model was read from, for the locations of loader diagnostics.
    pub file: String,
    /// The declared `VERSION`, if it is one of the checked versions.
    pub version: Option<Spanned<Version>>,
    /// `DIVIDERCHAR`, or the published default.
    pub divider: char,
    /// `BUSBITCHARS`, or the published default.
    pub busbits: (char, char),
    /// `DESIGN`.
    pub design: Spanned<String>,
    /// `UNITS DISTANCE MICRONS`.
    pub dbu: Option<Spanned<u32>>,
    /// `DIEAREA`, as two corners.
    pub die: Option<Spanned<(Pt, Pt)>>,
    /// `ROW` statements.
    pub rows: Vec<Row>,
    /// `TRACKS` statements.
    pub tracks: Vec<Tracks>,
    /// `COMPONENTS`.
    pub components: Components,
    /// `PINS`.
    pub pins: Vec<Pin>,
    /// The connections of the nets of `NETS`, net after net ([`Def::conns_of`]): one list for
    /// all, which goes back to the system in one piece when it is dropped.
    pub conns: Vec<NetConn>,
    /// `NETS`; `None` when the file has no `NETS` section.
    pub nets: Option<Vec<Net>>,
    /// The names of the nets that `SPECIALNETS` declares, sorted by name and bit.
    pub special_nets: Vec<NameBit>,
    /// The nets of `SPECIALNETS` that have wiring, in file order.
    pub special_wiring: Vec<SpecialNet>,
    /// The names of the wiring by number ([`crate::Wires::iter`]).
    pub wire_names: Vec<Name>,
    /// The nets of `SPECIALNETS` with a `( * pin )` connection, in file order.
    pub special_supplies: Vec<SpecialSupply>,
    /// `VIAS`.
    pub vias: Vec<DefVia>,
    /// `GCELLGRID` statements.
    pub gcell_grid: Vec<Spanned<GcellLine>>,
    /// The `NONDEFAULTRULES` section.
    pub nondefault_rules: Vec<NonDefaultRule>,
    /// `BLOCKAGES`.
    pub blockages: Vec<Blockage>,
    /// `REGIONS`.
    pub regions: Vec<Region>,
    /// `GROUPS`.
    pub groups: Vec<Group>,
    /// The `SCANCHAINS` section; `None` when the file has none.
    pub scan_chains: Option<ScanChains>,
    /// The length of the file in bytes, which bounds what may be made from it.
    pub bytes: u64,
}

impl Def {
    /// The name of the component `c` of a connection.
    #[must_use]
    pub fn comp_name<'a>(&'a self, c: &'a CompName) -> std::borrow::Cow<'a, str> {
        match c {
            CompName::Declared(i) => self.components.name(*i as usize).unwrap_or_default(),
            CompName::Other(n) => std::borrow::Cow::Borrowed(n),
        }
    }

    /// The connections of `net`, a net of [`Def::nets`]; none once a load has taken them.
    #[must_use]
    pub fn conns_of(&self, net: &Net) -> &[NetConn] {
        self.conns.get(net.conns.clone()).unwrap_or_default()
    }

    pub(crate) fn new(design: Spanned<String>, file: &str) -> Self {
        Self {
            file: file.to_owned(),
            version: None,
            divider: DEFAULT_DIVIDERCHAR,
            busbits: DEFAULT_BUSBITCHARS,
            design,
            dbu: None,
            die: None,
            rows: Vec::new(),
            tracks: Vec::new(),
            components: Components::default(),
            pins: Vec::new(),
            conns: Vec::new(),
            nets: None,
            special_nets: Vec::new(),
            special_wiring: Vec::new(),
            wire_names: Vec::new(),
            special_supplies: Vec::new(),
            vias: Vec::new(),
            gcell_grid: Vec::new(),
            nondefault_rules: Vec::new(),
            blockages: Vec::new(),
            regions: Vec::new(),
            groups: Vec::new(),
            scan_chains: None,
            bytes: 0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn point(x: i32) -> WireItem {
        WireItem::Point {
            at: Pt { x, y: 0 },
            ext: None,
            mask: Mask::default(),
            span: crate::Span::from_range(0, 1),
        }
    }

    #[test]
    fn path_items_keep_their_order_past_the_inline_room() {
        for n in 0..6 {
            let want: Vec<WireItem> = (0..n).map(point).collect();
            let mut items = PathItems::new();
            for i in &want {
                items.push(i.clone());
            }
            assert_eq!(items.as_slice(), &want[..]);
            assert_eq!(items, PathItems::from(want.clone()));
            assert_eq!(items.iter().count(), want.len());
            assert_eq!(
                (&items).into_iter().collect::<Vec<_>>(),
                want.iter().collect::<Vec<_>>()
            );
        }
        assert_eq!(PathItems::default().len(), 0);
    }

    #[test]
    #[cfg(target_pointer_width = "64")]
    fn a_path_of_two_items_is_one_wire_with_no_allocation_of_its_own() {
        // The wiring of a large file is mostly such paths: what one costs is what the file costs.
        assert!(size_of::<WireItem>() <= 48);
        assert!(size_of::<Wire>() <= 168);
    }
}
