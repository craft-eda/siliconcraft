//! The DEF writer.
//!
//! [`write()`] turns a flat, placed design into DEF 5.8 or 6.0 text. The text is deterministic
//! (sections and entries follow table order, with no hashing), every number is an exact
//! integer in the library database units, and names are escaped as the reference describes
//! (LEF/DEF 5.8 p536 and p537).

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fmt::Write as _;

use craft_api::diag::{Code, Diagnostic};
use craft_core::geom::{Orient, Point, Rect};
use craft_core::id::{GroupId, InstId, IoPinId, LibCellId, ModuleId, NetId, PortId, RegionId};
use craft_core::names::NameLookup;
use craft_db::{
    BlockageKind, Design, LibSet, MasterRef, PlaceStatus, PortDir, RegionKind, TrackDir,
};

use crate::codes::{
    DEF0201, DEF0202, DEF0203, DEF0204, DEF0205, DEF0206, DEF0207, DEF0208, DEF0210, DEF0211,
    DEF0212, DEF0215, DEF0216, DEF0220, DEF0221, DEF0222, DEF0224, DEF0225,
};
use crate::def::model::ScanChains;
use crate::def::use_record::{DEF_USE, DefUse, UseClass};
use crate::def::{Version, constructs};

#[path = "write_route.rs"]
mod route;
#[path = "write_scan.rs"]
mod scan;

/// The Supported rows (context, name) that [`write()`] emits. A test reads back the
/// output of a design that uses every feature and checks that the rows the reader meets are
/// exactly these. The coverage page marks them. The writer leaves out `COVER` (the database
/// has no cover status), `SPECIAL` and `PORT` (the database has none) and the
/// `FEEDTHRU` direction (stored as `INOUT`). `compNamePattern` is the DEF 5.8 form of a group's
/// member list and `COMPONENTS` its DEF 6.0 form; a version writes one of them.
pub const WRITTEN: &[(&str, &str)] = &[
    ("top", "VERSION"),
    ("top", "DIVIDERCHAR"),
    ("top", "BUSBITCHARS"),
    ("top", "DESIGN"),
    ("top", "UNITS"),
    ("top", "DIEAREA"),
    ("top", "ROW"),
    ("top", "TRACKS"),
    ("top", "COMPONENTS"),
    ("top", "PINS"),
    ("top", "NETS"),
    ("top", "BLOCKAGES"),
    ("top", "REGIONS"),
    ("top", "GROUPS"),
    ("top", "VIAS"),
    ("top", "SPECIALNETS"),
    ("top", "GCELLGRID"),
    ("top", "SCANCHAINS"),
    ("SCANCHAINS", "PARTITION"),
    ("SCANCHAINS", "MAXBITS"),
    ("SCANCHAINS", "COMMONSCANPINS"),
    ("SCANCHAINS", "START"),
    ("SCANCHAINS", "FLOATING"),
    ("SCANCHAINS", "ORDERED"),
    ("SCANCHAINS", "STOP"),
    ("SCANCHAINS", "IN"),
    ("SCANCHAINS", "OUT"),
    ("SCANCHAINS", "BITS"),
    ("SCANCHAINS", "PIN"),
    ("GCELLGRID", "X"),
    ("GCELLGRID", "Y"),
    ("GCELLGRID", "DO"),
    ("GCELLGRID", "STEP"),
    ("VIAS", "VIARULE"),
    ("VIAS", "CUTSIZE"),
    ("VIAS", "LAYERS"),
    ("VIAS", "CUTSPACING"),
    ("VIAS", "ENCLOSURE"),
    ("VIAS", "ROWCOL"),
    ("VIAS", "ORIGIN"),
    ("VIAS", "OFFSET"),
    ("VIAS", "PATTERN"),
    ("VIAS", "RECT"),
    ("VIAS", "MASK"),
    ("NETS", "ROUTED"),
    ("NETS", "FIXED"),
    ("NETS", "COVER"),
    ("NETS", "NOSHIELD"),
    ("NETS wiring", "RECT"),
    ("NETS wiring", "VIRTUAL"),
    ("NETS wiring", "WIDTH"),
    ("NETS wiring", "MASK"),
    ("SPECIALNETS", "ROUTED"),
    ("SPECIALNETS", "FIXED"),
    ("SPECIALNETS", "COVER"),
    ("SPECIALNETS wiring", "SHAPE"),
    ("SPECIALNETS wiring", "RECT"),
    ("SPECIALNETS wiring", "VIA"),
    ("SPECIALNETS wiring", "MASK"),
    ("SPECIALNETS SHAPE", "STRIPE"),
    ("SPECIALNETS SHAPE", "FOLLOWPIN"),
    ("UNITS", "DISTANCE"),
    ("UNITS", "MICRONS"),
    ("ROW", "DO"),
    ("ROW", "BY"),
    ("ROW", "STEP"),
    ("TRACKS", "X"),
    ("TRACKS", "Y"),
    ("TRACKS", "DO"),
    ("TRACKS", "STEP"),
    ("TRACKS", "MASK"),
    ("TRACKS", "SAMEMASK"),
    ("TRACKS", "LAYER"),
    ("COMPONENTS", "PLACED"),
    ("COMPONENTS", "FIXED"),
    ("COMPONENTS", "UNPLACED"),
    ("PINS", "NET"),
    ("PINS", "DIRECTION"),
    ("PINS", "PORT"),
    ("PINS PORT", "PORT"),
    ("PINS PORT", "LAYER"),
    ("PINS PORT", "PLACED"),
    ("PINS PORT", "FIXED"),
    ("PINS DIRECTION", "INPUT"),
    ("PINS DIRECTION", "OUTPUT"),
    ("PINS DIRECTION", "INOUT"),
    ("NETS", "PIN"),
    ("NETS", "USE"),
    ("PINS", "USE"),
    ("BLOCKAGES", "LAYER"),
    ("BLOCKAGES", "PLACEMENT"),
    ("BLOCKAGES", "SOFT"),
    ("BLOCKAGES", "PARTIAL"),
    ("BLOCKAGES", "RECT"),
    ("REGIONS", "TYPE"),
    ("REGIONS TYPE", "FENCE"),
    ("REGIONS TYPE", "GUIDE"),
    ("GROUPS", "REGION"),
    ("GROUPS", "COMPONENTS"),
    ("GROUPS", "compNamePattern"),
    ("ORIENT", "N"),
    ("ORIENT", "S"),
    ("ORIENT", "E"),
    ("ORIENT", "W"),
    ("ORIENT", "FN"),
    ("ORIENT", "FS"),
    ("ORIENT", "FE"),
    ("ORIENT", "FW"),
];

type R<T> = Result<T, Diagnostic>;

fn fail<T>(code: Code, msg: impl Into<String>) -> R<T> {
    Err(Diagnostic::new(code, msg))
}

/// DEF text and the notes about what it leaves out.
#[derive(Clone, Debug)]
pub struct Written {
    /// The DEF text.
    pub text: String,
    /// One folded note per code for what the text does not carry, in code order, then the
    /// warning `DEF0225` when the design has no row.
    pub notes: Vec<Diagnostic>,
}

/// Folded notes: one per code, with a count.
#[derive(Default)]
struct Notes(BTreeMap<String, (Code, u64, &'static str)>);

impl Notes {
    fn add(&mut self, code: Code, count: u64, msg: &'static str) {
        if count > 0 {
            self.0
                .entry(code.as_str().to_owned())
                .and_modify(|e| e.1 += count)
                .or_insert((code, count, msg));
        }
    }

    fn finish(self) -> Vec<Diagnostic> {
        self.0
            .into_values()
            .map(|(code, count, msg)| {
                Diagnostic::new(code, format!("{msg} ({})", crate::coverage::times(count)))
                    .with_payload(serde_json::json!({ "count": count }))
            })
            .collect()
    }
}

/// The orientation as DEF writes it.
fn orient(o: Orient) -> &'static str {
    match o {
        Orient::N => "N",
        Orient::S => "S",
        Orient::E => "E",
        Orient::W => "W",
        Orient::FN => "FN",
        Orient::FS => "FS",
        Orient::FE => "FE",
        Orient::FW => "FW",
    }
}

/// The rectangle after the orientation, about the origin (LEF/DEF 5.8 p551: `W` is `R90`, `E`
/// is `R270`, `FN` is `MY`, `FS` is `MX`, `FW` is `MX90` and `FE` is `MY90`). `None` when a
/// coordinate does not fit 32 bits.
fn rotate(r: Rect, o: Orient) -> Option<Rect> {
    let map = |p: Point| -> (i64, i64) {
        let (x, y) = (i64::from(p.x), i64::from(p.y));
        match o {
            Orient::N => (x, y),
            Orient::S => (-x, -y),
            Orient::W => (-y, x),
            Orient::E => (y, -x),
            Orient::FN => (-x, y),
            Orient::FS => (x, -y),
            Orient::FW => (y, x),
            Orient::FE => (-y, -x),
        }
    };
    let (a, b) = (map(r.lo), map(r.hi));
    let pt = |x: i64, y: i64| -> Option<Point> {
        Some(Point {
            x: i32::try_from(x).ok()?,
            y: i32::try_from(y).ok()?,
        })
    };
    Some(Rect::new(pt(a.0, a.1)?, pt(b.0, b.1)?))
}

/// Where a name is written. The position decides which words the reader takes for a keyword.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Pos {
    /// Anywhere that no keyword can stand.
    Plain,
    /// The name of a net, where `MUSTJOIN` starts a rejected entry.
    Net,
    /// The name of a component, where `PIN` starts a pin connection.
    Comp,
    /// A member of a group: `*` and `%` are wildcards.
    Member,
    /// A layer in `TRACKS`, where the track keywords end the list.
    TrackLayer,
    /// A layer of a blockage, where `RECT` and `POLYGON` start a shape.
    BlockLayer,
    /// A layer or via in wiring, where the wiring keywords and orientations stand.
    Wire,
}

impl Pos {
    fn is_keyword(self, name: &str) -> bool {
        match self {
            Pos::Net => name == "MUSTJOIN",
            Pos::Comp => name == "PIN",
            Pos::TrackLayer => constructs::find("TRACKS", name).is_some(),
            Pos::BlockLayer => matches!(name, "RECT" | "POLYGON"),
            Pos::Wire => matches!(
                name,
                "NEW"
                    | "RECT"
                    | "VIRTUAL"
                    | "WIDTH"
                    | "MASK"
                    | "STYLE"
                    | "TAPER"
                    | "TAPERRULE"
                    | "SHIELD"
                    | "PROPERTY"
                    | "DO"
                    | "N"
                    | "S"
                    | "E"
                    | "W"
                    | "FN"
                    | "FS"
                    | "FE"
                    | "FW"
            ),
            Pos::Plain | Pos::Member => false,
        }
    }
}

/// Escapes a name. A name that has a character other than a printable ASCII character, or
/// `;`, cannot be written. `/` is never escaped: a database name with `/` is a hierarchy path
/// (design page "Names and buses"; the flat separator is defined by `craft_core::hier_name`). A
/// word that is a keyword at the position gets a backslash.
fn escape(name: &str, what: &str, pos: Pos) -> R<String> {
    if name.is_empty() || name.chars().any(|c| !c.is_ascii_graphic() || c == ';') {
        return fail(
            DEF0203,
            format!(
                "{what} name `{}` is empty or has a character other than printable ASCII, or `;`",
                name.escape_debug()
            ),
        );
    }
    let mut out = String::with_capacity(name.len() + 2);
    if matches!(name, "-" | "+" | "(" | ")") || name.starts_with(['#', '"']) || pos.is_keyword(name)
    {
        out.push('\\');
    }
    for c in name.chars() {
        if matches!(c, '\\' | '[' | ']' | '*') || (pos == Pos::Member && c == '%') {
            out.push('\\');
        }
        out.push(c);
    }
    Ok(out)
}

/// The name of net `n` as the DEF writer writes it: escaped, with its bus bit. Other files
/// that name nets for a reader of the DEF (route guides) use it.
///
/// # Errors
/// The writer's error for a name or bit DEF cannot write.
pub fn net_name(d: &Design, n: NetId) -> Result<String, Diagnostic> {
    let t = &d.nets;
    bit_name(&d.net_name(n), t.bit_of(n), "net", Pos::Net)
}
/// The name of a master pin in a component connection. A pin `base[n]` is a bit of a bus of the
/// master, as the LEF names it with `BUSBITCHARS "[]"`, so the bit is written as a bus bit:
/// `base` escaped, `[n]` as it is. A reader that matches the pin of the LEF gets the same name;
/// an escaped `\[n\]` names a scalar with brackets, which the master does not have.
fn master_pin(name: &str) -> R<String> {
    // The index stays as written (`a[01]` stays padded), so the suffix is copied, not rebuilt.
    if let Some((base, bit)) = craft_core::names::split_padded_bus_bit(name, ('[', ']'))
        && bit >= 0
    {
        let base_text = escape(base, "pin", Pos::Plain)?;
        return Ok(format!("{base_text}{}", &name[base.len()..]));
    }
    escape(name, "pin", Pos::Plain)
}

/// A name with an optional bus bit: `name[bit]`.
fn bit_name(name: &str, bit: Option<i32>, what: &str, pos: Pos) -> R<String> {
    let s = escape(name, what, pos)?;
    Ok(match bit {
        Some(b) => craft_core::names::bus_bit_name(&s, b),
        None => s,
    })
}

fn corner(p: Point) -> String {
    format!("( {} {} )", p.x, p.y)
}

fn rect_text(r: Rect) -> String {
    format!("{} {}", corner(r.lo), corner(r.hi))
}

/// Remembers the names of one kind of object and rejects a second use.
struct Once(HashSet<String>, Code);

impl Once {
    fn new() -> Self {
        Self(HashSet::new(), DEF0208)
    }

    /// Like `new`, with the code for a repeated name of this kind.
    fn with_code(code: Code) -> Self {
        Self(HashSet::new(), code)
    }

    fn add(&mut self, what: &str, key: &str) -> R<()> {
        if self.0.insert(key.to_owned()) {
            Ok(())
        } else {
            fail(
                self.1.clone(),
                format!("two {what}s are named `{key}`, which the DEF reader rejects"),
            )
        }
    }
}

const HOME: (Point, Orient) = (Point { x: 0, y: 0 }, Orient::N);

struct Writer<'a> {
    d: &'a Design,
    libs: &'a LibSet,
    six: bool,
    top: ModuleId,
    notes: Notes,
    /// The supply nets by net ID.
    supplies: BTreeMap<u32, &'a SupplyNet>,
    /// The ring nets by name.
    rings: BTreeMap<&'a str, &'a RingNet>,
    special_via_form: SpecialViaForm,
    /// The nets of the live clock tree record, by net ID; `None` when there is no record.
    clocks: Option<BTreeSet<u32>>,
    /// The `USE` of the nets and pins of the file the design was read from.
    uses: Option<&'a DefUse>,
}

