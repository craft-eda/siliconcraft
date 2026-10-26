//! The DEF writer.
//!
//! [`write()`] turns a flat, placed design into DEF 5.8 or 6.0 text. The text is deterministic
//! (sections and entries follow table order, with no hashing), every number is an exact
//! integer in the library database units, and names are escaped as the reference describes
//! (LEF/DEF 5.8 p536 and p537).

use std::collections::HashSet;
use std::fmt::Write as _;

use sc_api::diag::Diagnostic;
use sc_core::geom::{Orient, Point, Rect};
use sc_core::id::{GroupId, InstId, IoPinId, ModuleId, NetId, PortId, RegionId};
use sc_core::names::NameLookup;
use sc_db::{BlockageKind, Design, LibSet, MasterRef, PlaceStatus, PortDir, RegionKind, TrackDir};

use crate::codes::{DEF0201, DEF0202, DEF0203, DEF0204, DEF0205, DEF0206};
use crate::def::Version;

type R<T> = Result<T, Diagnostic>;

fn fail<T>(code: sc_api::diag::Code, msg: impl Into<String>) -> R<T> {
    Err(Diagnostic::error(code, msg))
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

/// Escapes a name. `pattern` also escapes the group wildcards `?` and `%`.
fn escape(name: &str, what: &str, pattern: bool) -> R<String> {
    if name.is_empty()
        || name
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || c == ';')
    {
        return fail(
            DEF0203,
            format!(
                "{what} name `{}` is empty or has white space or `;`",
                name.escape_debug()
            ),
        );
    }
    let mut out = String::with_capacity(name.len() + 2);
    if matches!(name, "-" | "+" | "(" | ")") || name.starts_with(['#', '"']) {
        out.push('\\');
    }
    for c in name.chars() {
        if matches!(c, '\\' | '[' | ']' | '*') || (pattern && matches!(c, '?' | '%')) {
            out.push('\\');
        }
        out.push(c);
    }
    Ok(out)
}

/// A name with an optional bus bit: `name[bit]`.
fn bit_name(name: &str, bit: Option<i32>, what: &str) -> R<String> {
    let mut s = escape(name, what, false)?;
    if let Some(b) = bit {
        if b < 0 {
            return fail(
                DEF0206,
                format!("{what} `{name}` has the negative bus bit {b}, which DEF cannot write"),
            );
        }
        let _ = write!(s, "[{b}]");
    }
    Ok(s)
}

fn corner(p: Point) -> String {
    format!("( {} {} )", p.x, p.y)
}

fn rect_text(r: Rect) -> String {
    format!("{} {}", corner(r.lo), corner(r.hi))
}

/// Remembers the names of one kind of object and rejects a second use.
struct Once(HashSet<String>);

impl Once {
    fn new() -> Self {
        Self(HashSet::new())
    }

    fn add(&mut self, what: &str, key: &str) -> R<()> {
        if self.0.insert(key.to_owned()) {
            Ok(())
        } else {
            fail(
                DEF0206,
                format!("two {what}s are named `{key}`, which the DEF reader rejects"),
            )
        }
    }
}

struct Writer<'a> {
    d: &'a Design,
    libs: &'a LibSet,
    six: bool,
    top: ModuleId,
}

