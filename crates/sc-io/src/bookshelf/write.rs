//! Writes a design as Bookshelf files.
//!
//! The design must be flat: one module, instances of library cells only, no ports. Every
//! length is written exactly: a database unit count over the DBU per micron, as the shortest
//! decimal that is exact. That needs a DBU per micron of the form `2^a * 5^b` (`BKS0201`).
//! One Bookshelf unit is one micron, as in the loader.
//!
//! A node is a `terminal` for a `Block` master, a `terminal_NI` for a `Cover` master and
//! movable otherwise. A pin offset is the centre of the bounding box of the master pin's
//! shapes, relative to the cell centre. The pins of a net list the pins of one node in the
//! numeric order of their `p<i>` names, so `p2` comes before `p10`; names of another form
//! follow, in name order. Pins without a net are not written. A net without a pin and tied
//! to a constant is not written. An unplaced instance is written at its stored position and
//! reads back as placed. The output has no timestamp, so equal designs give equal bytes.

use std::fmt::Write as _;

use sc_api::diag::Diagnostic;
use sc_core::geom::{Orient, Point, Rect};
use sc_core::id::{InstId, NetId, PinId};
use sc_db::library::model::{MasterClass, PinDirection};
use sc_db::{Design, LibSet, MasterRef, PlaceStatus};

use crate::codes::{
    BKS0201, BKS0202, BKS0204, BKS0205, BKS0206, BKS0207, BKS0208, BKS0209, BKS0210, BKS0211,
    BKS0212,
};

/// The Supported constructs of the construct table that the writer emits, as
/// `(context, name)`. The coverage page marks them. The writer also emits `Siteorient` and
/// `Sitesymmetry`, which the reader ignores with a note; it never emits `.wts` or `/PLACED`.
pub const WRITTEN: &[(&str, &str)] = &[
    ("aux", "RowBasedPlacement"),
    ("aux", ".nodes"),
    ("aux", ".nets"),
    ("aux", ".pl"),
    ("aux", ".scl"),
    ("nodes", "UCLA nodes"),
    ("nodes", "NumNodes"),
    ("nodes", "NumTerminals"),
    ("nodes", "node_line"),
    ("nodes", "terminal"),
    ("nodes", "terminal_NI"),
    ("nets", "UCLA nets"),
    ("nets", "NumNets"),
    ("nets", "NumPins"),
    ("nets", "NetDegree"),
    ("nets", "pin_line"),
    ("nets", "I"),
    ("nets", "O"),
    ("nets", "B"),
    ("pl", "UCLA pl"),
    ("pl", "position_line"),
    ("pl", "N"),
    ("pl", "S"),
    ("pl", "E"),
    ("pl", "W"),
    ("pl", "FN"),
    ("pl", "FS"),
    ("pl", "FE"),
    ("pl", "FW"),
    ("pl", "/FIXED"),
    ("pl", "/FIXED_NI"),
    ("scl", "UCLA scl"),
    ("scl", "NumRows"),
    ("scl", "CoreRow"),
    ("scl", "Horizontal"),
    ("scl", "Coordinate"),
    ("scl", "Height"),
    ("scl", "Sitewidth"),
    ("scl", "Sitespacing"),
    ("scl", "SubrowOrigin"),
    ("scl", "NumSites"),
    ("scl", "End"),
];

/// The file names the `.aux` file lists: base names, without a directory.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileNames {
    /// The `.nodes` file.
    pub nodes: String,
    /// The `.nets` file.
    pub nets: String,
    /// The `.pl` file.
    pub pl: String,
    /// The `.scl` file.
    pub scl: String,
}

/// The text of the five files.
#[derive(Clone, Debug, PartialEq)]
pub struct Written {
    /// The `.aux` file.
    pub aux: String,
    /// The `.nodes` file.
    pub nodes: String,
    /// The `.nets` file.
    pub nets: String,
    /// The `.pl` file.
    pub pl: String,
    /// The `.scl` file.
    pub scl: String,
    /// Notes about the output.
    pub notes: Vec<Diagnostic>,
}