/// How a via of special wiring is written (LEF/DEF 5.8, Special Nets).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SpecialViaForm {
    /// The `+ VIA viaName [orient] ( x y )` statement of special wiring.
    #[default]
    Via,
    /// A via as a point of a routed path: `NEW layer width + SHAPE shape ( x y ) viaName`,
    /// on the bottom layer of the via. The first via of a net, or one with another status than
    /// the path before it, starts with its status instead of `NEW`.
    Path,
}

/// The options of [`write_opts`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WriteOptions<'a> {
    /// The nets that carry a clock, in any order, when the design has a live clock tree
    /// record (its nets): each is written with `+ USE CLOCK`, and a `USE CLOCK` that the file
    /// gave to another net is written as `USE SIGNAL`, because the record knows more than the
    /// file. `None` when there is no record: the uses of the file (the extension `def_use`) are
    /// written as they were read. A net that is not live, is constant or is a supply net is
    /// `DEF0224`.
    pub clock_nets: Option<&'a [NetId]>,
    /// How the vias of special wiring are written. The reader takes both forms and makes the
    /// same via rows from them.
    pub special_via_form: SpecialViaForm,
}

/// What a supply net carries: `+ USE POWER` or `+ USE GROUND` in `SPECIALNETS`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SupplyUse {
    /// `POWER`.
    Power,
    /// `GROUND`.
    Ground,
    /// `SIGNAL`: a rail of the ring that is neither (a bus that the cells join by abutment).
    Signal,
}

/// A supply net for [`write_with`]: the net, its use and the pin names it connects on every
/// component. The database keeps no net use and no supply connections (the power grid record
/// of the caller holds them), so the caller gives them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SupplyNet {
    /// The net.
    pub net: NetId,
    /// Power or ground.
    pub use_: SupplyUse,
    /// The pin names, written as `( * pin )` in this order.
    pub pins: Vec<String>,
}

/// A ring net for [`write_ring`]: a net of the I/O ring that joins pins of components by name,
/// written in `SPECIALNETS` with `( component pin )` for each pin and `+ USE POWER` or
/// `+ USE GROUND`. It is not a net of the design: the caller's record holds it, and it is
/// written after the nets of the design. When a live net of the design has the name, the pins
/// are added to the entry of that net.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RingNet {
    /// The name of the net.
    pub name: String,
    /// Power or ground.
    pub use_: SupplyUse,
    /// The component and pin name of each pin, written in this order.
    pub conns: Vec<(String, String)>,
}

/// Writes `d` as DEF text with no supply nets: [`write_with`] with none.
///
/// # Errors
/// As [`write_with`].
pub fn write(
    d: &Design,
    version: Version,
    scan: Option<&ScanChains>,
) -> Result<Written, Diagnostic> {
    write_with(d, version, &[], scan)
}

/// Writes `d` as DEF text.
///
/// The design must be flat: one live module (the top) whose instances are library cells. The
/// output has `VERSION`, `DIVIDERCHAR "/"`, `BUSBITCHARS "[]"`, `DESIGN`, `UNITS`, `DIEAREA`,
/// then in the order of the reference (p540) the live rows in ID order, one `TRACKS` per
/// track row, `REGIONS`, `COMPONENTS`, `PINS`, `BLOCKAGES`, `NETS` (in net ID order),
/// `SCANCHAINS` and `GROUPS`. Coordinates are in the library database units. A section with no
/// entries is left out. A region with no `TYPE` is the inclusive region.
///
/// The round trip is: for a design that the loader built in build mode, writing it as 5.8,
/// reading the text and loading it in build mode gives a design that is `content_eq` to the
/// original. The I/O pins of a port are written as DEF ports (`+ PORT`) when there are
/// several: a run of I/O pins with one status, point and orientation is one port with a
/// `LAYER` shape per I/O pin, and the reader makes one I/O pin per shape again. This holds for
/// 6.0 too when every placed run has orientation `N` and shapes whose lower left corner is
/// (0, 0), and every unplaced I/O pin has no shape. DEF 6.0 gives a pin by its absolute shapes
/// and has no point or orientation, so the reader places a port at the lower left corner of
/// its shapes with orientation `N`; another port keeps its absolute shapes but not the split
/// into point, orientation and relative shapes.
///
/// What the text does not carry is reported as folded notes in [`Written::notes`], each code
/// with a count: a constant net without connections (`DEF0211`), bus declarations
/// (`DEF0212`), the split of a 6.0 pin (`DEF0215`) and the shape of an unplaced pin in 6.0
/// (`DEF0216`). An unplaced instance or I/O pin stores one position and a one-site row stores
/// no step (the database sets them), so the text loses nothing there.
///
/// A design without a live row is written without a `ROW` statement, with the warning
/// `DEF0225`: the loader refuses such a file (`DEF0107`), so it does not read back.
///
/// What DEF 6.0 changes for the statements written here (6.0 What's New, "DEF Syntax
/// Changes" and "Obsolete DEF Syntax"): a pin's `LAYER` shape is absolute and its status
/// `PLACED` or `FIXED` has no point or orientation, so the writer gives the absolute shape and
/// a bare status; a group lists its instances with `+ COMPONENTS` because the member list
/// after the group name (`compNamePattern`) is removed; `SOFT` takes a `maxDensity`, which the
/// writer sets to 100 (every share of the area may take repeater cells, the database has no
/// density for a soft blockage). `ROW`, `TRACKS`, `COMPONENTS`, `NETS`, `BLOCKAGES` and
/// `REGIONS` use no keyword that 6.0 renames or removes, so they are the same in both versions.
///
/// # Errors
///
/// The first problem found, as a diagnostic: `DEF0204` for DEF 5.7, `DEF0201` for a design
/// that is not flat, `DEF0202` for a design without a die area, `DEF0203` for a name that
/// cannot be written, `DEF0205` for a pin or port on a constant net, `DEF0206` for content
/// DEF cannot express, `DEF0207` for a design without a top module or library set (an empty library set has 0
/// database units per micron), `DEF0208`
/// for two objects of one kind with one name,
/// `DEF0210` for tables that disagree, `DEF0217` for a regular wire whose width DEF 5.8
/// cannot write, `DEF0218` for a route row with no form in the version and `DEF0219` for a
/// path of zero length.
///
/// Each of `supplies` is written in `SPECIALNETS` with `( * pin )` for each of its pins and
/// `+ USE POWER` or `+ USE GROUND` (LEF/DEF 6.0, Special Nets), before its special wiring, and
/// also when it has none. The reader ignores both with a note, so they do not come back; the
/// round trip above holds for the rest. A supply that is not a live net is `DEF0220`; a pin
/// name DEF cannot hold is `DEF0203`.
///
/// `scan` is written as the `SCANCHAINS` section after `NETS`: one entry per chain with its
/// `PARTITION`, `COMMONSCANPINS`, `START`, `FLOATING`, `ORDERED` and `STOP`, the same text in
/// both versions; reading it gives the same chains back. `None` or no chain writes no section.
/// A name DEF cannot hold is `DEF0203`, and two chains with one name `DEF0223`. The writer writes the lists it is
/// given and does not check the chains against the design: the caller maps its record to
/// components and pins.
pub fn write_with(
    d: &Design,
    version: Version,
    supplies: &[SupplyNet],
    scan: Option<&ScanChains>,
) -> Result<Written, Diagnostic> {
    write_opts(d, version, supplies, WriteOptions::default(), scan)
}

/// [`write_with`] with options.
///
/// # Errors
/// As [`write_with`].
pub fn write_opts(
    d: &Design,
    version: Version,
    supplies: &[SupplyNet],
    opts: WriteOptions<'_>,
    scan: Option<&ScanChains>,
) -> Result<Written, Diagnostic> {
    write_ring(d, version, supplies, &[], opts, scan)
}

/// [`write_opts`] with ring nets: each is a `SPECIALNETS` entry with its component pins.
///
/// # Errors
/// As [`write_with`], and `DEF0222` for a ring net given twice.
pub fn write_ring(
    d: &Design,
    version: Version,
    supplies: &[SupplyNet],
    rings: &[RingNet],
    opts: WriteOptions<'_>,
    scan: Option<&ScanChains>,
) -> Result<Written, Diagnostic> {
    if version == Version::V5_7 {
        return fail(
            DEF0204,
            "DEF 5.7 cannot be written; the writer writes DEF 5.8 and 6.0",
        );
    }
    let Some(top) = d.top else {
        return fail(DEF0207, "the design has no top module");
    };
    let cells = check_flat(d, top)?;
    let Some(libs) = d.libs.as_deref() else {
        return fail(DEF0207, "the design has no library set");
    };
    let dbu = libs.dbu_per_micron();
    if dbu == 0 {
        return fail(
            DEF0207,
            "the library set has 0 database units per micron, so there is no unit to write",
        );
    }
    let Some(die) = d.die else {
        return fail(DEF0202, "the design has no die area");
    };
    let mut by_net: BTreeMap<u32, &SupplyNet> = BTreeMap::new();
    for (i, s) in supplies.iter().enumerate() {
        if s.net.raw() >= d.nets.len() || !d.nets.is_alive(s.net) {
            return fail(
                DEF0220,
                format!("supply net {i} is not a live net (net {})", s.net.raw()),
            );
        }
        if by_net.insert(s.net.raw(), s).is_some() {
            return fail(
                DEF0221,
                format!("supply net {i} gives net {} a second time", s.net.raw()),
            );
        }
    }
    let clocks = clock_set(d, opts.clock_nets, &by_net)?;
    let mut by_name: BTreeMap<&str, &RingNet> = BTreeMap::new();
    for (i, r) in rings.iter().enumerate() {
        if by_name.insert(r.name.as_str(), r).is_some() {
            return fail(
                DEF0222,
                format!("ring net {i} gives the net {} a second time", r.name),
            );
        }
    }
    let mut w = Writer {
        d,
        libs,
        six: version == Version::V6_0,
        top,
        notes: Notes::default(),
        supplies: by_net,
        rings: by_name,
        special_via_form: opts.special_via_form,
        clocks,
        uses: d.ext::<DefUse>(&DEF_USE),
    };
    let buses = (0..d.buses.len())
        .filter(|&i| *d.buses.alive.get(i))
        .count();
    w.notes.add(
        DEF0212,
        buses as u64,
        "bus declarations are not written, the bits are written as `name[bit]`",
    );
    let mut out = String::new();
    let design = escape(d.name(*d.modules.name.get(top.raw())), "design", Pos::Plain)?;
    let _ = write!(
        out,
        "VERSION {} ;\nDIVIDERCHAR \"/\" ;\nBUSBITCHARS \"[]\" ;\nDESIGN {design} ;\nUNITS DISTANCE MICRONS {dbu} ;\n\nDIEAREA {} ;\n",
        version.as_str(),
        rect_text(die),
    );
    let rows = w.net_rows()?;
    let sections = [
        w.rows()?,
        w.tracks()?,
        w.gcell_grid(),
        Writer::section("VIAS", w.vias()?),
        Writer::section("REGIONS", w.regions()?),
        Writer::section("COMPONENTS", w.components(&cells)?),
        Writer::section("PINS", w.pins()?),
        Writer::section("BLOCKAGES", w.blockages()?),
        Writer::section("SPECIALNETS", w.special_nets(&rows)?),
        Writer::section("NETS", w.nets(&rows)?),
        Writer::section("SCANCHAINS", scan::entries(scan)?),
        Writer::section("GROUPS", w.groups()?),
    ];
    for s in sections.iter().filter(|s| !s.is_empty()) {
        out.push('\n');
        out.push_str(s);
    }
    out.push_str("\nEND DESIGN\n");
    let mut notes = w.notes.finish();
    notes.extend(no_row_warning(d));
    Ok(Written { text: out, notes })
}

/// The warning `DEF0225` of a design without a live row: its file has no `ROW` statement.
fn no_row_warning(d: &Design) -> Option<Diagnostic> {
    let live = (0..d.rows.len()).any(|i| *d.rows.alive.get(i));
    (!live).then(|| {
        Diagnostic::new(
            DEF0225,
            "the design has no row: the file has no ROW statement",
        )
    })
}

/// The nets written with `+ USE CLOCK`, by net ID; `DEF0224` for a net that is not a live
/// signal net (not live, constant or a supply net).
fn clock_set(
    d: &Design,
    nets: Option<&[NetId]>,
    supplies: &BTreeMap<u32, &SupplyNet>,
) -> R<Option<BTreeSet<u32>>> {
    let Some(nets) = nets else {
        return Ok(None);
    };
    let mut clocks = BTreeSet::new();
    for n in nets {
        if n.raw() >= d.nets.len()
            || !d.nets.is_alive(*n)
            || d.nets.constant_of(*n).is_some()
            || supplies.contains_key(&n.raw())
        {
            return fail(
                DEF0224,
                format!(
                    "clock net {} is not a live signal net of the design",
                    n.raw()
                ),
            );
        }
        clocks.insert(n.raw());
    }
    Ok(Some(clocks))
}

/// Checks that the design is flat; returns the live instances with their cells, in ID order.
fn check_flat(d: &Design, top: ModuleId) -> R<Vec<(u32, LibCellId)>> {
    for i in 0..d.modules.len() {
        if *d.modules.alive.get(i) && i != top.raw() {
            return fail(
                DEF0201,
                format!(
                    "the design has the module `{}` besides the top module",
                    d.name(*d.modules.name.get(i))
                ),
            );
        }
    }
    let mut cells = Vec::new();
    for i in (0..d.insts.len()).filter(|&i| *d.insts.alive.get(i)) {
        let name = d.inst_name(i);
        let MasterRef::LibCell(cell) = *d.insts.master.get(i) else {
            return fail(
                DEF0201,
                format!("instance `{name}` is an instance of a module"),
            );
        };
        if *d.insts.parent.get(i) != top {
            return fail(
                DEF0201,
                format!("instance `{name}` is not in the top module"),
            );
        }
        cells.push((i, cell));
    }
    Ok(cells)
}