/// Writes `d` as DEF text.
///
/// The design must be flat: one live module (the top) whose instances are library cells. The
/// output has `VERSION`, `DIVIDERCHAR "/"`, `BUSBITCHARS "[]"`, `DESIGN`, `UNITS`, `DIEAREA`,
/// the live rows in ID order, one `TRACKS` per track row, then `COMPONENTS`, `PINS`, `NETS`
/// (in net ID order), `BLOCKAGES`, `REGIONS` and `GROUPS`. Coordinates are in the library
/// database units. A section with no entries is left out. A region with no `TYPE` is the
/// inclusive region.
///
/// The round trip is: for a design that the loader built in build mode, writing it as 5.8,
/// reading the text and loading it in build mode gives a design that is `content_eq` to the
/// original. This holds for 6.0 too when every placed I/O pin has orientation `N` and a shape
/// that starts at (0, 0); DEF 6.0 gives a placed pin by its absolute shape and has no point or
/// orientation, so the reader places such a pin at the lower left corner of its shape with
/// orientation `N`, and the other pins keep their absolute shape but not the split into point,
/// orientation and relative shape. Not written, because DEF cannot say it: the placement
/// data of an unplaced instance or pin, a one-site row whose step is not the site width, the
/// bus declarations of the design, a constant net without connections.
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
/// cannot be written, `DEF0205` for a pin or port on a constant net and `DEF0206` for content
/// DEF cannot express.
pub fn write(d: &Design, version: Version) -> Result<String, Diagnostic> {
    if version == Version::V5_7 {
        return fail(
            DEF0204,
            "DEF 5.7 cannot be written; the writer writes DEF 5.8 and 6.0",
        );
    }
    let Some(top) = d.top else {
        return fail(DEF0206, "the design has no top module");
    };
    check_flat(d, top)?;
    let Some(libs) = d.libs.as_deref() else {
        return fail(DEF0206, "the design has no library set");
    };
    let Some(die) = d.die else {
        return fail(DEF0202, "the design has no die area");
    };
    let segs = (0..d.segs.len()).filter(|&i| *d.segs.alive.get(i)).count();
    if segs > 0 {
        return fail(
            DEF0206,
            format!("the design has {segs} route segments, which the DEF writer does not write"),
        );
    }
    let w = Writer {
        d,
        libs,
        six: version == Version::V6_0,
        top,
    };
    let mut out = String::new();
    let dbu = libs.dbu_per_micron();
    let design = escape(d.name(*d.modules.name.get(top.raw())), "design", false)?;
    let _ = write!(
        out,
        "VERSION {} ;\nDIVIDERCHAR \"/\" ;\nBUSBITCHARS \"[]\" ;\nDESIGN {design} ;\nUNITS DISTANCE MICRONS {dbu} ;\n\nDIEAREA {} ;\n",
        version.as_str(),
        rect_text(die),
    );
    let sections = [
        w.rows()?,
        w.tracks()?,
        Writer::section("COMPONENTS", w.components()?),
        Writer::section("PINS", w.pins()?),
        Writer::section("NETS", w.nets()?),
        Writer::section("BLOCKAGES", w.blockages()?),
        Writer::section("REGIONS", w.regions()?),
        Writer::section("GROUPS", w.groups()?),
    ];
    for s in sections.iter().filter(|s| !s.is_empty()) {
        out.push('\n');
        out.push_str(s);
    }
    out.push_str("\nEND DESIGN\n");
    Ok(out)
}