/// Exact decimal printing for `n / (2^a * 5^b)`.
#[derive(Clone, Copy)]
struct Decimal {
    twos: u32,
    fives: u32,
}

impl Decimal {
    /// `None` when `dbu` has a prime factor other than 2 and 5.
    fn new(dbu: u32) -> Option<Self> {
        if dbu == 0 {
            return None;
        }
        let mut rest = dbu;
        let (mut twos, mut fives) = (0, 0);
        while rest.is_multiple_of(2) {
            rest /= 2;
            twos += 1;
        }
        while rest.is_multiple_of(5) {
            rest /= 5;
            fives += 1;
        }
        (rest == 1).then_some(Self { twos, fives })
    }

    /// `n` database units, or `n / 2` units when `half`, as a decimal in microns.
    fn text(self, n: i64, half: bool) -> String {
        let twos = self.twos + u32::from(half);
        let k = twos.max(self.fives);
        let scaled = i128::from(n) * 2i128.pow(k - twos) * 5i128.pow(k - self.fives);
        let pow = 10u128.pow(k);
        let abs = scaled.unsigned_abs();
        let mut out = String::new();
        if scaled < 0 {
            out.push('-');
        }
        let _ = write!(out, "{}", abs / pow);
        let frac = abs % pow;
        if frac != 0 {
            let digits = format!("{frac:0width$}", width = k as usize);
            out.push('.');
            out.push_str(digits.trim_end_matches('0'));
        }
        out
    }

    fn whole(self, n: i32) -> String {
        self.text(i64::from(n), false)
    }
}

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

fn not_flat(what: String) -> Diagnostic {
    Diagnostic::error(BKS0204, what)
}

/// The sort key of a pin name: `p<i>` by number, then every other name by text.
fn pin_key(name: &str) -> (u8, u64, &str) {
    match name.strip_prefix('p').and_then(|d| {
        (!d.is_empty() && d.bytes().all(|b| b.is_ascii_digit())).then(|| d.parse::<u64>().ok())
    }) {
        Some(Some(i)) => (0, i, ""),
        _ => (1, 0, name),
    }
}

fn name(d: &Design, id: sc_core::id::NameId) -> &str {
    d.names.get(id.raw())
}

fn bad_name(n: &str) -> bool {
    n.is_empty()
        || n.chars()
            .any(|c| c.is_whitespace() || c.is_control() || c == '#' || c == ':')
}

fn check_name(kind: &str, n: &str) -> Result<(), Diagnostic> {
    if bad_name(n) {
        return Err(Diagnostic::error(
            BKS0211,
            format!(
                "{kind} name `{}` is empty or has white space, a control character, `#` or `:`, so a \
                 Bookshelf file cannot hold it",
                n.chars().take(64).collect::<String>()
            ),
        ));
    }
    Ok(())
}

/// The library set and the top module.
fn check_libs(d: &Design) -> Result<(&LibSet, sc_core::id::ModuleId), Diagnostic> {
    let Some(libs) = d.libs.as_deref() else {
        return Err(Diagnostic::error(BKS0208, "the design has no library set"));
    };
    let Some(top) = d.top else {
        return Err(not_flat("the design has no top module".to_owned()));
    };
    Ok((libs, top))
}

/// The module and port checks that follow the instance checks.
fn check_modules(d: &Design, top: sc_core::id::ModuleId) -> Result<(), Diagnostic> {
    let live = (0..d.modules.len())
        .filter(|&i| *d.modules.alive.get(i))
        .count();
    if live != 1 || !d.modules.is_alive(top) {
        return Err(not_flat(format!("the design has {live} modules, not one")));
    }
    if (0..d.ports.len()).any(|i| *d.ports.alive.get(i)) {
        return Err(not_flat("the top module has ports".to_owned()));
    }
    Ok(())
}

struct Node {
    inst: InstId,
    cell: sc_core::id::LibCellId,
}