impl Writer<'_> {
    /// `NAME n ;`, the entries and `END NAME`; empty for no entries.
    fn section(name: &str, lines: Vec<String>) -> String {
        if lines.is_empty() {
            return String::new();
        }
        let mut s = format!("{name} {} ;\n", lines.len());
        for l in lines {
            s.push_str(&l);
            s.push('\n');
        }
        let _ = writeln!(s, "END {name}");
        s
    }

    fn layer_name(&self, raw: u32, what: &str, pos: Pos) -> R<String> {
        match self.libs.layers().get(raw as usize) {
            Some(l) => escape(&l.name, "layer", pos),
            None => fail(
                DEF0210,
                format!("{what} is on layer {raw}, which the library set lacks"),
            ),
        }
    }

    fn rows(&mut self) -> R<String> {
        let d = self.d;
        let t = &d.rows;
        let mut names = Once::new();
        let mut out = String::new();
        for i in (0..t.len()).filter(|&i| *t.alive.get(i)) {
            let raw = d.name(*t.name.get(i));
            names.add("row", raw)?;
            let name = escape(raw, "row", Pos::Plain)?;
            let site_raw = d.name(*t.site.get(i));
            let site = escape(site_raw, "site", Pos::Plain)?;
            let Some(site_id) = self.libs.site(site_raw) else {
                return fail(
                    DEF0210,
                    format!("row `{raw}` has the site `{site_raw}`, which the library set lacks"),
                );
            };
            let (n, step) = (*t.count.get(i), *t.step.get(i));
            let tail = if n == 0 {
                return fail(DEF0210, format!("row `{raw}` has no sites"));
            } else if n == 1 {
                // A one-site row stores no step; the reader gives it the site width.
                let width = self.libs.sites()[site_id.index()].size.x;
                format!("DO 1 BY 1 STEP {width} 0")
            } else if step.y == 0 && step.x != 0 {
                format!("DO {n} BY 1 STEP {} 0", step.x)
            } else if step.x == 0 && step.y != 0 {
                format!("DO 1 BY {n} STEP 0 {}", step.y)
            } else {
                return fail(
                    DEF0206,
                    format!("row `{raw}` has a step that is not along the row"),
                );
            };
            let o = t.origin.get(i);
            let _ = writeln!(
                out,
                "ROW {name} {site} {} {} {} {tail} ;",
                o.x,
                o.y,
                orient(*t.orient.get(i))
            );
        }
        Ok(out)
    }

    fn tracks(&self) -> R<String> {
        let t = &self.d.tracks;
        let mut out = String::new();
        for i in (0..t.len()).filter(|&i| *t.alive.get(i)) {
            let n = *t.count.get(i);
            if n == 0 {
                return fail(DEF0210, "a track row has no tracks");
            }
            let dir = match t.dir.get(i) {
                TrackDir::X => "X",
                TrackDir::Y => "Y",
            };
            let layer = self.layer_name(t.layer.get(i).raw(), "a track row", Pos::TrackLayer)?;
            let mask = t.mask.get(i).map_or(String::new(), |m| {
                let same = if m.same { " SAMEMASK" } else { "" };
                format!(" MASK {}{same}", m.first)
            });
            let _ = writeln!(
                out,
                "TRACKS {dir} {} DO {n} STEP {}{mask} LAYER {layer} ;",
                t.start.get(i),
                t.step.get(i)
            );
        }
        Ok(out)
    }

    fn inst_name(&self, i: u32) -> std::borrow::Cow<'_, str> {
        self.d.inst_name(i)
    }

    fn components(&mut self, cells: &[(u32, LibCellId)]) -> R<Vec<String>> {
        let t = &self.d.insts;
        let mut names = Once::new();
        let mut out = Vec::new();
        for &(i, cell) in cells {
            names.add("component", &self.inst_name(i))?;
            let name = escape(&self.inst_name(i), "component", Pos::Comp)?;
            let master = escape(&self.libs.master(cell).name, "master", Pos::Plain)?;
            let at = Point {
                x: *t.x.get(i),
                y: *t.y.get(i),
            };
            let o = *t.orient.get(i);
            let place = match *t.status.get(i) {
                PlaceStatus::Unplaced => "+ UNPLACED".to_owned(),
                PlaceStatus::Placed => format!("+ PLACED {} {}", corner(at), orient(o)),
                PlaceStatus::Fixed => format!("+ FIXED {} {}", corner(at), orient(o)),
            };
            out.push(format!(" - {name} {master} {place} ;"));
        }
        Ok(out)
    }

    /// The live ports of the top module in ID order.
    fn top_ports(&self) -> Vec<PortId> {
        let t = &self.d.ports;
        (0..t.len())
            .filter(|&i| *t.alive.get(i) && *t.module.get(i) == self.top)
            .map(PortId::new)
            .collect()
    }

    fn net_name(&self, n: NetId) -> R<String> {
        let t = &self.d.nets;
        bit_name(&self.d.net_name(n), t.bit_of(n), "net", Pos::Net)
    }

    fn pins(&mut self) -> R<Vec<String>> {
        let mut names = Once::new();
        let mut out = Vec::new();
        for port in self.top_ports() {
            let t = &self.d.ports;
            let pname = bit_name(
                self.d.name(*t.name.get(port.raw())),
                t.bit_of(port),
                "port",
                Pos::Plain,
            )?;
            names.add("port", &pname)?;
            let Some(net) = t.net_of(port) else {
                return fail(
                    DEF0206,
                    format!("port `{pname}` has no net, which DEF needs"),
                );
            };
            if !self.d.nets.is_alive(net) {
                return fail(
                    DEF0210,
                    format!("port `{pname}` is on a net that is not live"),
                );
            }
            if self.d.nets.constant_of(net).is_some() {
                return fail(
                    DEF0205,
                    format!("port `{pname}` is on a constant net and needs a tie cell"),
                );
            }
            let dir = match t.dir.get(port.raw()) {
                PortDir::Input => "INPUT",
                PortDir::Output => "OUTPUT",
                PortDir::Inout => "INOUT",
            };
            let mut line = format!(" - {pname} + NET {} + DIRECTION {dir}", self.net_name(net)?);
            if let Some(u) = self.uses.and_then(|r| r.port(port)) {
                let _ = write!(line, " + USE {}", u.keyword());
            }
            let ios = self.d.io_pins_of(port);
            let groups = self.pin_ports(&ios);
            for group in &groups {
                if groups.len() > 1 {
                    line.push_str(" + PORT");
                }
                line.push_str(&self.io_pin(group, &pname)?);
            }
            line.push_str(" ;");
            out.push(line);
        }
        Ok(out)
    }

    /// The I/O pins of a port split into DEF ports (LEF/DEF 6.0 p586): a run of I/O pins in ID
    /// order with shapes and one status, point and orientation is one port with several
    /// `LAYER` shapes; an I/O pin without a shape is a port of its own. The reader makes one
    /// I/O pin per shape of each port, in this order.
    fn pin_ports(&self, ios: &[IoPinId]) -> Vec<Vec<IoPinId>> {
        let t = &self.d.io_pins;
        let key = |io: IoPinId| {
            let row = io.raw();
            (*t.status.get(row), *t.at.get(row), *t.orient.get(row))
        };
        let mut groups: Vec<Vec<IoPinId>> = Vec::new();
        for &io in ios {
            let shaped = t.layer_of(io).is_some();
            match groups.last_mut() {
                Some(g)
                    if shaped
                        && g.last()
                            .is_some_and(|&p| t.layer_of(p).is_some() && key(p) == key(io)) =>
                {
                    g.push(io);
                }
                _ => groups.push(vec![io]),
            }
        }
        groups
    }

    /// The `LAYER` shapes and the status of one DEF port: I/O pins that share a status, point
    /// and orientation, from [`Writer::pin_ports`].
    fn io_pin(&mut self, ios: &[IoPinId], pname: &str) -> R<String> {
        let table = &self.d.io_pins;
        let Some(&first) = ios.first() else {
            return Ok(String::new());
        };
        let row = first.raw();
        let (status, at, orientation) = (
            *table.status.get(row),
            *table.at.get(row),
            *table.orient.get(row),
        );
        let mut out = String::new();
        if status == PlaceStatus::Unplaced {
            for &io in ios {
                let Some(l) = table.layer_of(io) else {
                    continue;
                };
                if self.six {
                    self.notes.add(
                        DEF0216,
                        1,
                        "the shape of an unplaced I/O pin is not written in DEF 6.0",
                    );
                } else {
                    let name = self.layer_name(l.raw(), "an I/O pin", Pos::Plain)?;
                    let shape = *table.shape.get(io.raw());
                    let _ = write!(out, " + LAYER {name} {}", rect_text(shape));
                }
            }
            return Ok(out);
        }
        let word = if status == PlaceStatus::Fixed {
            "FIXED"
        } else {
            "PLACED"
        };
        let mut lo: Option<Point> = None;
        for &io in ios {
            let Some(l) = table.layer_of(io) else {
                return fail(
                    DEF0206,
                    format!(
                        "pin `{pname}` is placed and has no layer shape; DEF gives the location of a pin with its shape (LEF/DEF 5.8 p591)"
                    ),
                );
            };
            let name = self.layer_name(l.raw(), "an I/O pin", Pos::Plain)?;
            let shape = *table.shape.get(io.raw());
            if !self.six {
                let _ = write!(out, " + LAYER {name} {}", rect_text(shape));
                continue;
            }
            lo = Some(lo.map_or(shape.lo, |p| Point {
                x: p.x.min(shape.lo.x),
                y: p.y.min(shape.lo.y),
            }));
            let abs = rotate(shape, orientation).and_then(|r| {
                let add = |lhs: i32, rhs: i32| lhs.checked_add(rhs);
                Some(Rect {
                    lo: Point {
                        x: add(r.lo.x, at.x)?,
                        y: add(r.lo.y, at.y)?,
                    },
                    hi: Point {
                        x: add(r.hi.x, at.x)?,
                        y: add(r.hi.y, at.y)?,
                    },
                })
            });
            let Some(abs) = abs else {
                return fail(
                    DEF0206,
                    format!("the shape of pin `{pname}` does not fit 32 bits"),
                );
            };
            let _ = write!(out, " + LAYER {name} {}", rect_text(abs));
        }
        if !self.six {
            let _ = write!(out, " + {word} {} {}", corner(at), orient(orientation));
            return Ok(out);
        }
        // The reader places a DEF 6.0 port at the lower left corner of its shapes.
        if orientation != Orient::N || lo != Some(HOME.0) {
            self.notes.add(
                DEF0215,
                1,
                "a DEF 6.0 pin keeps the absolute shape only, not the point, the orientation and the relative shape",
            );
        }
        let _ = write!(out, " + {word}");
        Ok(out)
    }

    fn nets(&mut self, rows: &route::NetRows) -> R<Vec<String>> {
        let d = self.d;
        let pins = d.net_pins();
        let mut ports: Vec<Vec<PortId>> = vec![Vec::new(); d.nets.len() as usize];
        for p in self.top_ports() {
            if let Some(n) = d.ports.net_of(p).filter(|n| d.nets.is_alive(*n)) {
                ports[n.index()].push(p);
            }
        }
        let mut names = Once::new();
        let mut out = Vec::new();
        for n in (0..d.nets.len()).filter(|&n| d.nets.is_alive(NetId::new(n))) {
            let id = NetId::new(n);
            let conns = pins.row(n as usize);
            if d.nets.constant_of(id).is_some() {
                if conns.is_empty() && ports[n as usize].is_empty() {
                    self.notes.add(
                        DEF0211,
                        1,
                        "a constant net without connections is not written",
                    );
                    continue;
                }
                return fail(
                    DEF0205,
                    format!(
                        "net `{}` is tied to a constant and has a connection; it needs a tie cell",
                        d.net_name(n)
                    ),
                );
            }
            let wiring = self.regular_wiring(id, rows)?;
            if (self.supplies.contains_key(&n) || self.rings.contains_key(&*d.net_name(n)))
                && conns.is_empty()
                && ports[n as usize].is_empty()
                && wiring.is_empty()
            {
                // A supply net with nothing regular is only in `SPECIALNETS`.
                continue;
            }
            let name = self.net_name(id)?;
            names.add("net", &name)?;
            let mut line = format!(" - {name}");
            for p in conns {
                let inst = d.pins.inst.get(p.raw()).raw();
                let comp = escape(&self.inst_name(inst), "component", Pos::Comp)?;
                let pin = master_pin(d.name(*d.pins.port.get(p.raw())))?;
                let _ = write!(line, " ( {comp} {pin} )");
            }
            for p in &ports[n as usize] {
                let pn = bit_name(
                    d.name(*d.ports.name.get(p.raw())),
                    d.ports.bit_of(*p),
                    "port",
                    Pos::Plain,
                )?;
                let _ = write!(line, " ( PIN {pn} )");
            }
            line.push_str(&wiring);
            if let Some(u) = self.net_use(id) {
                let _ = write!(line, " + USE {}", u.keyword());
            }
            line.push_str(" ;");
            out.push(line);
        }
        Ok(out)
    }

    /// The `USE` written for `net`. The clock tree record, when there is one, decides what is a
    /// clock: its nets are `CLOCK`, and a `CLOCK` of the file on another net is `SIGNAL`. A net
    /// the file gave no use, and a net made after the read, has none.
    fn net_use(&self, net: NetId) -> Option<UseClass> {
        let stored = self.uses.and_then(|r| r.net(net));
        match &self.clocks {
            Some(c) if c.contains(&net.raw()) => Some(UseClass::Clock),
            Some(_) if stored == Some(UseClass::Clock) => Some(UseClass::Signal),
            _ => stored,
        }
    }

    fn blockages(&self) -> R<Vec<String>> {
        let t = &self.d.blockages;
        let mut out = Vec::new();
        for i in (0..t.len()).filter(|&i| *t.alive.get(i)) {
            let id = craft_core::id::BlockageId::new(i);
            let kind = *t.kind.get(i);
            let density = *t.max_density.get(i);
            let layer = t.layer_of(id);
            let head = match (kind, layer) {
                (BlockageKind::Routing, Some(l)) => {
                    format!(
                        "LAYER {}",
                        self.layer_name(l.raw(), "a blockage", Pos::BlockLayer)?
                    )
                }
                (BlockageKind::Routing, None) => {
                    return fail(DEF0210, "a routing blockage has no layer");
                }
                (_, Some(_)) => {
                    return fail(DEF0210, "a placement blockage has a layer");
                }
                (BlockageKind::Placement, None) => "PLACEMENT".to_owned(),
                (BlockageKind::PlacementSoft, None) if self.six => {
                    "PLACEMENT + SOFT 100".to_owned()
                }
                (BlockageKind::PlacementSoft, None) => "PLACEMENT + SOFT".to_owned(),
                (BlockageKind::PlacementPartial, None) => {
                    if !(0.0..=100.0).contains(&density) {
                        return fail(
                            DEF0210,
                            format!(
                                "a partial blockage has the density {density}, not in 0 to 100"
                            ),
                        );
                    }
                    format!("PLACEMENT + PARTIAL {density}")
                }
            };
            if kind != BlockageKind::PlacementPartial && density != 0.0 {
                return fail(DEF0210, "a blockage that is not partial has a density");
            }
            out.push(format!(" - {head} RECT {} ;", rect_text(*t.rect.get(i))));
        }
        Ok(out)
    }

    fn regions(&self) -> R<Vec<String>> {
        let d = self.d;
        let mut rects: Vec<Vec<Rect>> = vec![Vec::new(); d.regions.len() as usize];
        for i in (0..d.region_rects.len()).filter(|&i| *d.region_rects.alive.get(i)) {
            let r = *d.region_rects.region.get(i);
            if d.regions.is_alive(r) {
                rects[r.index()].push(*d.region_rects.rect.get(i));
            }
        }
        let mut names = Once::new();
        let mut out = Vec::new();
        for i in (0..d.regions.len()).filter(|&i| d.regions.is_alive(RegionId::new(i))) {
            let raw = d.name(*d.regions.name.get(i));
            names.add("region", raw)?;
            let name = escape(raw, "region", Pos::Plain)?;
            let kind = match d.regions.kind.get(i) {
                RegionKind::Fence => " + TYPE FENCE",
                RegionKind::Guide => " + TYPE GUIDE",
                RegionKind::Inclusive => "",
                RegionKind::Plain => {
                    return fail(
                        DEF0206,
                        format!(
                            "region `{raw}` has no placement rule; a DEF region without TYPE is an inclusive region"
                        ),
                    );
                }
            };
            if rects[i as usize].is_empty() {
                return fail(DEF0206, format!("region `{raw}` has no rectangle"));
            }
            let rs: Vec<String> = rects[i as usize].iter().map(|r| rect_text(*r)).collect();
            out.push(format!(" - {name} {}{kind} ;", rs.join(" ")));
        }
        Ok(out)
    }

    fn groups(&self) -> R<Vec<String>> {
        let d = self.d;
        let mut members: Vec<Vec<InstId>> = vec![Vec::new(); d.groups.len() as usize];
        for i in (0..d.insts.len()).filter(|&i| *d.insts.alive.get(i)) {
            let inst = InstId::new(i);
            if let Some(g) = d.insts.group_of(inst) {
                if g.index() >= members.len() || !*d.groups.alive.get(g.raw()) {
                    return fail(
                        DEF0210,
                        format!(
                            "instance `{}` is in a group that is not live",
                            self.inst_name(i)
                        ),
                    );
                }
                members[g.index()].push(inst);
            }
        }
        let mut names = Once::new();
        let mut out = Vec::new();
        for i in (0..d.groups.len()).filter(|&i| *d.groups.alive.get(i)) {
            let raw = d.name(*d.groups.name.get(i));
            names.add("group", raw)?;
            let name = escape(raw, "group", Pos::Plain)?;
            let mut list = Vec::new();
            for m in &members[i as usize] {
                list.push(escape(&self.inst_name(m.raw()), "component", Pos::Member)?);
            }
            let mut line = format!(" - {name}");
            if !list.is_empty() {
                if self.six {
                    let _ = write!(line, " + COMPONENTS {}", list.join(" "));
                } else {
                    let _ = write!(line, " {}", list.join(" "));
                }
            }
            if let Some(r) = d.groups.region_of(GroupId::new(i)) {
                if !d.regions.is_alive(r) {
                    return fail(
                        DEF0210,
                        format!("group `{raw}` names a region that is not live"),
                    );
                }
                let rn = escape(d.name(*d.regions.name.get(r.raw())), "region", Pos::Plain)?;
                let _ = write!(line, " + REGION {rn}");
            }
            line.push_str(" ;");
            out.push(line);
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use craft_core::id::{InstId, IoPinId, NetId, PortId};
    use craft_db::{BusKind, Db, PlaceStatus, RegionKind};
    use proptest::prelude::*;

    use super::*;
    use crate::codes::{DEF0107, DEF0146, DEF0203, DEF0208, DEF0217, DEF0218, DEF0223};
    use crate::def::load::LoadOptions;
    use crate::def::model::{DefScanChain, ScanItem};
    use craft_api::diag::Severity;
    use sc_def::codes::{DEF0008, DEF0013};

    fn pt(x: i32, y: i32) -> Point {
        Point { x, y }
    }
    use crate::def::load::tests::{HEAD, db_with_libs, opts, parse};
    use crate::def::{WRITTEN, load, read};

    /// A design with every feature the writer emits. Units are 1000 per micron, the library
    /// has 2000, so the loader doubles every number.
    const RICH: &str = "VERSION 5.8 ;
DIVIDERCHAR \"/\" ;
BUSBITCHARS \"[]\" ;
DESIGN top ;
UNITS DISTANCE MICRONS 1000 ;
DIEAREA ( 0 0 ) ( 30000 20000 ) ;
ROW r0 core 0 0 N DO 10 BY 1 STEP 230 0 ;
ROW r1 core 0 1360 FS DO 10 BY 1 STEP 230 0 ;
ROW rv core 5000 0 W DO 1 BY 3 STEP 0 1360 ;
ROW r3 core 0 6000 E ;
TRACKS X 100 DO 50 STEP 340 LAYER M1 ;
TRACKS Y 170 DO 20 STEP 340 LAYER M1 M2 ;
TRACKS X 200 DO 5 STEP 340 MASK 2 SAMEMASK LAYER M2 ;
GCELLGRID X 0 DO 4 STEP 10000 ;
GCELLGRID Y 0 DO 3 STEP 10000 ;
VIAS 2 ;
 - VFIX + RECT M1 ( -100 -100 ) ( 100 100 ) + RECT V12 + MASK 2 ( -50 -50 ) ( 50 50 )
   + RECT M2 ( -100 -100 ) ( 100 100 ) ;
 - VGEN + VIARULE GEN12 + CUTSIZE 100 100 + LAYERS M1 V12 M2 + CUTSPACING 100 100
   + ENCLOSURE 10 20 30 40 + ROWCOL 1 2 + ORIGIN 0 0 + OFFSET 0 0 0 0 + PATTERN 1_C ;
END VIAS
COMPONENTS 12 ;
 - u1 BUF + PLACED ( 1000 2720 ) FS ;
 - u2 INV + FIXED ( 3000 0 ) N ;
 - u3 BUF + COVER ( 5000 0 ) W ;
 - u4 INV + UNPLACED ;
 - top/sub\\[1\\] BUF + PLACED ( 7000 0 ) N ;
 - o0 FILL + PLACED ( 0 100 ) S ;
 - o1 FILL + PLACED ( 0 200 ) E ;
 - o2 FILL + PLACED ( 0 300 ) FN ;
 - o3 FILL + PLACED ( 0 400 ) FS ;
 - o4 FILL + PLACED ( 0 500 ) FE ;
 - o5 FILL + PLACED ( 0 600 ) FW ;
 - o6 FILL + FIXED ( 0 700 ) W ;
END COMPONENTS
PINS 6 ;
 - a + NET n1 + DIRECTION INPUT + LAYER M2 ( -50 0 ) ( 50 100 ) + PLACED ( 500 0 ) N ;
 - y + NET n2 + DIRECTION OUTPUT + LAYER M2 ( 0 0 ) ( 100 100 ) + FIXED ( 900 9900 ) S ;
 - b[0] + NET d[0] + DIRECTION INOUT + LAYER M1 ( 0 0 ) ( 60 60 ) + COVER ( 100 100 ) E ;
 - c + NET n3 + DIRECTION INPUT ;
 - e + NET n4 + DIRECTION FEEDTHRU + LAYER M1 ( 0 0 ) ( 40 40 ) ;
 - m + NET n3 + DIRECTION INPUT
   + PORT + LAYER M1 ( -10 0 ) ( 10 10 ) + LAYER M2 ( 5 5 ) ( 20 20 ) + FIXED ( 300 300 ) N
   + PORT + LAYER M1 ( 0 0 ) ( 10 10 ) + PLACED ( 600 600 ) S ;
END PINS
SPECIALNETS 1 ;
 - n5 + ROUTED M1 200 + SHAPE STRIPE ( 0 100 ) ( 2000 100 ) VGEN NEW M2 200 ( 2000 100 50 ) MASK 1 ( 2000 900 )
   + FIXED + SHAPE FOLLOWPIN + MASK 2 + RECT M1 ( 0 0 ) ( 100 50 )
   + COVER + MASK 102 + VIA VIA12 FS ( 100 100 ) ( 200 200 )
   + ROUTED M2 0 ( 3000 3000 ) MASK 10 VFIX DO 2 BY 2 STEP 500 500 ;
END SPECIALNETS
NETS 8 ;
 - n1 ( PIN a ) ( u1 A ) ( u2 A )
   + ROUTED M1 ( 100 100 ) MASK 2 ( 1000 100 0 ) ( 1000 500 ) MASK 121 VIA12 ( 1000 800 )
     NEW M1 ( 50 50 ) MASK 1 RECT ( -10 -10 10 10 ) VIRTUAL ( 50 300 )
   + FIXED M2 ( 0 0 ) ( 0 900 )
   + COVER M1 ( 5 5 ) ( 5 15 ) ;
 - n2 ( u1 Y ) ( PIN y ) ;
 - d[0] ( PIN b[0] ) ( u3 A ) ;
 - d[1] ( u3 Y ) ;
 - s\\[0\\] ( u2 Y ) ( top/sub\\[1\\] A ) ;
 - n3 ( PIN c ) ;
 - n4 ( PIN e ) ;
 - n5 ;
END NETS
BLOCKAGES 5 ;
 - LAYER M1 RECT ( 0 0 ) ( 100 100 ) RECT ( 200 200 ) ( 300 300 ) ;
 - PLACEMENT RECT ( 0 0 ) ( 1000 1000 ) ;
 - PLACEMENT + SOFT RECT ( 2000 0 ) ( 3000 1000 ) ;
 - PLACEMENT + PARTIAL 37.5 RECT ( 4000 0 ) ( 5000 1000 ) ;
 - LAYER M2 RECT ( 10 10 ) ( 5 5 ) ;
END BLOCKAGES
REGIONS 3 ;
 - rf ( 0 0 ) ( 2000 2000 ) ( 3000 3000 ) ( 4000 4000 ) + TYPE FENCE ;
 - rg ( 100 100 ) ( 500 500 ) + TYPE GUIDE ;
 - ri ( 600 600 ) ( 900 900 ) ;
END REGIONS
GROUPS 4 ;
 - g1 u1 u2 + REGION rf ;
 - g2 u3 u4 + REGION rg ;
 - g3 top/sub\\[1\\] ;
 - g4 ;
END GROUPS
END DESIGN
";

    /// `RICH` with pins that DEF 6.0 keeps exactly: placed pins are upright with a shape that
    /// starts at the origin, and unplaced pins have no shape.
    fn upright() -> String {
        let a = RICH.find("PINS 6 ;").unwrap();
        let b = RICH.find("END PINS\n").unwrap();
        let pins = "PINS 6 ;
 - a + NET n1 + DIRECTION INPUT + LAYER M2 ( 0 0 ) ( 50 100 ) + PLACED ( 500 0 ) N ;
 - y + NET n2 + DIRECTION OUTPUT + LAYER M2 ( 0 0 ) ( 100 100 ) + FIXED ( 900 9900 ) N ;
 - b[0] + NET d[0] + DIRECTION INOUT + LAYER M1 ( 0 0 ) ( 60 60 ) + FIXED ( 100 100 ) N ;
 - c + NET n3 + DIRECTION INPUT ;
 - e + NET n4 + DIRECTION INOUT ;
 - m + NET n3 + DIRECTION INPUT + PORT + LAYER M1 ( 0 10 ) ( 10 20 ) + LAYER M2 ( 5 0 ) ( 20 20 ) + FIXED ( 300 300 ) N + PORT + LAYER M1 ( 0 0 ) ( 10 10 ) + PLACED ( 600 600 ) N ;
";
        format!("{}{pins}{}", &RICH[..a], &RICH[b..])
    }

    fn build(src: &str) -> Db {
        let mut db = db_with_libs();
        let mut txn = db.begin();
        load(&mut parse(src), opts(), &mut txn).unwrap_or_else(|d| panic!("{d:#?}"));
        let _ = txn.commit("def");
        db
    }

    fn design(db: &Db) -> Design {
        db.snapshot().design
    }

    fn output(db: &Db, v: Version) -> Written {
        write(&design(db), v, None).unwrap_or_else(|d| panic!("{d:#?}"))
    }

    fn written(db: &Db, v: Version) -> String {
        output(db, v).text
    }

    fn written_scan(db: &Db, v: Version, scan: Option<&ScanChains>) -> String {
        write(&design(db), v, scan)
            .unwrap_or_else(|d| panic!("{d:#?}"))
            .text
    }

    fn item(comp: &str, i: Option<&str>, o: Option<&str>, bits: Option<u32>) -> ScanItem {
        ScanItem {
            comp: comp.into(),
            in_pin: i.map(Into::into),
            out_pin: o.map(Into::into),
            bits,
        }
    }

    #[allow(clippy::unnecessary_wraps, reason = "reads like the model fields")]
    fn some(s: &str) -> Option<String> {
        Some(s.to_owned())
    }

    /// Chains that use every construct the writer emits: a partition with `MAXBITS`, one without,
    /// common pins (both, one, none), a start on an I/O pin and on a component, floating and
    /// ordered lists with every pin and `BITS`, an escaped name and a bus bit pin.
    fn sample_chains() -> ScanChains {
        ScanChains {
            chains: vec![
                DefScanChain {
                    name: "chain0".into(),
                    partition: Some(("clk_rise".into(), Some(12))),
                    common: Some((some("SI"), some("SO"))),
                    start: ("PIN".into(), some("scan_in")),
                    floating: vec![
                        item("u1", None, None, None),
                        item("top/sub[1]", Some("SD"), Some("Q[2]"), Some(4)),
                    ],
                    ordered: vec![
                        vec![
                            item("m1", Some("A"), Some("X"), Some(0)),
                            item("f1", Some("SD"), Some("Q"), None),
                        ],
                        vec![
                            item("f2", None, None, None),
                            item("f3", None, Some("Q"), None),
                        ],
                    ],
                    stop: ("PIN".into(), some("scan_out")),
                },
                DefScanChain {
                    name: "chain1".into(),
                    partition: Some(("clk_fall".into(), None)),
                    common: Some((some("SI"), None)),
                    start: ("u2".into(), some("Q")),
                    floating: vec![],
                    ordered: vec![],
                    stop: ("u3".into(), None),
                },
                DefScanChain {
                    name: "chain2".into(),
                    partition: None,
                    common: Some((None, None)),
                    start: ("u4".into(), None),
                    floating: vec![item("u5", Some("D"), None, None)],
                    ordered: vec![],
                    stop: ("PIN".into(), some("so2")),
                },
            ],
        }
    }

    #[test]
    fn scanchains_round_trip() {
        let chains = sample_chains();
        for v in [Version::V5_8, Version::V6_0] {
            let db = build(&rich_for(v));
            let text = written_scan(&db, v, Some(&chains));
            let (def, diags) =
                read::read(text.as_bytes(), "w.def").unwrap_or_else(|d| panic!("{d:#?}\n{text}"));
            assert_eq!(def.scan_chains.as_ref(), Some(&chains), "{text}");
            // Nothing of the section is ignored, and no version warning.
            assert!(diags.iter().all(|d| d.code() != DEF0008), "{diags:#?}");
            assert!(
                diags
                    .iter()
                    .filter(|d| d.code() == sc_def::codes::DEF0003)
                    .all(|d| d.payload["context"] != "SCANCHAINS"),
                "{diags:#?}"
            );
            // Writing what was read gives the same text.
            assert_eq!(written_scan(&db, v, def.scan_chains.as_ref()), text);
        }
    }

    #[test]
    fn scanchains_text_is_canonical() {
        let chains = ScanChains {
            chains: vec![DefScanChain {
                name: "c0".into(),
                partition: Some(("p".into(), Some(8))),
                common: Some((some("SI"), some("SO"))),
                start: ("PIN".into(), some("si")),
                floating: vec![item("u[1]", Some("SD"), None, Some(2))],
                ordered: vec![vec![
                    item("a", None, None, None),
                    item("b", None, Some("Q"), None),
                ]],
                stop: ("z".into(), some("D")),
            }],
        };
        let db = build(RICH);
        let text = written_scan(&db, Version::V5_8, Some(&chains));
        let want = "SCANCHAINS 1 ;
 - c0
   + PARTITION p MAXBITS 8
   + COMMONSCANPINS ( IN SI ) ( OUT SO )
   + START PIN si
   + FLOATING
     u\\[1\\] ( IN SD ) ( BITS 2 )
   + ORDERED
     a
     b ( OUT Q )
   + STOP z D ;
END SCANCHAINS
";
        let at = text.find("SCANCHAINS 1 ;").unwrap();
        // After `NETS` and before `GROUPS`.
        assert!(text[..at].contains("END NETS\n"), "{text}");
        assert_eq!(&text[at..][..want.len()], want, "{text}");
        assert!(text[at + want.len()..].starts_with("\nGROUPS"), "{text}");
    }

    #[test]
    fn no_scanchains_section_writes_none() {
        let db = build(RICH);
        for v in [Version::V5_8, Version::V6_0] {
            let none = written_scan(&db, v, None);
            assert!(!none.contains("SCANCHAINS"), "{none}");
            // No chain is no section, and `None` leaves the text as it was.
            assert_eq!(written_scan(&db, v, Some(&ScanChains::default())), none);
            let (def, _) = read::read(none.as_bytes(), "w.def").unwrap();
            assert_eq!(def.scan_chains, None);
        }
    }

    #[test]
    fn scanchain_writer_errors_have_their_codes() {
        let db = build(RICH);
        let one = |c: DefScanChain| ScanChains { chains: vec![c] };
        let base = sample_chains().chains.swap_remove(1);
        let err = |s: &ScanChains| {
            write(&design(&db), Version::V5_8, Some(s)).expect_err("expected an error")
        };
        // Two chains with one name.
        let e = err(&ScanChains {
            chains: vec![base.clone(), base.clone()],
        });
        assert_eq!(e.code(), DEF0223);
        assert!(
            e.message.contains("two scan chains are named `chain1`"),
            "{}",
            e.message
        );
        // Names DEF cannot hold.
        let mut c = base.clone();
        c.name = "a b".into();
        assert_eq!(err(&one(c)).code(), DEF0203);
        let mut c = base.clone();
        c.start.0 = String::new();
        assert_eq!(err(&one(c)).code(), DEF0203);
        let mut c = base;
        c.floating = vec![item("u1", Some("S;D"), None, None)];
        let e = err(&one(c));
        assert_eq!(e.code(), DEF0203);
        assert!(e.message.contains("pin name `S;D`"), "{}", e.message);
    }

    fn error(db: &Db, v: Version) -> Diagnostic {
        write(&design(db), v, None).expect_err("expected an error")
    }

    fn note_codes(db: &Db, v: Version) -> Vec<String> {
        output(db, v)
            .notes
            .iter()
            .map(|n| n.code().as_str().to_owned())
            .collect()
    }

    /// Writes, reads and loads; returns the text and the new database. The read and the load
    /// give no note but the one for a region without `TYPE`, and the warning about tracks that are not
    /// on the pitch of the made-up library.
    fn round(db: &Db, v: Version) -> (String, Db) {
        let text = written(db, v);
        let (mut def, mut diags) =
            read::read(text.as_bytes(), "w.def").unwrap_or_else(|d| panic!("{d:#?}\n{text}"));
        let mut db2 = db_with_libs();
        let mut txn = db2.begin();
        let (_, more) =
            load(&mut def, opts(), &mut txn).unwrap_or_else(|d| panic!("{d:#?}\n{text}"));
        let _ = txn.commit("def");
        diags.extend(more);
        assert!(
            diags.iter().all(|d| d.code() != DEF0008),
            "{diags:#?}\n{text}"
        );
        let known = [DEF0013, crate::codes::DEF0154];
        let unexpected: Vec<_> = diags.iter().filter(|d| !known.contains(d.code())).collect();
        assert!(unexpected.is_empty(), "{unexpected:#?}\n{text}");
        (text, db2)
    }

    fn assert_same(a: &Db, b: &Db, text: &str) {
        assert!(design(a).content_eq(&design(b)), "{text}");
    }

    #[test]
    fn a_bus_bit_of_a_master_pin_is_written_as_a_bus_bit() {
        assert_eq!(master_pin("wdata_i[111]").unwrap(), "wdata_i[111]");
        assert_eq!(master_pin("A").unwrap(), "A");
        // The base keeps its escapes; brackets that are no bus bit are escaped.
        assert_eq!(master_pin("a[1][2]").unwrap(), "a\\[1\\][2]");
        assert_eq!(master_pin("a[x]").unwrap(), "a\\[x\\]");
        assert_eq!(master_pin("a[]").unwrap(), "a\\[\\]");
        assert_eq!(master_pin("[3]").unwrap(), "\\[3\\]");
    }

    #[test]
    fn write_is_stable() {
        let db = build(RICH);
        for v in [Version::V5_8, Version::V6_0] {
            let (first, db2) = round(&db, v);
            let second = written(&db2, v);
            assert_eq!(first, second, "{v:?}");
        }
    }

    #[test]
    fn sections_follow_the_reference_order() {
        let text = written(&build(RICH), Version::V5_8);
        let at = |s: &str| text.find(s).unwrap_or_else(|| panic!("{s}\n{text}"));
        let order = [
            "DIEAREA",
            "ROW ",
            "TRACKS",
            "REGIONS",
            "COMPONENTS",
            "PINS",
            "BLOCKAGES",
            "NETS",
            "GROUPS",
        ];
        let places: Vec<usize> = order.iter().map(|s| at(s)).collect();
        assert!(places.windows(2).all(|w| w[0] < w[1]), "{places:?}");
    }

    #[test]
    fn round_trip_physical() {
        let db = build(RICH);
        let (text, db2) = round(&db, Version::V5_8);
        assert_same(&db, &db2, &text);
        // The structure survived, not only the equality: this is not an empty design.
        let d = design(&db2);
        assert_eq!(d.rows.len(), 4);
        assert_eq!(d.tracks.len(), 4);
        assert!(
            text.contains("DO 5 STEP 680 MASK 2 SAMEMASK LAYER M2 ;"),
            "{text}"
        );
        assert_eq!(d.blockages.len(), 6);
        assert_eq!(d.regions.len(), 3);
        assert_eq!(d.groups.len(), 4);
        // Pin `m` has two ports, with two shapes and one: one I/O pin per shape.
        assert_eq!(d.io_pins.len(), 8);
        assert_eq!(output(&db, Version::V5_8).notes.len(), 0);
    }

    #[test]
    fn round_trip_names() {
        let db = build(RICH);
        let (text, db2) = round(&db, Version::V5_8);
        assert!(text.contains("d[0]") && text.contains("d[1]"), "{text}");
        assert!(text.contains("s\\[0\\]"), "{text}");
        assert!(text.contains("top/sub\\[1\\]"), "{text}");
        assert_same(&db, &db2, &text);
        let d = design(&db2);
        let names: BTreeSet<String> = (0..d.nets.len())
            .map(|i| {
                let n = d.net_name(i).into_owned();
                match d.nets.bit_of(NetId::new(i)) {
                    Some(b) => craft_core::names::bus_bit_name(&n, b),
                    None => n,
                }
            })
            .collect();
        assert!(
            names.contains("s[0]") && names.contains("d[1]"),
            "{names:?}"
        );
    }

    #[test]
    fn a_net_with_a_negative_bus_bit_round_trips() {
        let src = RICH.replace("- d[1] ( u3 Y ) ;", "- i60/n0[-1] ( u3 Y ) ( u4 A ) ;");
        let db = build(&src);
        let (text, db2) = round(&db, Version::V5_8);
        assert!(text.contains(" - i60/n0[-1] ( u3 Y ) ( u4 A )"), "{text}");
        assert_same(&db, &db2, &text);
        let d = design(&db2);
        let found: Vec<(String, Option<i32>)> = (0..d.nets.len())
            .filter(|&i| d.net_name(i) == "i60/n0")
            .map(|i| (d.net_name(i).into_owned(), d.nets.bit_of(NetId::new(i))))
            .collect();
        assert_eq!(found, [("i60/n0".to_owned(), Some(-1))]);
        assert_eq!(text, written(&db2, Version::V5_8));
    }

    #[test]
    fn names_are_escaped() {
        let mut db = build(RICH);
        let top = design(&db).top.unwrap();
        let mut txn = db.begin();
        for n in [
            "#hash",
            "-",
            "+",
            "(",
            "a*b",
            "back\\slash",
            "\"q",
            "MUSTJOIN",
            "PIN",
            "p%c",
        ] {
            txn.add_net(craft_db::ROOT_SCOPE, n, top).unwrap();
        }
        // A component named like the keyword of a connection.
        let buf = txn.design().libs.as_ref().unwrap().cell("BUF").unwrap();
        let inst = txn
            .add_inst(craft_db::ROOT_SCOPE, "PIN", top, MasterRef::LibCell(buf))
            .unwrap();
        let net = txn.add_net(craft_db::ROOT_SCOPE, "on_pin", top).unwrap();
        let a = txn.add_pin(inst, "A").unwrap();
        txn.add_pin(inst, "Y").unwrap();
        txn.connect(a, Some(net)).unwrap();
        let g = txn.add_group("gp", None).unwrap();
        txn.set_inst_group(inst, Some(g)).unwrap();
        let star = txn
            .add_inst(craft_db::ROOT_SCOPE, "s%r", top, MasterRef::LibCell(buf))
            .unwrap();
        txn.add_pin(star, "A").unwrap();
        txn.add_pin(star, "Y").unwrap();
        txn.set_inst_group(star, Some(g)).unwrap();
        let _ = txn.commit("names");
        for v in [Version::V5_8, Version::V6_0] {
            let (text, db2) = round(&db, v);
            assert!(text.contains("\\#hash"), "{text}");
            assert!(text.contains("- \\- ;"), "{text}");
            assert!(text.contains("- \\+ ;"), "{text}");
            assert!(text.contains("- \\( ;"), "{text}");
            assert!(text.contains("a\\*b"), "{text}");
            assert!(text.contains("back\\\\slash"), "{text}");
            assert!(text.contains("- \\MUSTJOIN ;"), "{text}");
            assert!(text.contains("( \\PIN A )"), "{text}");
            assert!(text.contains(" PIN s\\%r ;"), "{text}");
            if v == Version::V5_8 {
                assert_same(&db, &db2, &text);
            }
        }
    }

    #[test]
    fn keywords_in_layer_lists_are_escaped() {
        assert_eq!(escape("DO", "layer", Pos::TrackLayer).unwrap(), "\\DO");
        assert_eq!(escape("DO", "layer", Pos::BlockLayer).unwrap(), "DO");
        assert_eq!(escape("RECT", "layer", Pos::BlockLayer).unwrap(), "\\RECT");
        assert_eq!(escape("a/b", "net", Pos::Net).unwrap(), "a/b");
        // The reader takes the escaped words as names.
        let src = format!(
            "{HEAD}TRACKS X 0 DO 5 STEP 10 LAYER \\DO M2 ;\nBLOCKAGES 1 ;\n - LAYER \\RECT RECT ( 0 0 ) ( 1 1 ) ;\nEND BLOCKAGES\nEND DESIGN\n"
        );
        let (def, _) = read::read(src.as_bytes(), "t.def").unwrap();
        let layers: Vec<_> = def.tracks[0]
            .layers
            .iter()
            .map(|l| l.value.as_str())
            .collect();
        assert_eq!(layers, ["DO", "M2"]);
        assert_eq!(def.blockages[0].layer.as_ref().unwrap().value, "RECT");
    }

    #[test]
    fn writes_6_0() {
        let db = build(RICH);
        let (text, db2) = round(&db, Version::V6_0);
        assert!(text.starts_with("VERSION 6.0 ;\n"), "{text}");
        // Pin `a`: shape ( -100 0 ) ( 100 200 ) at ( 1000 0 ) N, written as absolute.
        assert!(
            text.contains("+ LAYER M2 ( 900 0 ) ( 1100 200 ) + PLACED ;"),
            "{text}"
        );
        assert!(text.contains("+ COMPONENTS u1 u2"), "{text}");
        assert!(text.contains("+ SOFT 100"), "{text}");
        // The unplaced pin `e` has no shape in the text (6.0 shapes are absolute).
        assert!(text.contains(" - e + NET n4 + DIRECTION INOUT ;"), "{text}");
        assert_eq!(note_codes(&db, Version::V6_0), ["DEF0215", "DEF0216"]);
        // The absolute shape of every placed pin is kept.
        let (a, b) = (design(&db), design(&db2));
        for i in 0..a.io_pins.len() {
            let id = IoPinId::new(i);
            if *a.io_pins.status.get(i) == PlaceStatus::Unplaced {
                continue;
            }
            assert_eq!(a.io_pins.layer_of(id), b.io_pins.layer_of(id));
            if a.io_pins.layer_of(id).is_some() {
                let abs = |d: &Design| {
                    let at = *d.io_pins.at.get(i);
                    let s = *d.io_pins.shape.get(i);
                    let r = rotate(s, *d.io_pins.orient.get(i)).unwrap();
                    (r.lo.x + at.x, r.lo.y + at.y, r.hi.x + at.x, r.hi.y + at.y)
                };
                assert_eq!(abs(&a), abs(&b), "pin {i}");
            }
        }
    }

    /// The I/O pins of each port, in ID order: layer, shape, point, orientation and status.
    #[allow(clippy::type_complexity, reason = "a test view of the table")]
    fn io_pins_by_port(db: &Db) -> Vec<Vec<(Option<u32>, Rect, Point, Orient, PlaceStatus)>> {
        let d = design(db);
        (0..d.ports.len())
            .map(|p| {
                d.io_pins_of(PortId::new(p))
                    .into_iter()
                    .map(|io| {
                        let r = io.raw();
                        (
                            d.io_pins.layer_of(io).map(craft_core::id::LayerId::raw),
                            *d.io_pins.shape.get(r),
                            *d.io_pins.at.get(r),
                            *d.io_pins.orient.get(r),
                            *d.io_pins.status.get(r),
                        )
                    })
                    .collect()
            })
            .collect()
    }

    #[test]
    fn several_io_pins_of_a_port_are_written_as_ports() {
        let db = build(RICH);
        let text = written(&db, Version::V5_8);
        assert!(
            text.contains(
                " - m + NET n3 + DIRECTION INPUT + PORT + LAYER M1 ( -20 0 ) ( 20 20 ) + LAYER M2 ( 10 10 ) ( 40 40 ) + FIXED ( 600 600 ) N + PORT + LAYER M1 ( 0 0 ) ( 20 20 ) + PLACED ( 1200 1200 ) S ;"
            ),
            "{text}"
        );
        // A pin of one port is written without `+ PORT`.
        assert!(
            text.contains(" - a + NET n1 + DIRECTION INPUT + LAYER M2"),
            "{text}"
        );
        // DEF 6.0: absolute shapes, the bare status after them.
        let six = written(&build(&upright()), Version::V6_0);
        assert!(
            six.contains(
                " - m + NET n3 + DIRECTION INPUT + PORT + LAYER M1 ( 600 620 ) ( 620 640 ) + LAYER M2 ( 610 600 ) ( 640 640 ) + FIXED + PORT + LAYER M1 ( 1200 1200 ) ( 1220 1220 ) + PLACED ;"
            ),
            "{six}"
        );
        // A second I/O pin without a shape, unplaced, is a port of its own: an empty one.
        let mut db = build(RICH);
        let mut txn = db.begin();
        txn.add_io_pin(PortId::new(0)).unwrap();
        let _ = txn.commit("edit");
        let (text, db2) = round(&db, Version::V5_8);
        assert!(
            text.contains(
                " - a + NET n1 + DIRECTION INPUT + PORT + LAYER M2 ( -100 0 ) ( 100 200 ) + PLACED ( 1000 0 ) N + PORT ;"
            ),
            "{text}"
        );
        // The I/O pin added last comes back in the order of its port, so the IDs differ.
        assert_eq!(io_pins_by_port(&db), io_pins_by_port(&db2), "{text}");
        assert_eq!(io_pins_by_port(&db)[0].len(), 2);
        // Two I/O pins with shapes, one status and one point are one DEF port, and read back
        // as the same two I/O pins.
        let mut db = build(RICH);
        let mut txn = db.begin();
        let io = txn.add_io_pin(PortId::new(0)).unwrap();
        let m1 = txn.design().libs.as_ref().unwrap().layer("M1").unwrap();
        let r = Rect {
            lo: Point { x: 0, y: 0 },
            hi: Point { x: 7, y: 7 },
        };
        txn.set_io_pin_shape(io, Some(m1), r).unwrap();
        txn.place_io_pin(io, Point { x: 1000, y: 0 }, Orient::N, PlaceStatus::Placed)
            .unwrap();
        let _ = txn.commit("edit");
        let (text, db2) = round(&db, Version::V5_8);
        assert!(
            text.contains(
                " - a + NET n1 + DIRECTION INPUT + LAYER M2 ( -100 0 ) ( 100 200 ) + LAYER M1 ( 0 0 ) ( 7 7 ) + PLACED ( 1000 0 ) N ;"
            ),
            "{text}"
        );
        assert_eq!(io_pins_by_port(&db), io_pins_by_port(&db2), "{text}");
    }

    #[test]
    fn six_oh_round_trip_is_exact_for_upright_pins() {
        let db = build(&upright());
        let (text, db2) = round(&db, Version::V6_0);
        assert_same(&db, &db2, &text);
        assert_eq!(output(&db, Version::V6_0).notes.len(), 0);
    }

    #[test]
    fn rotation_table() {
        let r = Rect {
            lo: Point { x: 1, y: 2 },
            hi: Point { x: 5, y: 9 },
        };
        let got = |o| {
            let r = rotate(r, o).unwrap();
            (r.lo.x, r.lo.y, r.hi.x, r.hi.y)
        };
        assert_eq!(got(Orient::N), (1, 2, 5, 9));
        assert_eq!(got(Orient::S), (-5, -9, -1, -2));
        assert_eq!(got(Orient::W), (-9, 1, -2, 5));
        assert_eq!(got(Orient::E), (2, -5, 9, -1));
        assert_eq!(got(Orient::FN), (-5, 2, -1, 9));
        assert_eq!(got(Orient::FS), (1, -9, 5, -2));
        assert_eq!(got(Orient::FW), (2, 1, 9, 5));
        assert_eq!(got(Orient::FE), (-9, -5, -2, -1));
    }

    #[test]
    fn rejects_hierarchy() {
        let mut db = build(RICH);
        let mut txn = db.begin();
        txn.add_module("sub");
        let _ = txn.commit("sub");
        assert_eq!(error(&db, Version::V5_8).code(), DEF0201);
        // An instance of a module is not flat either, even when the module is the top.
        let mut db = build(RICH);
        let top = design(&db).top.unwrap();
        let mut txn = db.begin();
        txn.add_inst(craft_db::ROOT_SCOPE, "h", top, MasterRef::Module(top))
            .unwrap();
        let _ = txn.commit("h");
        assert_eq!(error(&db, Version::V5_8).code(), DEF0201);
    }

    fn net_named(db: &Db, name: &str) -> NetId {
        let d = design(db);
        (0..d.nets.len())
            .find(|&i| d.net_name(i) == name)
            .map(NetId::new)
            .unwrap()
    }

    #[test]
    fn clock_nets_are_written_with_use_clock() {
        let db = build(RICH);
        let d = design(&db);
        let n3 = net_named(&db, "n3");
        let go = |nets: &[NetId]| {
            write_opts(
                &d,
                Version::V5_8,
                &[],
                WriteOptions {
                    clock_nets: Some(nets),
                    ..WriteOptions::default()
                },
                None,
            )
        };
        let plain = go(&[]).unwrap().text;
        assert!(!plain.contains("USE CLOCK"), "{plain}");
        let text = go(&[n3]).unwrap().text;
        let lines: Vec<&str> = text.lines().filter(|l| l.contains("USE CLOCK")).collect();
        assert_eq!(lines.len(), 1, "{text}");
        assert!(lines[0].starts_with(" - n3 ") && lines[0].ends_with(" + USE CLOCK ;"));
        // Only that line differs from the plain text.
        assert_eq!(text.replace(" + USE CLOCK ;", " ;"), plain);
        let e = go(&[NetId::new(d.nets.len())]).unwrap_err();
        assert_eq!(e.code(), DEF0224);
        assert!(
            e.message.contains("is not a live signal net"),
            "{}",
            e.message
        );
    }

    #[test]
    fn constant_net_pins_rejected() {
        let mut db = build(RICH);
        let n3 = net_named(&db, "n3");
        let mut txn = db.begin();
        txn.set_net_constant(n3, Some(true)).unwrap();
        let _ = txn.commit("const");
        // A port is on the net.
        assert_eq!(error(&db, Version::V5_8).code(), DEF0205);
        // A live instance pin on a constant net.
        let mut db = build(RICH);
        let d = design(&db);
        let top = d.top.unwrap();
        let u4 = (0..d.insts.len())
            .find(|&i| d.inst_name(i) == "u4")
            .map(InstId::new)
            .unwrap();
        let mut txn = db.begin();
        let c0 = txn.add_const_net(top, false).unwrap();
        let pin = *txn.design().pins_of(u4).first().unwrap();
        txn.connect(pin, Some(c0)).unwrap();
        let _ = txn.commit("tie");
        assert_eq!(error(&db, Version::V6_0).code(), DEF0205);
    }

    /// #147: an unplaced instance and I/O pin store one position and a one-site row stores
    /// no step, so the text loses nothing: no note, and reading it back gives an equal design.
    #[test]
    fn unplaced_objects_and_one_site_rows_round_trip() {
        let mut db = build(RICH);
        let d = design(&db);
        let u4 = (0..d.insts.len())
            .find(|&i| d.inst_name(i) == "u4")
            .map(InstId::new)
            .unwrap();
        let mut txn = db.begin();
        txn.place(u4, Point { x: 5, y: 5 }, Orient::S, PlaceStatus::Unplaced)
            .unwrap();
        txn.place_io_pin(
            IoPinId::new(3),
            Point { x: 7, y: 7 },
            Orient::E,
            PlaceStatus::Unplaced,
        )
        .unwrap();
        txn.add_row(
            "one",
            "core",
            Point { x: 0, y: 0 },
            Orient::N,
            1,
            Point { x: 5, y: 0 },
        );
        let _ = txn.commit("unplaced");
        let out = output(&db, Version::V5_8);
        assert!(out.notes.is_empty(), "{:?}", out.notes);
        assert!(
            out.text
                .contains("ROW one core 0 0 N DO 1 BY 1 STEP 460 0 ;"),
            "{}",
            out.text
        );
        let (_, back) = round(&db, Version::V5_8);
        assert!(design(&db).content_eq(&design(&back)));
        let b = design(&back);
        assert_eq!((*b.insts.x.get(u4.raw()), *b.insts.y.get(u4.raw())), (0, 0));
    }

    /// A design can have a die and no row: `io.read_def` with `unknown_site = "skip"` gives one
    /// when every row of its file names a site the library set lacks. The writer says that its
    /// file has no `ROW`, and the reader refuses that file.
    #[test]
    fn a_design_without_rows_is_written_with_a_warning() {
        let src = format!(
            "{HEAD}DIEAREA ( 0 0 ) ( 20000 10000 ) ;\nROW x1 nosite 0 0 N DO 10 BY 1 STEP 230 0 ;\nROW x2 nosite 0 1360 FS DO 10 BY 1 STEP 230 0 ;\nEND DESIGN\n"
        );
        let skip = LoadOptions {
            skip_unknown_site_rows: true,
            ..opts()
        };
        let mut db = db_with_libs();
        let mut txn = db.begin();
        let (_, diags) =
            load(&mut parse(&src), skip, &mut txn).unwrap_or_else(|d| panic!("{d:#?}"));
        let _ = txn.commit("def");
        assert_eq!(diags.len(), 1);
        assert_eq!(diags[0].code(), DEF0146);
        for v in [Version::V5_8, Version::V6_0] {
            let out = output(&db, v);
            assert!(!out.text.contains("ROW "), "{}", out.text);
            assert_eq!(out.notes.len(), 1, "{:?}", out.notes);
            let w = &out.notes[0];
            assert_eq!(w.code(), DEF0225);
            assert_eq!(w.severity(), Severity::Warning);
            assert_eq!(
                w.message,
                "the design has no row: the file has no ROW statement"
            );
            // The file is not one the reader takes: it has no row to make.
            let (mut def, _) = read::read(out.text.as_bytes(), "w.def").unwrap();
            let mut back = db_with_libs();
            let mut txn = back.begin();
            let e = load(&mut def, opts(), &mut txn).err().unwrap();
            assert_eq!(e.len(), 1, "{e:#?}");
            assert_eq!(e[0].code(), DEF0107);
        }
        // One row is enough: no warning.
        let mut txn = db.begin();
        txn.add_row(
            "r0",
            "core",
            Point { x: 0, y: 0 },
            Orient::N,
            10,
            Point { x: 230, y: 0 },
        );
        let _ = txn.commit("row");
        assert_eq!(note_codes(&db, Version::V5_8), [""; 0]);
        // A deleted row is no row.
        let mut txn = db.begin();
        txn.delete_row(craft_core::id::RowId::new(0)).unwrap();
        let _ = txn.commit("no row");
        assert_eq!(note_codes(&db, Version::V5_8), ["DEF0225"]);
    }

    #[test]
    fn notes_report_what_is_not_written() {
        let mut db = build(RICH);
        let d = design(&db);
        let top = d.top.unwrap();
        let mut txn = db.begin();
        // A constant net without connections.
        txn.add_const_net(top, false).unwrap();
        // A bus declaration.
        txn.add_bus(top, "d", 1, 0, BusKind::Net).unwrap();
        let _ = txn.commit("notes");
        let out = output(&db, Version::V5_8);
        assert!(!out.text.contains("<const0>"), "{}", out.text);
        let codes: Vec<_> = out.notes.iter().map(|n| n.code().as_str()).collect();
        assert_eq!(codes, ["DEF0211", "DEF0212"]);
        assert!(out.notes.iter().all(|n| n.payload["count"] == 1));
        assert!(out.notes.iter().all(|n| n.message.ends_with("(1 time)")));
    }

    #[test]
    #[allow(clippy::too_many_lines, reason = "one case per error code")]
    fn errors() {
        let db = build(RICH);
        assert_eq!(error(&db, Version::V5_7).code(), DEF0204);
        let top = design(&db).top.unwrap();
        let edit = |f: &dyn Fn(&mut craft_db::Txn<'_>)| {
            let mut db = build(RICH);
            let mut txn = db.begin();
            f(&mut txn);
            let _ = txn.commit("edit");
            db
        };
        let code = |db: &Db, v| error(db, v).code().clone();
        // No top module, no die area.
        assert_eq!(
            write(&Design::new(), Version::V5_8, None)
                .unwrap_err()
                .code(),
            DEF0207
        );
        let d = edit(&|t| t.set_die(None).unwrap());
        assert_eq!(code(&d, Version::V5_8), DEF0202);
        // Names that cannot be written.
        for bad in ["a b", "a;b", "a\tb", "caf\u{e9}", ""] {
            let d = edit(&|t| {
                t.add_net(craft_db::ROOT_SCOPE, bad, top).unwrap();
            });
            assert_eq!(code(&d, Version::V5_8), DEF0203, "{bad:?}");
        }
        // A region with no rule has no DEF form; a region without a rectangle neither.
        let d = edit(&|t| {
            let r = t.add_region("plain", RegionKind::Plain);
            t.add_region_rect(
                r,
                Rect {
                    lo: Point { x: 0, y: 0 },
                    hi: Point { x: 10, y: 10 },
                },
            )
            .unwrap();
        });
        assert_eq!(code(&d, Version::V5_8), DEF0206);
        let d = edit(&|t| {
            t.add_region("empty", RegionKind::Fence);
        });
        assert_eq!(code(&d, Version::V5_8), DEF0206);
        // A placed pin without a shape has no DEF form, in either version.
        let d = edit(&|t| {
            t.place_io_pin(
                IoPinId::new(3),
                Point { x: 10, y: 10 },
                Orient::N,
                PlaceStatus::Placed,
            )
            .unwrap();
        });
        assert_eq!(code(&d, Version::V5_8), DEF0206);
        assert_eq!(code(&d, Version::V6_0), DEF0206);
        // A wire narrower than its layer has no DEF 5.8 form.
        let d = edit(&|t| {
            let m1 = t.design().libs.as_ref().unwrap().layer("M1").unwrap();
            t.add_seg(craft_db::Seg::wire(
                NetId::new(0),
                m1,
                Point { x: 0, y: 0 },
                Point { x: 100, y: 0 },
                10,
            ))
            .unwrap();
        });
        assert_eq!(code(&d, Version::V5_8), DEF0217);
        // Rows: a step that is not along the row; a site the library lacks; no sites.
        let row = |name: &'static str, site: &'static str, n: u32, step: Point| {
            edit(&move |t| {
                t.add_row(name, site, Point { x: 0, y: 0 }, Orient::N, n, step);
            })
        };
        assert_eq!(
            code(
                &row("bad", "core", 3, Point { x: 10, y: 10 }),
                Version::V5_8
            ),
            DEF0206
        );
        assert_eq!(
            code(
                &row("bad", "nosite", 3, Point { x: 10, y: 0 }),
                Version::V5_8
            ),
            DEF0210
        );
        assert_eq!(
            code(&row("bad", "core", 0, Point { x: 10, y: 0 }), Version::V5_8),
            DEF0210
        );
        assert_eq!(
            code(&row("r0", "core", 3, Point { x: 10, y: 0 }), Version::V5_8),
            DEF0208
        );
        // Two components of one name.
        let d = edit(&|t| {
            let cell = t.design().libs.as_ref().unwrap().cell("BUF").unwrap();
            t.add_inst(craft_db::ROOT_SCOPE, "u1", top, MasterRef::LibCell(cell))
                .unwrap();
        });
        assert_eq!(code(&d, Version::V5_8), DEF0208);
        // A port without a net.
        let d = edit(&|t| {
            t.connect_port(PortId::new(0), None).unwrap();
        });
        assert_eq!(code(&d, Version::V5_8), DEF0206);
    }

    /// `RICH` with routing that only one version writes: `NOSHIELD` (5.8) or a wire that is
    /// not as wide as its layer (6.0).
    fn rich_for(v: Version) -> String {
        let extra = if v == Version::V5_8 {
            " + NOSHIELD M1 ( 0 0 ) ( 100 0 )"
        } else {
            " + ROUTED M1 ( 0 0 ) WIDTH 400 ( 100 0 )"
        };
        // DEF 6.0 keeps the pins exactly only when they are upright.
        let base = if v == Version::V5_8 {
            RICH.to_owned()
        } else {
            upright()
        };
        base.replacen(
            " - d[1] ( u3 Y ) ;",
            &format!(" - d[1] ( u3 Y ){extra} ;"),
            1,
        )
    }

    /// The routing round-trips in both versions: rows, order, extensions, kinds, statuses,
    /// shapes, via definitions and the gcell grid.
    #[test]
    fn round_trip_routing() {
        for v in [Version::V5_8, Version::V6_0] {
            let db = build(&rich_for(v));
            let d = design(&db);
            assert_eq!(d.via_defs.len(), 2);
            assert_eq!(d.gcell_grid.len(), 2);
            // Special: 2 paths and a rectangle; regular: 3 + 1 + 1 paths, a rectangle, a
            // virtual connection and the extra wire.
            assert_eq!(d.segs.len(), 3 + 7 + 1, "{v:?}");
            // Special: a VGEN, two VIA12 and a 2 by 2 array of VFIX; regular: one VIA12.
            assert_eq!(d.vias.len(), 1 + 2 + 4 + 1);
            let (text, db2) = round(&db, v);
            assert_same(&db, &db2, &text);
            // A second round gives the same text.
            assert_eq!(written(&db2, v), text);
        }
    }

    #[test]
    fn route_rows_follow_the_file() {
        use craft_db::{RouteKind, RouteShape, RouteStatus, SegForm, ViaRef};
        let db = build(&rich_for(Version::V5_8));
        let d = design(&db);
        let n5 = net_named(&db, "n5");
        let n1 = net_named(&db, "n1");
        // Net n1 comes before n5, so its rows come first, in file order.
        let rows: Vec<_> = (0..d.segs.len())
            .map(|i| d.segs.row(craft_core::id::SegId::new(i)))
            .collect();
        assert_eq!(rows[0].net, n1);
        assert_eq!(
            (rows[0].a, rows[0].b, rows[0].ext_a, rows[0].ext_b),
            (pt(200, 200), pt(2000, 200), None, Some(0))
        );
        assert_eq!((rows[1].ext_a, rows[1].ext_b), (Some(0), None));
        // After VIA12 the path is on M2.
        assert_eq!(
            d.libs.as_ref().unwrap().layers()[rows[2].layer.index()].name,
            "M2"
        );
        assert_eq!(rows[3].form, SegForm::Rect);
        assert_eq!((rows[3].a, rows[3].b), (pt(80, 80), pt(120, 120)));
        assert_eq!(rows[4].form, SegForm::Virtual);
        assert_eq!(rows[5].status, RouteStatus::Fixed);
        assert_eq!(rows[6].status, RouteStatus::Cover);
        let special: Vec<_> = rows.iter().filter(|r| r.net == n5).collect();
        assert!(special.iter().all(|r| r.kind == RouteKind::Special));
        assert_eq!(special[0].shape, RouteShape::Stripe);
        assert_eq!(special[0].width, 400);
        // The extension of the point after the via starts the next wire.
        assert_eq!(special[1].ext_a, Some(100));
        assert_eq!(special[2].form, SegForm::Rect);
        assert_eq!(special[2].shape, RouteShape::FollowPin);
        assert_eq!(special[2].status, RouteStatus::Fixed);
        let vias: Vec<_> = (0..d.vias.len())
            .map(|i| d.vias.row(craft_core::id::ViaId::new(i)))
            .collect();
        assert_eq!(vias[0].net, n1);
        assert_eq!(vias[0].via, ViaRef::Lib(0));
        assert_eq!(vias[2].orient, Orient::FS);
        assert_eq!(vias[2].status, RouteStatus::Cover);
        // The masks are those of the file: of the next wire, rectangle or via only.
        let seg_masks: Vec<u8> = rows
            .iter()
            .map(|r| r.mask.map_or(0, std::num::NonZeroU8::get))
            .collect();
        assert_eq!(seg_masks[..5], [2, 0, 0, 1, 0]);
        let masks = |n| -> Vec<u8> {
            rows.iter()
                .filter(|r| r.net == n)
                .map(|r| r.mask.map_or(0, std::num::NonZeroU8::get))
                .collect()
        };
        assert_eq!(masks(n5), [0, 1, 2]);
        let via_masks: Vec<u32> = vias.iter().map(|v| v.mask.bits()).collect();
        assert_eq!(via_masks, [0x121, 0, 0x102, 0x102, 0x10, 0x10, 0x10, 0x10]);
        let shapes = d.via_defs.shapes_of(0).unwrap();
        let shape_masks: Vec<_> = shapes.iter().map(|s| s.mask).collect();
        assert_eq!(shape_masks, [None, Some(2), None]);
        let arr: Vec<_> = vias
            .iter()
            .filter(|v| v.via == ViaRef::Design(craft_core::id::ViaDefId::new(0)))
            .map(|v| v.at)
            .collect();
        assert_eq!(
            arr,
            vec![
                pt(6000, 6000),
                pt(7000, 6000),
                pt(6000, 7000),
                pt(7000, 7000)
            ]
        );
    }

    fn path_form(db: &Db, v: Version) -> String {
        let o = WriteOptions {
            special_via_form: SpecialViaForm::Path,
            ..WriteOptions::default()
        };
        write_opts(&design(db), v, &[], o, None)
            .unwrap_or_else(|d| panic!("{d:#?}"))
            .text
    }

    /// The path form writes every special via as a point of a path, reads back as the same
    /// rows, and differs from the default form only in the special wiring.
    #[test]
    fn special_vias_in_path_form() {
        for v in [Version::V5_8, Version::V6_0] {
            let db = build(&rich_for(v));
            let default = written(&db, v);
            let text = path_form(&db, v);
            let section = |t: &str| {
                let a = t.find("SPECIALNETS").unwrap();
                let b = t.find("END SPECIALNETS").unwrap();
                (t[..a].to_owned(), t[a..b].to_owned(), t[b..].to_owned())
            };
            let (h0, s0, t0) = section(&default);
            let (h1, s1, t1) = section(&text);
            assert_eq!((h0, t0), (h1, t1), "outside SPECIALNETS");
            assert!(
                s0.contains("+ COVER + MASK 102 + VIA VIA12 FS ( 200 200 )"),
                "{s0}"
            );
            assert!(!s1.contains("+ VIA "), "{s1}");
            // The cover via starts its own path; the array vias continue one path.
            assert!(
                s1.contains(
                    "\n   + COVER M1 140 ( 200 200 ) MASK 102 VIA12 FS\n     NEW M1 140 ( 400 400 ) MASK 102 VIA12 FS"
                ),
                "{s1}"
            );
            assert!(
                s1.contains(
                    "\n   + ROUTED M1 140 ( 6000 6000 ) MASK 010 VFIX\n     NEW M1 140 ( 7000 6000 ) MASK 010 VFIX"
                ),
                "{s1}"
            );
            // The path text reads without a version warning and makes the same design.
            let mut db2 = db_with_libs();
            let mut txn = db2.begin();
            let (mut def, diags) =
                read::read(text.as_bytes(), "p.def").unwrap_or_else(|d| panic!("{d:#?}\n{text}"));
            assert!(diags.iter().all(|d| d.code() != DEF0008), "{diags:#?}");
            load(&mut def, opts(), &mut txn).unwrap_or_else(|d| panic!("{d:#?}\n{text}"));
            let _ = txn.commit("def");
            assert_same(&db, &db2, &text);
            assert_eq!(path_form(&db2, v), text);
        }
    }

    #[test]
    fn route_errors() {
        let d = build(&rich_for(Version::V6_0));
        // A wire wider than its layer needs DEF 6.0.
        assert_eq!(error(&d, Version::V5_8).code(), DEF0217);
        let d = build(&rich_for(Version::V5_8));
        assert_eq!(error(&d, Version::V6_0).code(), DEF0218);
        // A path of zero length, which the database holds, has no DEF form.
        let mut db = build(RICH);
        let mut t = db.begin();
        let m1 = t.design().libs.as_ref().unwrap().layer("M1").unwrap();
        let n = NetId::new(0);
        t.add_seg(craft_db::Seg::wire(n, m1, pt(5, 5), pt(5, 5), 140))
            .unwrap();
        let _ = t.commit("zero");
        let e = error(&db, Version::V6_0);
        assert_eq!(e.code(), crate::codes::DEF0219);
        assert!(
            e.message.contains("zero length at ( 5 5 )"),
            "{}",
            e.message
        );
        // A name for a library via and for a via definition with other shapes.
        let mut db = build(RICH);
        let mut t = db.begin();
        let [bottom, cut, top] =
            ["M1", "V12", "M2"].map(|x| t.design().libs.as_ref().unwrap().layer(x).unwrap());
        let square = craft_core::geom::Rect::new(pt(-5, -5), pt(5, 5));
        let rects = [bottom, cut, top]
            .map(|x| craft_db::library::Shape::unmasked(x, square))
            .to_vec();
        t.add_via_def("VIA12", bottom, cut, top, rects, None)
            .unwrap();
        let _ = t.commit("via");
        let e = error(&db, Version::V6_0);
        assert_eq!(e.code(), crate::codes::DEF0226);
        assert!(e.message.contains("library via `VIA12`"), "{}", e.message);
        // A live row on a deleted net is a table that disagrees.
        let mut db = build(RICH);
        let mut t = db.begin();
        let m1 = t.design().libs.as_ref().unwrap().layer("M1").unwrap();
        t.add_seg(craft_db::Seg::wire(n, m1, pt(5, 5), pt(5, 9), 140))
            .unwrap();
        let _ = t.commit("seg");
        let mut d = design(&db);
        d.nets.alive.set(n.raw(), false);
        let e = write(&d, Version::V6_0, None).unwrap_err();
        assert_eq!(e.code(), DEF0210);
        assert!(e.message.contains("which is not live"), "{}", e.message);
    }

    #[test]
    fn ring_nets_are_written_with_component_pins_and_join_a_net_of_the_design() {
        let db = build(RICH);
        let ring = |name: &str, use_, conns: &[(&str, &str)]| RingNet {
            name: name.into(),
            use_,
            conns: conns
                .iter()
                .map(|(c, p)| ((*c).to_owned(), (*p).to_owned()))
                .collect(),
        };
        let rings = [
            // A net of the design: the pins join its entry.
            ring("n3", SupplyUse::Ground, &[("u1", "VGND"), ("u2", "VGND")]),
            ring(
                "io_fill_0.VDD_RING",
                SupplyUse::Power,
                &[("o0", "VDD"), ("o1", "VDD")],
            ),
            ring("bus", SupplyUse::Signal, &[("o2", "AM")]),
        ];
        for v in [Version::V5_8, Version::V6_0] {
            let text = write_ring(&design(&db), v, &[], &rings, WriteOptions::default(), None)
                .unwrap()
                .text;
            let a = text.find("SPECIALNETS").unwrap();
            let b = text.find("END SPECIALNETS").unwrap();
            let section = &text[a..b];
            assert!(section.starts_with("SPECIALNETS 4 ;\n"), "{section}");
            assert!(
                section.contains("\n - n3 ( u1 VGND ) ( u2 VGND ) + USE GROUND ;\n"),
                "{section}"
            );
            assert!(
                section.contains("\n - bus ( o2 AM ) + USE SIGNAL ;\n"),
                "{section}"
            );
            assert!(
                section.contains("\n - io_fill_0.VDD_RING ( o0 VDD ) ( o1 VDD ) + USE POWER ;\n"),
                "{section}"
            );
            assert!(
                section.find(" - bus ").unwrap() < section.find(" - io_fill").unwrap(),
                "the nets that are not nets of the design come in name order: {section}"
            );
            // A net of the design with connections stays in NETS, and the text reads back.
            let nets = &text[text.find("\nNETS ").unwrap()..text.find("END NETS").unwrap()];
            assert!(nets.contains("\n - n3 ( PIN c )"), "{nets}");
            let (res, _) = read::read_with(text.as_bytes(), "w.def");
            res.unwrap_or_else(|d| panic!("{d:#?}\n{text}"));
        }
        // Without ring nets `write_ring` is `write_opts`.
        let plain = write_ring(
            &design(&db),
            Version::V5_8,
            &[],
            &[],
            WriteOptions::default(),
            None,
        )
        .unwrap()
        .text;
        assert_eq!(plain, written(&db, Version::V5_8));
        // One name twice is an error; a name DEF cannot hold is `DEF0203`.
        let twice = [rings[1].clone(), rings[1].clone()];
        let e = write_ring(
            &design(&db),
            Version::V5_8,
            &[],
            &twice,
            WriteOptions::default(),
            None,
        )
        .unwrap_err();
        assert_eq!(e.code(), crate::codes::DEF0222);
        assert!(
            e.message
                .contains("ring net 1 gives the net io_fill_0.VDD_RING"),
            "{}",
            e.message
        );
    }

    #[test]
    fn supply_nets_are_written_with_their_pins_and_use() {
        let db = build(RICH);
        let n3 = net_named(&db, "n3");
        let n5 = net_named(&db, "n5");
        let supplies = [
            SupplyNet {
                net: n5,
                use_: SupplyUse::Power,
                pins: vec!["VPWR".into(), "VPB".into()],
            },
            SupplyNet {
                net: n3,
                use_: SupplyUse::Ground,
                pins: vec!["VGND".into()],
            },
        ];
        for v in [Version::V5_8, Version::V6_0] {
            let text = write_with(&design(&db), v, &supplies, None).unwrap().text;
            let a = text.find("SPECIALNETS").unwrap();
            let b = text.find("END SPECIALNETS").unwrap();
            let section = &text[a..b];
            // n3 has no special wiring and is written for its use; n5 keeps its wiring.
            assert!(section.starts_with("SPECIALNETS 2 ;\n"), "{section}");
            assert!(
                section.contains("\n - n3 ( * VGND ) + USE GROUND ;\n"),
                "{section}"
            );
            assert!(
                section.contains("\n - n5 ( * VPWR ) ( * VPB ) + USE POWER\n   + ROUTED M1 "),
                "{section}"
            );
            // The text reads back; the reader notes the use and the connections it drops.
            let (res, _) = read::read_with(text.as_bytes(), "w.def");
            res.unwrap_or_else(|d| panic!("{d:#?}\n{text}"));
        }
        // A supply net with no connection and no regular wiring is only in `SPECIALNETS`, as
        // in a file that OpenROAD writes; a net with connections (n3) stays in `NETS`.
        for v in [Version::V5_8, Version::V6_0] {
            let text = write_with(&design(&db), v, &supplies, None).unwrap().text;
            let nets = &text[text.find("\nNETS ").unwrap()..text.find("END NETS").unwrap()];
            assert!(nets.starts_with("\nNETS 7 ;\n"), "{nets}");
            assert!(!nets.contains("\n - n5 "), "{nets}");
            assert!(nets.contains("\n - n3 ( PIN c )"), "{nets}");
        }
        // Without supplies the section is as before.
        let plain = written(&db, Version::V5_8);
        assert!(
            plain.contains("SPECIALNETS 1 ;\n - n5\n   + ROUTED"),
            "{plain}"
        );
        // A supply net that is not live, or a pin name DEF cannot hold, is an error.
        let mut d = design(&db);
        d.nets.alive.set(n3.raw(), false);
        let e = write_with(&d, Version::V5_8, &supplies[1..], None).unwrap_err();
        assert_eq!(e.code(), crate::codes::DEF0220);
        assert!(
            e.message.contains("supply net 0 is not a live net"),
            "{}",
            e.message
        );
        let twice = [supplies[0].clone(), supplies[0].clone()];
        let e = write_with(&design(&db), Version::V5_8, &twice, None).unwrap_err();
        assert_eq!(e.code(), crate::codes::DEF0221);
        assert!(
            e.message.contains("supply net 1 gives net"),
            "{}",
            e.message
        );
        let bad = [SupplyNet {
            net: n5,
            use_: SupplyUse::Power,
            pins: vec!["V PWR".into()],
        }];
        let e = write_with(&design(&db), Version::V5_8, &bad, None).unwrap_err();
        assert_eq!(e.code(), DEF0203);
    }

    #[test]
    fn writer_emits_written_rows() {
        let mut met: BTreeSet<(&str, &str)> = BTreeSet::new();
        for v in [Version::V5_8, Version::V6_0] {
            let mut db = build(&rich_for(v));
            let mut txn = db.begin();
            let uses = DefUse::new(
                vec![(NetId::new(0), UseClass::Clock)],
                vec![(PortId::new(0), UseClass::Signal)],
            )
            .unwrap();
            txn.set_extension(std::sync::Arc::new(uses)).unwrap();
            let _ = txn.commit("use");
            let text = written_scan(&db, v, Some(&sample_chains()));
            let (res, rows) = read::read_with(text.as_bytes(), "w.def");
            res.unwrap_or_else(|d| panic!("{d:#?}\n{text}"));
            met.extend(rows);
        }
        let want: BTreeSet<(&str, &str)> = WRITTEN.iter().copied().collect();
        let extra: Vec<_> = met.difference(&want).collect();
        let missing: Vec<_> = want.difference(&met).collect();
        assert!(
            extra.is_empty() && missing.is_empty(),
            "read but not listed: {extra:?}\nlisted but not read: {missing:?}"
        );
    }

    // ----- random floorplans -----

    /// Direction, net, shape (layer, x, y, width, height), status, x, y, orientation.
    type PortPlan = (u8, u8, Option<(u8, i32, i32, i32, i32)>, u8, i32, i32, u8);

    #[derive(Clone, Debug)]
    struct Plan {
        /// Pins keep their shape and point exactly in DEF 6.0.
        upright: bool,
        rows: Vec<(u8, u32, i32, i32, u8)>,
        tracks: Vec<(bool, i32, u32, i32, u8)>,
        comps: Vec<(u8, u8, i32, i32, u8, Option<u8>)>,
        nets: u8,
        pin_nets: Vec<(Option<u8>, Option<u8>)>,
        ports: Vec<PortPlan>,
        blockages: Vec<(u8, u8, [i32; 4], u8)>,
        regions: Vec<(u8, Vec<[i32; 4]>)>,
        groups: Vec<Option<u8>>,
    }

    const ORIENTS: [&str; 8] = ["N", "S", "E", "W", "FN", "FS", "FE", "FW"];

    /// The DEF text of component `i`, with a `/` or escaped brackets for some.
    fn comp_text(i: usize) -> String {
        match i % 3 {
            0 => format!("u{i}"),
            1 => format!("top/u{i}"),
            _ => format!("u\\[{i}\\]"),
        }
    }

    /// The DEF text of net `j`: a scalar, a bus bit or a scalar with escaped brackets.
    fn net_text(j: usize) -> String {
        match j % 3 {
            0 => format!("n{j}"),
            1 => format!("b[{j}]"),
            _ => format!("s\\[{j}\\]"),
        }
    }

    /// The DEF text of port `i`: a scalar or a bus bit.
    fn port_text(i: usize) -> String {
        if i.is_multiple_of(2) {
            format!("p{i}")
        } else {
            format!("q[{i}]")
        }
    }

    fn plan() -> impl Strategy<Value = Plan> {
        let coord = -5000..5000_i32;
        let rect = [coord.clone(), coord.clone(), coord.clone(), coord.clone()];
        let ports = prop::collection::vec(
            (
                0..3_u8,
                0..5_u8,
                prop::option::weighted(
                    0.9,
                    (
                        0..2_u8,
                        coord.clone(),
                        coord.clone(),
                        1..300_i32,
                        1..300_i32,
                    ),
                ),
                0..4_u8,
                coord.clone(),
                coord.clone(),
                0..8_u8,
            ),
            0..5,
        );
        (
            any::<bool>(),
            prop::collection::vec((0..3_u8, 2..8_u32, 0..9000_i32, 0..9000_i32, 0..8_u8), 1..4),
            prop::collection::vec(
                (any::<bool>(), 0..500_i32, 1..30_u32, 1..400_i32, 0..3_u8),
                0..4,
            ),
            prop::collection::vec(
                (
                    0..4_u8,
                    0..4_u8,
                    coord.clone(),
                    coord.clone(),
                    0..8_u8,
                    prop::option::of(0..3_u8),
                ),
                0..7,
            ),
            1..5_u8,
            prop::collection::vec((prop::option::of(0..5_u8), prop::option::of(0..5_u8)), 7),
            ports,
            prop::collection::vec((0..4_u8, 0..2_u8, rect.clone(), 0..4_u8), 0..5),
            prop::collection::vec((0..3_u8, prop::collection::vec(rect, 1..4)), 0..3),
            prop::collection::vec(prop::option::of(0..4_u8), 7),
        )
            .prop_map(
                |(
                    upright,
                    rows,
                    tracks,
                    comps,
                    nets,
                    pin_nets,
                    ports,
                    blockages,
                    regions,
                    groups,
                )| Plan {
                    upright,
                    rows,
                    tracks,
                    comps,
                    nets,
                    pin_nets,
                    ports,
                    blockages,
                    regions,
                    groups,
                },
            )
    }

    /// The DEF text of a plan, and whether a placed pin has no shape.
    #[allow(clippy::too_many_lines, reason = "one generator for every section")]
    fn text_of(p: &Plan) -> (String, bool) {
        use std::fmt::Write as _;
        let layer = |l: u8| if l == 0 { "M1" } else { "M2" };
        let mut s = format!("{HEAD}DIEAREA ( 0 0 ) ( 20000 10000 ) ;\n");
        for (i, (kind, n, x, y, o)) in p.rows.iter().enumerate() {
            let o = ORIENTS[usize::from(*o)];
            match kind {
                0 => writeln!(s, "ROW r{i} core {x} {y} {o} DO {n} BY 1 STEP 230 0 ;"),
                1 => writeln!(s, "ROW r{i} core {x} {y} {o} DO 1 BY {n} STEP 0 1360 ;"),
                _ => writeln!(s, "ROW r{i} core {x} {y} {o} ;"),
            }
            .unwrap();
        }
        for (xdir, start, n, step, l) in &p.tracks {
            let d = if *xdir { "X" } else { "Y" };
            let l = match l {
                0 => "M1",
                1 => "M2",
                _ => "M1 M2",
            };
            writeln!(s, "TRACKS {d} {start} DO {n} STEP {step} LAYER {l} ;").unwrap();
        }
        let masters = ["BUF", "INV", "FILL", "DECAP"];
        if !p.comps.is_empty() {
            writeln!(s, "COMPONENTS {} ;", p.comps.len()).unwrap();
            for (i, (m, st, x, y, o, _)) in p.comps.iter().enumerate() {
                let o = ORIENTS[usize::from(*o)];
                let place = match st {
                    0 => format!("+ PLACED ( {x} {y} ) {o}"),
                    1 => format!("+ FIXED ( {x} {y} ) {o}"),
                    2 => format!("+ COVER ( {x} {y} ) {o}"),
                    _ => "+ UNPLACED".to_owned(),
                };
                writeln!(
                    s,
                    " - {} {} {place} ;",
                    comp_text(i),
                    masters[usize::from(*m)]
                )
                .unwrap();
            }
            s.push_str("END COMPONENTS\n");
        }
        let mut missing_shape = false;
        if !p.ports.is_empty() {
            writeln!(s, "PINS {} ;", p.ports.len()).unwrap();
            for (i, (dir, net, shape, st, x, y, o)) in p.ports.iter().enumerate() {
                let dir = ["INPUT", "OUTPUT", "INOUT"][usize::from(*dir)];
                let net = usize::from(*net % p.nets);
                // An upright pin: shape from the origin, orientation N, no shape when unplaced.
                let shape = match (p.upright, shape, st) {
                    (true, _, 3) => None,
                    (true, Some((lay, _, _, wid, hei)), _) => Some((*lay, 0, 0, *wid, *hei)),
                    (_, shape, _) => *shape,
                };
                let shape_s = shape
                    .map(|(l, a, b, w, h)| {
                        format!(" + LAYER {} ( {a} {b} ) ( {} {} )", layer(l), a + w, b + h)
                    })
                    .unwrap_or_default();
                let o = if p.upright {
                    "N"
                } else {
                    ORIENTS[usize::from(*o)]
                };
                let place = match st {
                    0 => format!(" + PLACED ( {x} {y} ) {o}"),
                    1 => format!(" + FIXED ( {x} {y} ) {o}"),
                    2 => format!(" + COVER ( {x} {y} ) {o}"),
                    _ => String::new(),
                };
                if *st < 3 && shape.is_none() {
                    missing_shape = true;
                }
                writeln!(
                    s,
                    " - {} + NET {} + DIRECTION {dir}{shape_s}{place} ;",
                    port_text(i),
                    net_text(net)
                )
                .unwrap();
            }
            s.push_str("END PINS\n");
        }
        // Each pin of a BUF or INV is on at most one net.
        let mut on_net: Vec<Vec<String>> = vec![Vec::new(); usize::from(p.nets)];
        for (i, (m, ..)) in p.comps.iter().enumerate() {
            if *m > 1 {
                continue;
            }
            let (a, y) = p.pin_nets.get(i).copied().unwrap_or((None, None));
            if let Some(n) = a {
                on_net[usize::from(n % p.nets)].push(format!("( {} A )", comp_text(i)));
            }
            if let Some(n) = y {
                on_net[usize::from(n % p.nets)].push(format!("( {} Y )", comp_text(i)));
            }
        }
        for (i, (_, net, ..)) in p.ports.iter().enumerate() {
            on_net[usize::from(*net % p.nets)].push(format!("( PIN {} )", port_text(i)));
        }
        writeln!(s, "NETS {} ;", p.nets).unwrap();
        for (n, conns) in on_net.iter().enumerate() {
            writeln!(s, " - {} {} ;", net_text(n), conns.join(" ")).unwrap();
        }
        s.push_str("END NETS\n");
        if !p.blockages.is_empty() {
            writeln!(s, "BLOCKAGES {} ;", p.blockages.len()).unwrap();
            for (kind, l, [a, b, c, d], dens) in &p.blockages {
                let head = match kind {
                    0 => format!("LAYER {}", layer(*l)),
                    1 => "PLACEMENT".to_owned(),
                    2 => "PLACEMENT + SOFT".to_owned(),
                    _ => format!(
                        "PLACEMENT + PARTIAL {}",
                        [0.0, 12.5, 50.0, 100.0][usize::from(*dens)]
                    ),
                };
                writeln!(s, " - {head} RECT ( {a} {b} ) ( {c} {d} ) ;").unwrap();
            }
            s.push_str("END BLOCKAGES\n");
        }
        if !p.regions.is_empty() {
            writeln!(s, "REGIONS {} ;", p.regions.len()).unwrap();
            for (i, (kind, rects)) in p.regions.iter().enumerate() {
                let rs: Vec<String> = rects
                    .iter()
                    .map(|[a, b, c, d]| format!("( {a} {b} ) ( {c} {d} )"))
                    .collect();
                let t = match kind {
                    0 => " + TYPE FENCE",
                    1 => " + TYPE GUIDE",
                    _ => "",
                };
                writeln!(s, " - r{i} {}{t} ;", rs.join(" ")).unwrap();
            }
            s.push_str("END REGIONS\n");
        }
        let ngroups = 4;
        let mut members: Vec<Vec<String>> = vec![Vec::new(); ngroups];
        for (i, g) in p.groups.iter().enumerate().take(p.comps.len()) {
            if let Some(g) = g {
                members[usize::from(*g)].push(comp_text(i));
            }
        }
        if !p.comps.is_empty() {
            writeln!(s, "GROUPS {ngroups} ;").unwrap();
            for (g, m) in members.iter().enumerate() {
                let region = if p.regions.is_empty() {
                    String::new()
                } else {
                    format!(" + REGION r{}", g % p.regions.len())
                };
                writeln!(s, " - g{g} {}{region} ;", m.join(" ")).unwrap();
            }
            s.push_str("END GROUPS\n");
        }
        s.push_str("END DESIGN\n");
        (s, missing_shape)
    }

    proptest! {
        #![proptest_config(ProptestConfig { cases: 96, .. ProptestConfig::default() })]

        #[test]
        fn random_floorplans_round_trip(p in plan()) {
            let (src, missing_shape) = text_of(&p);
            let mut db = db_with_libs();
            let mut txn = db.begin();
            let loaded = load(&mut parse(&src), opts(), &mut txn);
            prop_assert!(loaded.is_ok(), "{:?}\n{}", loaded.err(), src);
            let _ = txn.commit("def");
            if missing_shape {
                // A placed pin without a shape has no DEF form in either version.
                for v in [Version::V5_8, Version::V6_0] {
                    let e = write(&design(&db), v, None).unwrap_err();
                    prop_assert_eq!(e.code(), DEF0206);
                }
                return Ok(());
            }
            let (text, db2) = round(&db, Version::V5_8);
            prop_assert!(design(&db).content_eq(&design(&db2)), "{}\n{}", src, text);
            prop_assert_eq!(&text, &written(&db2, Version::V5_8));
            let (six, db3) = round(&db, Version::V6_0);
            prop_assert_eq!(&six, &written(&db3, Version::V6_0));
            if p.upright {
                prop_assert!(design(&db).content_eq(&design(&db3)), "{}\n{}", src, six);
            }
        }
    }
}