fn check_flat(d: &Design, top: ModuleId) -> R<()> {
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
    for i in (0..d.insts.len()).filter(|&i| *d.insts.alive.get(i)) {
        let name = d.name(*d.insts.name.get(i));
        if matches!(d.insts.master.get(i), MasterRef::Module(_)) {
            return fail(
                DEF0201,
                format!("instance `{name}` is an instance of a module"),
            );
        }
        if *d.insts.parent.get(i) != top {
            return fail(
                DEF0201,
                format!("instance `{name}` is not in the top module"),
            );
        }
    }
    Ok(())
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

    fn layer_name(&self, raw: u32, what: &str) -> R<String> {
        match self.libs.layers().get(raw as usize) {
            Some(l) => escape(&l.name, "layer", false),
            None => fail(
                DEF0206,
                format!("{what} is on layer {raw}, which the library set lacks"),
            ),
        }
    }

    fn rows(&self) -> R<String> {
        let t = &self.d.rows;
        let mut names = Once::new();
        let mut out = String::new();
        for i in (0..t.len()).filter(|&i| *t.alive.get(i)) {
            let raw = self.d.name(*t.name.get(i));
            names.add("row", raw)?;
            let name = escape(raw, "row", false)?;
            let site_raw = self.d.name(*t.site.get(i));
            let site = escape(site_raw, "site", false)?;
            let (n, step) = (*t.count.get(i), *t.step.get(i));
            let tail = if n == 0 {
                return fail(DEF0206, format!("row `{raw}` has no sites"));
            } else if n == 1 {
                // The loader gives a one-site row the site width as its step.
                if let Some(s) = self.libs.site(site_raw)
                    && step
                        != (Point {
                            x: self.libs.sites()[s.index()].size.x,
                            y: 0,
                        })
                {
                    return fail(
                        DEF0206,
                        format!("row `{raw}` has one site and a step other than the site width"),
                    );
                }
                format!("DO 1 BY 1 STEP {} {}", step.x, step.y)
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
                return fail(DEF0206, "a track row has no tracks");
            }
            let dir = match t.dir.get(i) {
                TrackDir::X => "X",
                TrackDir::Y => "Y",
            };
            let layer = self.layer_name(t.layer.get(i).raw(), "a track row")?;
            let _ = writeln!(
                out,
                "TRACKS {dir} {} DO {n} STEP {} LAYER {layer} ;",
                t.start.get(i),
                t.step.get(i)
            );
        }
        Ok(out)
    }

    fn placement(status: PlaceStatus, at: Point, o: Orient) -> String {
        match status {
            PlaceStatus::Unplaced => "+ UNPLACED".to_owned(),
            PlaceStatus::Placed => format!("+ PLACED {} {}", corner(at), orient(o)),
            PlaceStatus::Fixed => format!("+ FIXED {} {}", corner(at), orient(o)),
        }
    }

    fn inst_name(&self, i: u32) -> &str {
        self.d.name(*self.d.insts.name.get(i))
    }

    fn components(&self) -> R<Vec<String>> {
        let t = &self.d.insts;
        let mut names = Once::new();
        let mut out = Vec::new();
        for i in (0..t.len()).filter(|&i| *t.alive.get(i)) {
            names.add("component", self.inst_name(i))?;
            let name = escape(self.inst_name(i), "component", false)?;
            let MasterRef::LibCell(cell) = t.master.get(i) else {
                return fail(DEF0201, "an instance is not a library cell");
            };
            let master = escape(&self.libs.master(*cell).name, "master", false)?;
            let at = Point {
                x: *t.x.get(i),
                y: *t.y.get(i),
            };
            let place = Self::placement(*t.status.get(i), at, *t.orient.get(i));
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
        bit_name(self.d.name(*t.name.get(n.raw())), t.bit_of(n), "net")
    }

    fn pins(&self) -> R<Vec<String>> {
        let mut names = Once::new();
        let mut out = Vec::new();
        for port in self.top_ports() {
            let t = &self.d.ports;
            let pname = bit_name(self.d.name(*t.name.get(port.raw())), t.bit_of(port), "port")?;
            names.add("port", &pname)?;
            let Some(net) = t.net_of(port).filter(|n| self.d.nets.is_alive(*n)) else {
                return fail(
                    DEF0206,
                    format!("port `{pname}` has no net, which DEF needs"),
                );
            };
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
            let ios = self.d.io_pins_of(port);
            if ios.len() > 1 {
                return fail(
                    DEF0206,
                    format!("port `{pname}` has {} I/O pins, DEF has one", ios.len()),
                );
            }
            if let Some(&io) = ios.first() {
                line.push_str(&self.io_pin(io, &pname)?);
            }
            line.push_str(" ;");
            out.push(line);
        }
        Ok(out)
    }

    /// The `LAYER` and status of an I/O pin.
    fn io_pin(&self, io: IoPinId, pname: &str) -> R<String> {
        let table = &self.d.io_pins;
        let row = io.raw();
        let (status, at, orientation, shape) = (
            *table.status.get(row),
            *table.at.get(row),
            *table.orient.get(row),
            *table.shape.get(row),
        );
        let layer = table.layer_of(io);
        let mut out = String::new();
        if !self.six || status == PlaceStatus::Unplaced {
            if let Some(l) = layer {
                let name = self.layer_name(l.raw(), "an I/O pin")?;
                let _ = write!(out, " + LAYER {name} {}", rect_text(shape));
            }
            match status {
                PlaceStatus::Unplaced => {}
                PlaceStatus::Placed => {
                    let _ = write!(out, " + PLACED {} {}", corner(at), orient(orientation));
                }
                PlaceStatus::Fixed => {
                    let _ = write!(out, " + FIXED {} {}", corner(at), orient(orientation));
                }
            }
            return Ok(out);
        }
        let Some(l) = layer else {
            return fail(
                DEF0206,
                format!(
                    "pin `{pname}` is placed and has no layer shape; DEF 6.0 places a pin by its shape"
                ),
            );
        };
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
        let name = self.layer_name(l.raw(), "an I/O pin")?;
        let word = if status == PlaceStatus::Fixed {
            "FIXED"
        } else {
            "PLACED"
        };
        let _ = write!(out, " + LAYER {name} {} + {word}", rect_text(abs));
        Ok(out)
    }

    fn nets(&self) -> R<Vec<String>> {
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
                    continue;
                }
                return fail(
                    DEF0205,
                    format!(
                        "net `{}` is tied to a constant and has a connection; it needs a tie cell",
                        d.name(*d.nets.name.get(n))
                    ),
                );
            }
            let name = self.net_name(id)?;
            names.add("net", &name)?;
            let mut line = format!(" - {name}");
            for p in conns {
                let inst = d.pins.inst.get(p.raw()).raw();
                let comp = escape(self.inst_name(inst), "component", false)?;
                let pin = escape(d.name(*d.pins.port.get(p.raw())), "pin", false)?;
                let _ = write!(line, " ( {comp} {pin} )");
            }
            for p in &ports[n as usize] {
                let pn = bit_name(
                    d.name(*d.ports.name.get(p.raw())),
                    d.ports.bit_of(*p),
                    "port",
                )?;
                let _ = write!(line, " ( PIN {pn} )");
            }
            line.push_str(" ;");
            out.push(line);
        }
        Ok(out)
    }

    fn blockages(&self) -> R<Vec<String>> {
        let t = &self.d.blockages;
        let mut out = Vec::new();
        for i in (0..t.len()).filter(|&i| *t.alive.get(i)) {
            let id = sc_core::id::BlockageId::new(i);
            let kind = *t.kind.get(i);
            let density = *t.max_density.get(i);
            let layer = t.layer_of(id);
            let head = match (kind, layer) {
                (BlockageKind::Routing, Some(l)) => {
                    format!("LAYER {}", self.layer_name(l.raw(), "a blockage")?)
                }
                (BlockageKind::Routing, None) => {
                    return fail(DEF0206, "a routing blockage has no layer");
                }
                (_, Some(_)) => {
                    return fail(DEF0206, "a placement blockage has a layer");
                }
                (BlockageKind::Placement, None) => "PLACEMENT".to_owned(),
                (BlockageKind::PlacementSoft, None) if self.six => {
                    "PLACEMENT + SOFT 100".to_owned()
                }
                (BlockageKind::PlacementSoft, None) => "PLACEMENT + SOFT".to_owned(),
                (BlockageKind::PlacementPartial, None) => {
                    if !(0.0..=100.0).contains(&density) {
                        return fail(
                            DEF0206,
                            format!(
                                "a partial blockage has the density {density}, not in 0 to 100"
                            ),
                        );
                    }
                    format!("PLACEMENT + PARTIAL {density}")
                }
            };
            if kind != BlockageKind::PlacementPartial && density != 0.0 {
                return fail(DEF0206, "a blockage that is not partial has a density");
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
            let name = escape(raw, "region", false)?;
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
                        DEF0206,
                        format!(
                            "instance `{}` is in a group that does not exist",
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
            let name = escape(raw, "group", false)?;
            let mut list = Vec::new();
            for m in &members[i as usize] {
                list.push(escape(self.inst_name(m.raw()), "component", true)?);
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
                        DEF0206,
                        format!("group `{raw}` names a region that does not exist"),
                    );
                }
                let rn = escape(d.name(*d.regions.name.get(r.raw())), "region", false)?;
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

    use proptest::prelude::*;
    use sc_api::diag::{Code, Diagnostic};
    use sc_core::geom::{Orient, Point, Rect};
    use sc_db::{BlockageKind, Db, Design, MasterRef, PlaceStatus, PortDir, RegionKind};

    use super::*;
    use crate::codes::{DEF0008, DEF0201, DEF0202, DEF0203, DEF0204, DEF0205, DEF0206};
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
PINS 5 ;
 - a + NET n1 + DIRECTION INPUT + LAYER M2 ( -50 0 ) ( 50 100 ) + PLACED ( 500 0 ) N ;
 - y + NET n2 + DIRECTION OUTPUT + LAYER M2 ( 0 0 ) ( 100 100 ) + FIXED ( 900 9900 ) S ;
 - b[0] + NET d[0] + DIRECTION INOUT + LAYER M1 ( 0 0 ) ( 60 60 ) + COVER ( 100 100 ) E ;
 - c + NET n3 + DIRECTION INPUT ;
 - e + NET n4 + DIRECTION FEEDTHRU + LAYER M1 ( 0 0 ) ( 40 40 ) ;
END PINS
NETS 8 ;
 - n1 ( PIN a ) ( u1 A ) ( u2 A ) ;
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

    fn build(src: &str) -> Db {
        let mut db = db_with_libs();
        let mut txn = db.begin();
        load(&parse(src), opts(), &mut txn).unwrap_or_else(|d| panic!("{d:#?}"));
        let _ = txn.commit("def");
        db
    }

    fn design(db: &Db) -> Design {
        db.snapshot().design
    }

    fn written(db: &Db, v: Version) -> String {
        write(&design(db), v).unwrap_or_else(|d| panic!("{d:#?}"))
    }

    fn error(db: &Db, v: Version) -> Diagnostic {
        write(&design(db), v).expect_err("expected an error")
    }

    /// Writes, reads and loads; returns the text and the new database.
    fn round(db: &Db, v: Version) -> (String, Db) {
        let text = written(db, v);
        let (def, diags) =
            read::read(text.as_bytes(), "w.def").unwrap_or_else(|d| panic!("{d:#?}\n{text}"));
        assert!(
            diags.iter().all(|d| d.code != DEF0008),
            "{diags:#?}\n{text}"
        );
        let mut db2 = db_with_libs();
        let mut txn = db2.begin();
        load(&def, opts(), &mut txn).unwrap_or_else(|d| panic!("{d:#?}\n{text}"));
        let _ = txn.commit("def");
        (text, db2)
    }

    fn assert_same(a: &Db, b: &Db, text: &str) {
        assert!(design(a).content_eq(&design(b)), "{text}");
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
    fn round_trip_physical() {
        let db = build(RICH);
        let (text, db2) = round(&db, Version::V5_8);
        assert_same(&db, &db2, &text);
        // The structure survived, not only the equality: this is not an empty design.
        let d = design(&db2);
        assert_eq!(d.rows.len(), 4);
        assert_eq!(d.tracks.len(), 3);
        assert_eq!(d.blockages.len(), 6);
        assert_eq!(d.regions.len(), 3);
        assert_eq!(d.groups.len(), 4);
        assert_eq!(d.io_pins.len(), 5);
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
                let id = sc_core::id::NetId::new(i);
                let n = db2.name(*d.nets.name.get(i)).to_owned();
                match d.nets.bit_of(id) {
                    Some(b) => format!("{n}[{b}]"),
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
    fn names_are_escaped() {
        let mut db = build(RICH);
        let top = design(&db).top.unwrap();
        let mut txn = db.begin();
        for n in ["#hash", "-", "a*b", "back\\slash", "\"q"] {
            txn.add_net(n, top).unwrap();
        }
        let _ = txn.commit("names");
        let (text, db2) = round(&db, Version::V5_8);
        assert!(text.contains("\\#hash"), "{text}");
        assert!(text.contains("- \\- ;"), "{text}");
        assert!(text.contains("a\\*b"), "{text}");
        assert!(text.contains("back\\\\slash"), "{text}");
        assert_same(&db, &db2, &text);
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
        // The absolute shape of every placed pin is kept.
        let (a, b) = (design(&db), design(&db2));
        for i in 0..a.io_pins.len() {
            let id = sc_core::id::IoPinId::new(i);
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

    #[test]
    fn six_oh_pin_round_trip_is_exact_for_upright_shapes() {
        // A pin whose shape starts at the origin and has orientation N keeps its
        // placement point and its shape in DEF 6.0.
        let src = format!(
            "{HEAD}DIEAREA ( 0 0 ) ( 20000 10000 ) ;\nROW r0 core 0 0 N DO 10 BY 1 STEP 230 0 ;\nPINS 2 ;\n - a + NET n + DIRECTION INPUT + LAYER M2 ( 0 0 ) ( 50 100 ) + FIXED ( 500 40 ) N ;\n - b + NET n + DIRECTION INPUT + LAYER M2 ( 0 0 ) ( 50 100 ) ;\nEND PINS\nEND DESIGN\n"
        );
        let db = build(&src);
        let (text, db2) = round(&db, Version::V6_0);
        assert_same(&db, &db2, &text);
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
        let top = design(&db).top.unwrap();
        let mut txn = db.begin();
        let sub = txn.add_module("sub");
        let _ = txn.commit("sub");
        let e = error(&db, Version::V5_8);
        assert_eq!(e.code, DEF0201, "{e:?}");
        // An instance of a module is not flat either, even when the module is the top.
        let mut db = build(RICH);
        let mut txn = db.begin();
        txn.add_inst("h", top, MasterRef::Module(top)).unwrap();
        let _ = txn.commit("h");
        assert_eq!(error(&db, Version::V5_8).code, DEF0201);
        let _ = sub;
    }

    #[test]
    fn constant_net_pins_rejected() {
        let mut db = build(RICH);
        let d = design(&db);
        let n3 = (0..d.nets.len())
            .find(|&i| db.name(*d.nets.name.get(i)) == "n3")
            .map(sc_core::id::NetId::new)
            .unwrap();
        let mut txn = db.begin();
        txn.set_net_constant(n3, Some(true)).unwrap();
        let _ = txn.commit("const");
        // A port is on the net.
        let e = error(&db, Version::V5_8);
        assert_eq!(e.code, DEF0205, "{e:?}");
        // A live instance pin on a constant net.
        let mut db = build(RICH);
        let d = design(&db);
        let top = d.top.unwrap();
        let u4 = (0..d.insts.len())
            .find(|&i| db.name(*d.insts.name.get(i)) == "u4")
            .map(sc_core::id::InstId::new)
            .unwrap();
        let mut txn = db.begin();
        let c0 = txn.add_const_net(top, false).unwrap();
        let pin = *txn.design().pins_of(u4).first().unwrap();
        txn.connect(pin, Some(c0)).unwrap();
        let _ = txn.commit("tie");
        assert_eq!(error(&db, Version::V6_0).code, DEF0205);
    }

    #[test]
    fn constant_net_without_connections_is_not_written() {
        let mut db = build(RICH);
        let top = design(&db).top.unwrap();
        let mut txn = db.begin();
        txn.add_const_net(top, false).unwrap();
        let _ = txn.commit("const");
        let text = written(&db, Version::V5_8);
        assert!(!text.contains("<const0>"), "{text}");
    }

    #[test]
    fn other_errors() {
        let db = build(RICH);
        assert_eq!(error(&db, Version::V5_7).code, DEF0204);
        let top = design(&db).top.unwrap();
        // No die area.
        let mut d1 = build(RICH);
        let mut txn = d1.begin();
        txn.set_die(None).unwrap();
        let _ = txn.commit("die");
        assert_eq!(error(&d1, Version::V5_8).code, DEF0202);
        // A name with white space.
        let mut d2 = build(RICH);
        let mut txn = d2.begin();
        txn.add_net("a b", top).unwrap();
        let _ = txn.commit("name");
        assert_eq!(error(&d2, Version::V5_8).code, DEF0203);
        let mut d3 = build(RICH);
        let mut txn = d3.begin();
        txn.add_net("a;b", top).unwrap();
        let _ = txn.commit("name");
        assert_eq!(error(&d3, Version::V5_8).code, DEF0203);
        // A region with no rule has no DEF form.
        let mut d4 = build(RICH);
        let mut txn = d4.begin();
        let r = txn.add_region("plain", RegionKind::Plain);
        txn.add_region_rect(
            r,
            Rect {
                lo: Point { x: 0, y: 0 },
                hi: Point { x: 10, y: 10 },
            },
        )
        .unwrap();
        let _ = txn.commit("region");
        assert_eq!(error(&d4, Version::V5_8).code, DEF0206);
        // A second I/O pin on a port.
        let mut d5 = build(RICH);
        let mut txn = d5.begin();
        txn.add_io_pin(sc_core::id::PortId::new(0)).unwrap();
        let _ = txn.commit("io");
        assert_eq!(error(&d5, Version::V5_8).code, DEF0206);
        // A placed pin without a shape has no DEF 6.0 form.
        let mut d6 = build(RICH);
        let mut txn = d6.begin();
        let io = sc_core::id::IoPinId::new(3);
        txn.place_io_pin(io, Point { x: 10, y: 10 }, Orient::N, PlaceStatus::Placed)
            .unwrap();
        let _ = txn.commit("place");
        assert_eq!(error(&d6, Version::V6_0).code, DEF0206);
        let _ = written(&d6, Version::V5_8);
        // A route segment is not written.
        let mut d7 = build(RICH);
        let mut txn = d7.begin();
        let m1 = d7_layer(&txn);
        txn.add_seg(
            sc_core::id::NetId::new(0),
            m1,
            Point { x: 0, y: 0 },
            Point { x: 100, y: 0 },
            10,
        )
        .unwrap();
        let _ = txn.commit("seg");
        assert_eq!(error(&d7, Version::V5_8).code, DEF0206);
        // A row whose step is not along the row.
        let mut d8 = build(RICH);
        let mut txn = d8.begin();
        txn.add_row(
            "bad",
            "core",
            Point { x: 0, y: 0 },
            Orient::N,
            3,
            Point { x: 10, y: 10 },
        );
        let _ = txn.commit("row");
        assert_eq!(error(&d8, Version::V5_8).code, DEF0206);
        // Two components of one name.
        let mut d9 = build(RICH);
        let mut txn = d9.begin();
        let lib = d9_cell(&txn);
        txn.add_inst("u1", top, MasterRef::LibCell(lib)).unwrap();
        let _ = txn.commit("dup");
        assert_eq!(error(&d9, Version::V5_8).code, DEF0206);
    }

    fn d7_layer(txn: &sc_db::Txn<'_>) -> sc_core::id::LayerId {
        txn.design().libs.as_ref().unwrap().layer("M1").unwrap()
    }

    fn d9_cell(txn: &sc_db::Txn<'_>) -> sc_core::id::LibCellId {
        txn.design().libs.as_ref().unwrap().cell("BUF").unwrap()
    }

    #[test]
    fn writer_emits_written_rows() {
        let db = build(RICH);
        let mut met: BTreeSet<(&str, &str)> = BTreeSet::new();
        for v in [Version::V5_8, Version::V6_0] {
            let text = written(&db, v);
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

    fn plan() -> impl Strategy<Value = Plan> {
        let coord = -5000..5000_i32;
        let rect = [coord.clone(), coord.clone(), coord.clone(), coord.clone()];
        (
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
            prop::collection::vec(
                (
                    0..3_u8,
                    0..5_u8,
                    prop::option::of((
                        0..2_u8,
                        coord.clone(),
                        coord.clone(),
                        1..300_i32,
                        1..300_i32,
                    )),
                    0..4_u8,
                    coord.clone(),
                    coord.clone(),
                    0..8_u8,
                ),
                0..5,
            ),
            prop::collection::vec((0..4_u8, 0..2_u8, rect.clone(), 0..4_u8), 0..5),
            prop::collection::vec((0..3_u8, prop::collection::vec(rect, 1..4)), 0..3),
            prop::collection::vec(prop::option::of(0..4_u8), 7),
        )
            .prop_map(
                |(rows, tracks, comps, nets, pin_nets, ports, blockages, regions, groups)| Plan {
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
                writeln!(s, " - u{i} {} {place} ;", masters[usize::from(*m)]).unwrap();
            }
            s.push_str("END COMPONENTS\n");
        }
        let mut missing_shape = false;
        if !p.ports.is_empty() {
            writeln!(s, "PINS {} ;", p.ports.len()).unwrap();
            for (i, (dir, net, shape, st, x, y, o)) in p.ports.iter().enumerate() {
                let dir = ["INPUT", "OUTPUT", "INOUT"][usize::from(*dir)];
                let net = *net % p.nets;
                let shape_s = shape
                    .map(|(l, a, b, w, h)| {
                        format!(" + LAYER {} ( {a} {b} ) ( {} {} )", layer(l), a + w, b + h)
                    })
                    .unwrap_or_default();
                let o = ORIENTS[usize::from(*o)];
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
                    " - p{i} + NET n{net} + DIRECTION {dir}{shape_s}{place} ;"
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
                on_net[usize::from(n % p.nets)].push(format!("( u{i} A )"));
            }
            if let Some(n) = y {
                on_net[usize::from(n % p.nets)].push(format!("( u{i} Y )"));
            }
        }
        for (i, (_, net, ..)) in p.ports.iter().enumerate() {
            on_net[usize::from(*net % p.nets)].push(format!("( PIN p{i} )"));
        }
        writeln!(s, "NETS {} ;", p.nets).unwrap();
        for (n, conns) in on_net.iter().enumerate() {
            writeln!(s, " - n{n} {} ;", conns.join(" ")).unwrap();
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
                members[usize::from(*g)].push(format!("u{i}"));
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
            let loaded = load(&parse(&src), opts(), &mut txn);
            prop_assert!(loaded.is_ok(), "{:?}\n{}", loaded.err(), src);
            let _ = txn.commit("def");
            let (text, db2) = round(&db, Version::V5_8);
            prop_assert!(design(&db).content_eq(&design(&db2)), "{}\n{}", src, text);
            prop_assert_eq!(&text, &written(&db2, Version::V5_8));
            match write(&design(&db), Version::V6_0) {
                Ok(six) => {
                    prop_assert!(!missing_shape);
                    let (_, db3) = round(&db, Version::V6_0);
                    prop_assert_eq!(&six, &written(&db3, Version::V6_0));
                }
                Err(e) => {
                    prop_assert!(missing_shape, "{e:?}");
                    prop_assert_eq!(e.code, DEF0206);
                }
            }
        }
    }

    fn _unused(_: Code, _: BlockageKind, _: PortDir, _: Diagnostic) {
        let _ = (DEF0202, DEF0203);
    }
}