/// Writes the four files and the `.aux` file of a flat design.
#[allow(
    clippy::too_many_lines,
    clippy::many_single_char_names,
    reason = "one pass per file, short names for the same few quantities"
)]
fn write_files(d: &Design, names: &FileNames) -> Result<Written, Diagnostic> {
    let (libs, top) = check_libs(d)?;
    let mut nodes: Vec<Node> = Vec::new();
    let mut node_of: Vec<usize> = vec![usize::MAX; d.insts.len() as usize];
    for i in 0..d.insts.len() {
        let inst = InstId::new(i);
        if !d.insts.is_alive(inst) {
            continue;
        }
        let MasterRef::LibCell(cell) = *d.insts.master.get(i) else {
            return Err(not_flat(format!(
                "instance `{}` is an instance of a module",
                name(d, *d.insts.name.get(i))
            )));
        };
        if *d.insts.parent.get(i) != top {
            return Err(not_flat(format!(
                "instance `{}` is not in the top module",
                name(d, *d.insts.name.get(i))
            )));
        }
        check_name("instance", name(d, *d.insts.name.get(i)))?;
        node_of[i as usize] = nodes.len();
        nodes.push(Node { inst, cell });
    }
    check_modules(d, top)?;
    let dec = Decimal::new(libs.dbu_per_micron()).ok_or_else(|| {
        Diagnostic::error(
            BKS0201,
            format!(
                "{} database units per micron is not exact in decimal: it has a prime factor \
                 other than 2 and 5",
                libs.dbu_per_micron()
            ),
        )
    })?;

    let kind = |n: &Node| match libs.master(n.cell).class {
        MasterClass::Block => 1,
        MasterClass::Cover => 2,
        _ => 0,
    };
    let terminals = nodes.iter().filter(|n| kind(n) != 0).count();
    let mut unplaced = 0usize;
    for n in &nodes {
        let status = *d.insts.status.get(n.inst.raw());
        if kind(n) != 0 && status != PlaceStatus::Fixed {
            return Err(Diagnostic::error(
                BKS0207,
                format!(
                    "instance `{}` is a terminal but its status is {status:?}, not Fixed",
                    name(d, *d.insts.name.get(n.inst.raw()))
                ),
            ));
        }
        unplaced += usize::from(status == PlaceStatus::Unplaced);
    }

    // .nodes and .pl
    let mut nodes_txt = String::new();
    let mut pl = String::new();
    let _ = write!(
        nodes_txt,
        "UCLA nodes 1.0\nNumNodes : {}\nNumTerminals : {}\n",
        nodes.len(),
        terminals
    );
    pl.push_str("UCLA pl 1.0\n");
    for n in &nodes {
        let i = n.inst.raw();
        let nm = name(d, *d.insts.name.get(i));
        let m = libs.master(n.cell);
        let _ = write!(
            nodes_txt,
            "\t{nm}\t{}\t{}",
            dec.whole(m.size.x),
            dec.whole(m.size.y)
        );
        nodes_txt.push_str(match kind(n) {
            1 => "\tterminal\n",
            2 => "\tterminal_NI\n",
            _ => "\n",
        });
        let _ = write!(
            pl,
            "{nm}\t{}\t{} : {}",
            dec.whole(*d.insts.x.get(i)),
            dec.whole(*d.insts.y.get(i)),
            orient(*d.insts.orient.get(i))
        );
        if kind(n) == 2 {
            pl.push_str(" /FIXED_NI");
        } else if kind(n) == 1 || *d.insts.status.get(i) == PlaceStatus::Fixed {
            pl.push_str(" /FIXED");
        }
        pl.push('\n');
    }

    // .nets
    let by_net = d.net_pins();
    let mut nets_body = String::new();
    let (mut n_nets, mut n_pins) = (0usize, 0usize);
    let mut internal_pins = 0_usize;
    for n in 0..d.nets.len() {
        let net = NetId::new(n);
        if !*d.nets.alive.get(n) {
            continue;
        }
        let net_name = name(d, *d.nets.name.get(n));
        let mut pins: Vec<PinId> = by_net.row(n as usize).to_vec();
        if d.nets.constant_of(net).is_some() {
            if pins.is_empty() {
                continue;
            }
            return Err(Diagnostic::error(
                BKS0205,
                format!("net `{net_name}` is tied to a constant and has pins: it needs a tie cell"),
            ));
        }
        pins.sort_by(|a, b| {
            let (ia, ib) = (*d.pins.inst.get(a.raw()), *d.pins.inst.get(b.raw()));
            ia.raw().cmp(&ib.raw()).then_with(|| {
                pin_key(name(d, *d.pins.port.get(a.raw())))
                    .cmp(&pin_key(name(d, *d.pins.port.get(b.raw()))))
            })
        });
        check_name("net", net_name)?;
        n_nets += 1;
        n_pins += pins.len();
        let _ = writeln!(nets_body, "NetDegree : {} {net_name}", pins.len());
        for p in pins {
            let inst = *d.pins.inst.get(p.raw());
            let node = &nodes[node_of[inst.index()]];
            let m = libs.master(node.cell);
            let port = name(d, *d.pins.port.get(p.raw()));
            let inst_name = name(d, *d.insts.name.get(inst.raw()));
            let Some(mp) = m.pins.iter().find(|q| q.name == port) else {
                return Err(Diagnostic::error(
                    BKS0210,
                    format!(
                        "net `{net_name}` connects pin name `{port}` on instance `{inst_name}`, which is not a pin of its library master `{}`",
                        m.name
                    ),
                ));
            };
            let mut shapes = mp.shapes.iter().map(|s| s.rect);
            let Some(first) = shapes.next() else {
                return Err(Diagnostic::error(
                    BKS0202,
                    format!(
                        "pin `{port}` of master `{}` has no shapes, so it has no offset",
                        m.name
                    ),
                ));
            };
            let bb = shapes.fold(first, union);
            let ox = i64::from(bb.lo.x) + i64::from(bb.hi.x) - i64::from(m.size.x);
            let oy = i64::from(bb.lo.y) + i64::from(bb.hi.y) - i64::from(m.size.y);
            let dir = match mp.direction {
                PinDirection::Input => "I",
                PinDirection::Output => "O",
                PinDirection::Inout => "B",
                PinDirection::Internal => {
                    internal_pins += 1;
                    "B"
                }
            };
            let _ = writeln!(
                nets_body,
                "\t{inst_name} {dir} : {} {}",
                dec.text(ox, true),
                dec.text(oy, true)
            );
        }
    }
    let nets_txt = format!("UCLA nets 1.0\nNumNets : {n_nets}\nNumPins : {n_pins}\n{nets_body}");

    // .scl
    let mut turned_rows = 0_usize;
    let rows: Vec<u32> = (0..d.rows.len())
        .filter(|&i| *d.rows.alive.get(i))
        .collect();
    let mut scl = format!("UCLA scl 1.0\nNumRows : {}\n", rows.len());
    for i in rows {
        let site_name = name(d, *d.rows.site.get(i));
        let Some(site) = libs.sites().iter().find(|s| s.name == site_name) else {
            return Err(Diagnostic::error(
                BKS0209,
                format!("row {i} uses site `{site_name}`, which the library set does not have"),
            ));
        };
        if *d.rows.orient.get(i) != Orient::N {
            turned_rows += 1;
        }
        let origin = *d.rows.origin.get(i);
        // A row of one site stores no step; its spacing is the site width.
        let step = if *d.rows.count.get(i) == 1 {
            Point {
                x: site.size.x,
                y: 0,
            }
        } else {
            *d.rows.step.get(i)
        };
        if step.x == 0 {
            return Err(Diagnostic::error(BKS0209, format!("row {i} is vertical")));
        }
        if step.x < 0 || step.y != 0 {
            return Err(Diagnostic::error(
                BKS0209,
                format!(
                    "row {i} has step ({}, {}): it must be positive in x and zero in y",
                    step.x, step.y
                ),
            ));
        }
        let _ = write!(
            scl,
            "CoreRow Horizontal\n Coordinate : {}\n Height : {}\n Sitewidth : {}\n \
             Sitespacing : {}\n Siteorient : 1\n Sitesymmetry : 1\n \
             SubrowOrigin : {} NumSites : {}\nEnd\n",
            dec.whole(origin.y),
            dec.whole(site.size.y),
            dec.whole(site.size.x),
            dec.whole(step.x),
            dec.whole(origin.x),
            d.rows.count.get(i)
        );
    }

    let aux = format!(
        "RowBasedPlacement : {} {} {} {}\n",
        names.nodes, names.nets, names.pl, names.scl
    );
    let mut out_notes = Vec::new();
    if unplaced > 0 {
        out_notes.push(Diagnostic::note(
            BKS0206,
            format!(
                "{unplaced} {} written as placed: the file has no unplaced status",
                if unplaced == 1 {
                    "instance"
                } else {
                    "instances"
                }
            ),
        ));
    }
    let mut forms = Vec::new();
    if turned_rows > 0 {
        forms.push(format!(
            "{turned_rows} {} with an orientation other than N written as N",
            if turned_rows == 1 { "row" } else { "rows" }
        ));
    }
    if internal_pins > 0 {
        forms.push(format!(
            "{internal_pins} net {} with direction internal written as B",
            if internal_pins == 1 { "pin" } else { "pins" }
        ));
    }
    if !forms.is_empty() {
        out_notes.push(Diagnostic::note(BKS0212, forms.join("; ")));
    }
    Ok(Written {
        aux,
        nodes: nodes_txt,
        nets: nets_txt,
        pl,
        scl,
        notes: out_notes,
    })
}

fn union(a: Rect, b: Rect) -> Rect {
    Rect::new(
        sc_core::geom::Point {
            x: a.lo.x.min(b.lo.x),
            y: a.lo.y.min(b.lo.y),
        },
        sc_core::geom::Point {
            x: a.hi.x.max(b.hi.x),
            y: a.hi.y.max(b.hi.y),
        },
    )
}

/// Writes `d` as Bookshelf files. `names` are the base names the `.aux` lists.
///
/// # Errors
///
/// `BKS0201` when the DBU per micron is not exact in decimal, `BKS0202` for a connected master
/// pin without shapes, `BKS0204` when the design is not flat (no top module, more than one
/// module, ports, an instance of a module or outside the top module), `BKS0205` for a pin on
/// a net tied to a constant, `BKS0207` for a `Block` or `Cover` instance that is not fixed,
/// `BKS0208` without a library set, `BKS0209` for a row that cannot be written, `BKS0210` for
/// a pin that is not on its master, `BKS0211` for a name that Bookshelf cannot hold. Unplaced
/// movable instances give the note `BKS0206`.
pub fn write(d: &Design, names: &FileNames) -> Result<Written, Diagnostic> {
    write_files(d, names)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decimal_is_exact_and_short() {
        let d = Decimal::new(1000).unwrap();
        assert_eq!(d.whole(1380), "1.38");
        assert_eq!(d.whole(-5), "-0.005");
        assert_eq!(d.whole(2000), "2");
        assert_eq!(d.whole(0), "0");
        assert_eq!(d.text(1, true), "0.0005");
        assert_eq!(d.text(-3, true), "-0.0015");
        let one = Decimal::new(1).unwrap();
        assert_eq!(one.text(3, true), "1.5");
        assert_eq!(one.text(4, true), "2");
        assert_eq!(one.whole(-7), "-7");
        let big = Decimal::new(1 << 31).unwrap();
        assert_eq!(big.whole(1), "0.0000000004656612873077392578125");
    }

    #[test]
    fn decimal_rejects_other_primes() {
        assert!(Decimal::new(0).is_none());
        assert!(Decimal::new(3).is_none());
        assert!(Decimal::new(2000).is_some());
        assert!(Decimal::new(1_000_000_000).is_some());
        assert!(Decimal::new(6).is_none());
    }

    #[test]
    fn pin_keys_sort_numerically() {
        let mut v = ["p10", "p2", "p0", "a", "p1", "pz"];
        v.sort_by_key(|s| pin_key(s));
        assert_eq!(v, ["p0", "p1", "p2", "p10", "a", "pz"]);
    }
}
