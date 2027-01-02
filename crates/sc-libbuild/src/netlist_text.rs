//! The text of a netlist for `pass.run` and the pass tests: the header `sc.netlist 1`, the
//! library lines (`liberty`, `tech_lef`, `cell_lef`, paths relative to the text) and structural
//! Verilog. It is read into a database of its own (our Verilog reader and the library build) and
//! written back by our writer. The passes run in `sc_synth::host::run_netlist` on
//! [`NetlistText::db_mut`].
//! It lives here, a crate that may read files, because `sc-synth` may not (`[readers]` of
//! `xtask/layers.toml`) and both `pass.run` (`sc-cmd-pass`) and the pass cases of `sc-synth` read
//! it: one parser.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use craft_api::diag::{Code, Diagnostic};
use craft_core::geom::{Orient, Point, Rect};
use craft_core::id::{InstId, PortId};
use craft_core::names::NameLookup;
use craft_db::{Db, PlaceStatus};

use crate::codes::{
    LB0148, LB0149, LB0150, LB0151, LB0152, LB0153, LB0154, LB0155, LB0160, LB0164,
};

/// The SDC commands a `sdc` line may hold: the clocks and their transition, the input and
/// output delays, the loads of the ports, the marks and limits, and a path exception. Every
/// other command is `LB0151`.
const SDC_COMMANDS: &[&str] = &[
    "create_clock",
    "set_clock_transition",
    "set_input_delay",
    "set_output_delay",
    "set_input_transition",
    "set_load",
    "set_dont_touch",
    "set_max_fanout",
    "set_multicycle_path",
];

/// The names of the orientations in a `place` line.
const ORIENTS: &[(&str, Orient)] = &[
    ("N", Orient::N),
    ("S", Orient::S),
    ("E", Orient::E),
    ("W", Orient::W),
    ("FN", Orient::FN),
    ("FS", Orient::FS),
    ("FE", Orient::FE),
    ("FW", Orient::FW),
];

/// A netlist read from text, in a database of its own.
pub struct NetlistText {
    db: Db,
    /// The library lines of the text, as read, for `print`.
    header: Vec<String>,
    /// The notes and warnings of the library build, the reader and the loader.
    notes: Vec<Diagnostic>,
    /// The `sdc` lines as read (the command of each, without the key), for `print`.
    sdc: Vec<String>,
    /// The `wire_rc` line: resistance in kOhm per um and capacitance in fF per um.
    wire_rc: Option<(f64, f64)>,
}

/// One `row` line: `row <name> <site> <x> <y> <orientation> <count> <step x> <step y>`, the
/// fields of a DEF `ROW` statement (origin and step in DBU).
struct RowLine {
    name: String,
    site: String,
    origin: Point,
    orient: Orient,
    count: u32,
    step: Point,
}

/// One `place` or `pin` line: the line number, the name, the point in DBU, the orientation and
/// whether it is fixed.
struct PlaceLine {
    line: usize,
    name: String,
    at: Point,
    orient: Orient,
    fixed: bool,
}

fn line_error(code: Code, file: &str, line: usize, what: &str) -> Vec<Diagnostic> {
    vec![Diagnostic::new(
        code,
        format!("{file}, line {line}: {what}"),
    )]
}

/// The path of a library line: the rest of the line, with or without quotes.
fn line_path(rest: &str) -> &str {
    let t = rest.trim();
    t.strip_prefix('"')
        .and_then(|t| t.strip_suffix('"'))
        .unwrap_or(t)
}

/// What the library lines of a text give.
#[derive(Default)]
struct LibLines {
    liberty: Option<crate::SourceFile>,
    tech_lef: Option<crate::SourceFile>,
    cell_lefs: Vec<crate::SourceFile>,
    /// The line of the first library line, for the errors of the build.
    first_line: usize,
    /// The `sdc` lines: the line number and the command.
    sdc: Vec<(usize, String)>,
    /// The `wire_rc` line.
    wire_rc: Option<(f64, f64)>,
    /// The `die` line: its line number and the corners in DBU.
    die: Option<(usize, Rect)>,
    /// The `place` lines.
    places: Vec<PlaceLine>,
    /// The `pin` lines.
    pins: Vec<PlaceLine>,
    /// The `row` lines.
    rows: Vec<RowLine>,
}

/// The header and the library lines of a text, and where the Verilog starts.
struct Head {
    lib: LibLines,
    /// The library lines as written, for `print`.
    header: Vec<String>,
    /// The byte offset of the first line after them.
    offset: usize,
    /// The line of the header line, counted from 1.
    header_line: usize,
}

fn bad_line(code: Code, file: &str, line: usize, what: &str) -> Vec<Diagnostic> {
    line_error(code, file, line, what)
}

/// An integer field of a `die`, `place` or `pin` line.
fn int_field(f: &str, what: &str, file: &str, line: usize) -> Result<i32, Vec<Diagnostic>> {
    f.parse::<i32>().map_err(|_| {
        bad_line(
            LB0152,
            file,
            line,
            &format!("{what} is `{f}`, not an integer in database units"),
        )
    })
}

/// A non-negative number field of a `wire_rc` line.
fn rc_field(f: &str, what: &str, file: &str, line: usize) -> Result<f64, Vec<Diagnostic>> {
    match f.parse::<f64>() {
        Ok(v) if v.is_finite() && v >= 0.0 => Ok(v),
        _ => Err(bad_line(
            LB0152,
            file,
            line,
            &format!("{what} is `{f}`, not a number of at least 0"),
        )),
    }
}

/// One `place` or `pin` line: `<name> <x> <y>` and, for `place`, an optional orientation and
/// the word `fixed`.
fn place_line(
    key: &str,
    rest: &str,
    file: &str,
    line: usize,
) -> Result<PlaceLine, Vec<Diagnostic>> {
    let f: Vec<&str> = rest.split_whitespace().collect();
    if f.len() < 3 || (key == "pin" && f.len() != 3) {
        return Err(bad_line(
            LB0152,
            file,
            line,
            &format!(
                "a `{key}` line is `{key} <name> <x> <y>`{}",
                if key == "place" {
                    " with an optional orientation and `fixed`"
                } else {
                    ""
                }
            ),
        ));
    }
    let at = Point {
        x: int_field(f[1], "x", file, line)?,
        y: int_field(f[2], "y", file, line)?,
    };
    let mut orient = Orient::N;
    let mut fixed = false;
    for (n, w) in f[3..].iter().enumerate() {
        if *w == "fixed" && !fixed {
            fixed = true;
        } else if let Some((_, o)) = ORIENTS.iter().find(|(k, _)| k == w)
            && n == 0
        {
            orient = *o;
        } else {
            return Err(bad_line(
                LB0152,
                file,
                line,
                &format!("`{w}` is not an orientation (N, S, E, W, FN, FS, FE, FW), then `fixed`"),
            ));
        }
    }
    Ok(PlaceLine {
        line,
        name: f[0].to_owned(),
        at,
        orient,
        fixed,
    })
}

/// One `row` line.
fn row_line(rest: &str, file: &str, line: usize) -> Result<RowLine, Vec<Diagnostic>> {
    let fields: Vec<&str> = rest.split_whitespace().collect();
    let num = |text: &str, what: &str| {
        text.parse::<i32>().map_err(|_| {
            bad_line(
                LB0164,
                file,
                line,
                &format!("{what} is `{text}`, not an integer in database units"),
            )
        })
    };
    let [
        name,
        site,
        x_text,
        y_text,
        orient_text,
        count_text,
        step_x,
        step_y,
    ] = fields[..]
    else {
        return Err(bad_line(
            LB0164,
            file,
            line,
            "a `row` line is `row <name> <site> <x> <y> <orientation> <count> <step x> <step y>`",
        ));
    };
    let Some(&(_, orient)) = ORIENTS.iter().find(|(k, _)| *k == orient_text) else {
        return Err(bad_line(
            LB0164,
            file,
            line,
            &format!("`{orient_text}` is not an orientation (N, S, E, W, FN, FS, FE, FW)"),
        ));
    };
    let count = count_text
        .parse::<u32>()
        .ok()
        .filter(|&c| c > 0)
        .ok_or_else(|| {
            bad_line(
                LB0164,
                file,
                line,
                &format!("the count is `{count_text}`, not a whole number of at least 1"),
            )
        })?;
    Ok(RowLine {
        name: name.to_owned(),
        site: site.to_owned(),
        origin: Point {
            x: num(x_text, "x")?,
            y: num(y_text, "y")?,
        },
        orient,
        count,
        step: Point {
            x: num(step_x, "the step x")?,
            y: num(step_y, "the step y")?,
        },
    })
}

/// Reads one `sdc`, `wire_rc`, `die`, `row`, `place` or `pin` line into `lib`.
fn extra_line(
    lib: &mut LibLines,
    key: &str,
    rest: &str,
    file: &str,
    line: usize,
) -> Result<(), Vec<Diagnostic>> {
    match key {
        "sdc" => {
            let cmd = rest.split_whitespace().next().unwrap_or("");
            if !SDC_COMMANDS.contains(&cmd) {
                return Err(bad_line(
                    LB0151,
                    file,
                    line,
                    &format!(
                        "`{cmd}` is not a command of a `sdc` line; the commands are {}",
                        SDC_COMMANDS.join(", ")
                    ),
                ));
            }
            lib.sdc.push((line, rest.to_owned()));
        }
        "wire_rc" => {
            let f: Vec<&str> = rest.split_whitespace().collect();
            let [r, c] = f[..] else {
                return Err(bad_line(
                    LB0152,
                    file,
                    line,
                    "a `wire_rc` line is `wire_rc <kOhm per um> <fF per um>`",
                ));
            };
            if lib.wire_rc.is_some() {
                return Err(bad_line(
                    LB0152,
                    file,
                    line,
                    "a second `wire_rc` line: the text has one",
                ));
            }
            lib.wire_rc = Some((
                rc_field(r, "the resistance", file, line)?,
                rc_field(c, "the capacitance", file, line)?,
            ));
        }
        "die" => {
            let f: Vec<&str> = rest.split_whitespace().collect();
            let [x0, y0, x1, y1] = f[..] else {
                return Err(bad_line(
                    LB0152,
                    file,
                    line,
                    "a `die` line is `die <x0> <y0> <x1> <y1>` in database units",
                ));
            };
            if lib.die.is_some() {
                return Err(bad_line(
                    LB0152,
                    file,
                    line,
                    "a second `die` line: the text has one",
                ));
            }
            let lo = Point {
                x: int_field(x0, "x0", file, line)?,
                y: int_field(y0, "y0", file, line)?,
            };
            let hi = Point {
                x: int_field(x1, "x1", file, line)?,
                y: int_field(y1, "y1", file, line)?,
            };
            if hi.x < lo.x || hi.y < lo.y {
                return Err(bad_line(
                    LB0152,
                    file,
                    line,
                    "the corners of a `die` line are not in order (lower left, then upper right)",
                ));
            }
            lib.die = Some((line, Rect { lo, hi }));
        }
        "row" => lib.rows.push(row_line(rest, file, line)?),
        "place" => lib.places.push(place_line(key, rest, file, line)?),
        _ => lib.pins.push(place_line(key, rest, file, line)?),
    }
    Ok(())
}

/// The line `sc.netlist 1`: its line number (from 1) and the byte offset after it.
fn find_header(text: &str, file: &str) -> Result<(usize, usize), Vec<Diagnostic>> {
    let mut offset = 0usize;
    for (i, l) in text.split_inclusive('\n').enumerate() {
        offset += l.len();
        if l.trim().is_empty() {
            continue;
        }
        if l.trim() != "sc.netlist 1" {
            return Err(line_error(
                LB0148,
                file,
                i + 1,
                "the first line is not `sc.netlist 1`",
            ));
        }
        return Ok((i + 1, offset));
    }
    Err(line_error(LB0148, file, 1, "the text is empty"))
}

/// Reads the header line and the library lines. Lines end with `\n` or `\r\n`.
fn parse_head(text: &str, file: &str, base: &std::path::Path) -> Result<Head, Vec<Diagnostic>> {
    let (header_line, mut offset) = find_header(text, file)?;
    let mut lib = LibLines::default();
    let mut header = Vec::new();
    for (n, l) in text[offset..].split_inclusive('\n').enumerate() {
        let line = header_line + n + 1;
        let t = l.trim();
        if t.is_empty() {
            offset += l.len();
            continue;
        }
        let (key, rest) = t.split_once(' ').unwrap_or((t, ""));
        if matches!(key, "sdc" | "wire_rc" | "die" | "row" | "place" | "pin") {
            extra_line(&mut lib, key, rest.trim(), file, line)?;
            offset += l.len();
            continue;
        }
        if !matches!(key, "liberty" | "tech_lef" | "cell_lef") {
            break;
        }
        let path = base.join(line_path(rest));
        let bytes = std::fs::read(&path).map_err(|e| {
            line_error(
                LB0149,
                file,
                line,
                &format!("cannot read `{}`: {e}", path.display()),
            )
        })?;
        let source = crate::SourceFile {
            path: path.display().to_string(),
            bytes,
        };
        let twice = || {
            line_error(
                LB0148,
                file,
                line,
                &format!("a second `{key}` line: the text has one"),
            )
        };
        match key {
            "liberty" if lib.liberty.is_some() => return Err(twice()),
            "liberty" => lib.liberty = Some(source),
            "tech_lef" if lib.tech_lef.is_some() => return Err(twice()),
            "tech_lef" => lib.tech_lef = Some(source),
            _ => lib.cell_lefs.push(source),
        }
        if lib.first_line == 0 {
            lib.first_line = line;
        }
        header.push(t.to_owned());
        offset += l.len();
    }
    Ok(Head {
        lib,
        header,
        offset,
        header_line,
    })
}

/// The constraint and placement lines of a text, as read.
struct Extras {
    sdc: Vec<(usize, String)>,
    die: Option<(usize, Rect)>,
    rows: Vec<RowLine>,
    places: Vec<PlaceLine>,
    pins: Vec<PlaceLine>,
}

impl Extras {
    fn is_empty(&self) -> bool {
        self.sdc.is_empty()
            && self.die.is_none()
            && self.rows.is_empty()
            && self.places.is_empty()
            && self.pins.is_empty()
    }
}

/// The name of a port of the top module as a `pin` line writes it: `a` or `a[3]`.
fn port_name(d: &craft_db::Design, p: u32) -> String {
    let n = d.name(*d.ports.name.get(p));
    match *d.ports.bit.get(p) {
        i32::MIN => n.to_owned(),
        b => craft_core::names::bus_bit_name(n, b),
    }
}

/// The leaf instances of a design by their path from the top: `g0` in the top module, `u0/g1`
/// in the module of the instance `u0`. A module with more than one instance has no path for
/// what is in it (the leaf instances are one object of the database for all of them), so it
/// and what is below it are left out.
fn inst_paths(d: &craft_db::Design) -> Vec<(String, InstId)> {
    let Some(top) = d.top else {
        return Vec::new();
    };
    let mut uses: BTreeMap<u32, u32> = BTreeMap::new();
    let mut by_module: BTreeMap<u32, Vec<InstId>> = BTreeMap::new();
    for i in 0..d.insts.len() {
        let id = InstId::new(i);
        if !d.insts.is_alive(id) {
            continue;
        }
        by_module
            .entry(d.insts.parent.get(i).raw())
            .or_default()
            .push(id);
        if let craft_db::MasterRef::Module(m) = *d.insts.master.get(i) {
            *uses.entry(m.raw()).or_default() += 1;
        }
    }
    let mut out = Vec::new();
    let mut stack = vec![(top, String::new())];
    while let Some((m, prefix)) = stack.pop() {
        for &id in by_module.get(&m.raw()).into_iter().flatten() {
            let path = format!("{prefix}{}", d.inst_name(id));
            match *d.insts.master.get(id.raw()) {
                craft_db::MasterRef::Module(sub) => {
                    if uses.get(&sub.raw()) == Some(&1) {
                        stack.push((sub, craft_core::hier_name::prefix_of(&path)));
                    }
                }
                craft_db::MasterRef::LibCell(_) => out.push((path, id)),
            }
        }
    }
    out
}

/// Puts the constraints, the die and the placement of a text into the database.
fn apply_extras(
    db: &mut Db,
    x: &Extras,
    file: &str,
    notes: &mut Vec<Diagnostic>,
) -> Result<(), Vec<Diagnostic>> {
    let d = db.snapshot().design;
    let all = inst_paths(&d);
    let mut count: BTreeMap<&str, u32> = BTreeMap::new();
    for (path, _) in &all {
        *count.entry(path).or_default() += 1;
    }
    let insts: BTreeMap<&str, InstId> = all.iter().map(|(p, i)| (p.as_str(), *i)).collect();
    let mut ports: BTreeMap<String, PortId> = BTreeMap::new();
    for p in 0..d.ports.len() {
        let id = PortId::new(p);
        if *d.ports.alive.get(p) && Some(*d.ports.module.get(p)) == d.top {
            ports.insert(port_name(&d, p), id);
        }
    }
    let mut cmds = Vec::new();
    if !x.sdc.is_empty() {
        let mut src = String::new();
        for (_, c) in &x.sdc {
            src.push_str(c);
            src.push('\n');
        }
        let (c, diags) = sc_io::sdc::read(src.as_bytes(), file)?;
        notes.extend(diags);
        cmds = c;
    }
    let mut t = db.begin();
    let fail = |e: craft_db::DbError, line: usize| line_error(LB0150, file, line, &format!("{e}"));
    if !cmds.is_empty() {
        let line = x.sdc.first().map_or(0, |(l, _)| *l);
        t.add_constraints("netlist.sdc", "default", cmds)
            .map_err(|e| fail(e, line))?;
    }
    if let Some((line, r)) = x.die {
        t.set_die(Some(r)).map_err(|e| fail(e, line))?;
    }
    for r in &x.rows {
        t.add_row(&r.name, &r.site, r.origin, r.orient, r.count, r.step);
    }
    let status = |fixed: bool| {
        if fixed {
            PlaceStatus::Fixed
        } else {
            PlaceStatus::Placed
        }
    };
    let mut seen = BTreeSet::new();
    for p in &x.places {
        if count.get(p.name.as_str()).is_some_and(|&n| n > 1) {
            return Err(line_error(
                LB0160,
                file,
                p.line,
                &format!(
                    "`{}` is the path of more than one instance (an escaped name has a `/`)",
                    p.name
                ),
            ));
        }
        let Some(&inst) = insts.get(p.name.as_str()) else {
            return Err(line_error(
                LB0153,
                file,
                p.line,
                &format!(
                    "`{}` is no instance of the design by its path from the top",
                    p.name
                ),
            ));
        };
        if !seen.insert(inst) {
            return Err(line_error(
                LB0152,
                file,
                p.line,
                &format!("`{}` is placed twice", p.name),
            ));
        }
        t.place(inst, p.at, p.orient, status(p.fixed))
            .map_err(|e| fail(e, p.line))?;
    }
    for p in &x.pins {
        let Some(&port) = ports.get(&p.name) else {
            return Err(line_error(
                LB0153,
                file,
                p.line,
                &format!("`{}` is no port of the top module", p.name),
            ));
        };
        let pin = t.add_io_pin(port).map_err(|e| fail(e, p.line))?;
        t.place_io_pin(pin, p.at, p.orient, status(p.fixed))
            .map_err(|e| fail(e, p.line))?;
    }
    let _ = t.commit("pass.netlist.place");
    Ok(())
}

impl NetlistText {
    /// Reads a netlist text: the header `sc.netlist 1`, the library lines and structural
    /// Verilog. The library paths are relative to `base`. `file` names the text in the
    /// diagnostics. Lines end with `\n` or `\r\n`.
    ///
    /// # Errors
    /// `LB0148` for a header or library line that is wrong (a second `liberty` or `tech_lef`
    /// line, a missing one), `LB0149` for a file that cannot be read, `LB0150` for a library
    /// that does not load, the diagnostics of the library build, then those of the Verilog
    /// reader and loader. The notes of a read that succeeds are in [`NetlistText::notes`].
    pub fn read(
        text: &str,
        file: &str,
        base: &std::path::Path,
    ) -> Result<NetlistText, Vec<Diagnostic>> {
        let head = parse_head(text, file, base)?;
        let (Some(liberty), Some(tech_lef)) = (head.lib.liberty, head.lib.tech_lef) else {
            return Err(line_error(
                LB0148,
                file,
                head.header_line + 1,
                "a `liberty` line and a `tech_lef` line are needed",
            ));
        };
        let first_line = head.lib.first_line;
        let sdc_text: Vec<String> = head.lib.sdc.iter().map(|(_, c)| c.clone()).collect();
        let built = crate::build(
            &crate::LibInputs {
                liberty,
                tech_lef,
                cell_lefs: head.lib.cell_lefs,
            },
            "pass.netlist",
        )?;
        let mut notes = built.diags;
        let loaded = craft_db::LoadedLib {
            path: "pass.netlist".to_owned(),
            digest: built.digest,
            library: std::sync::Arc::new(built.library),
        };
        let libs = craft_db::LibSet::from_libraries("tt", vec![loaded]).map_err(|e| {
            line_error(
                LB0150,
                file,
                first_line,
                &format!("the library does not load: {e:?}"),
            )
        })?;
        let mut db = Db::new();
        let (netlist, d) = craft_verilog::read(&text.as_bytes()[head.offset..], file)?;
        notes.extend(d);
        let mut t = db.begin();
        t.set_libs(libs).map_err(|e| {
            line_error(
                LB0150,
                file,
                first_line,
                &format!("the library does not set: {e}"),
            )
        })?;
        let (_, d) = sc_io::verilog::load(&[netlist], None, &mut t)?;
        notes.extend(d);
        let _ = t.commit("pass.netlist");
        let extras = Extras {
            sdc: head.lib.sdc,
            die: head.lib.die,
            rows: head.lib.rows,
            places: head.lib.places,
            pins: head.lib.pins,
        };
        if !extras.is_empty() {
            // Rows alone time nothing: the note is for the lines the timer reads.
            let timed = !(extras.sdc.is_empty()
                && extras.die.is_none()
                && extras.places.is_empty()
                && extras.pins.is_empty());
            if timed && head.lib.wire_rc.is_none() {
                notes.push(Diagnostic::new(
                    LB0154,
                    format!(
                        "{file}: no `wire_rc` line, the wire resistance and capacitance are the layer average of the technology file"
                    ),
                ));
            }
            apply_extras(&mut db, &extras, file, &mut notes)?;
        }
        Ok(NetlistText {
            db,
            header: head.header,
            notes,
            sdc: sdc_text,
            wire_rc: head.lib.wire_rc,
        })
    }

    /// Reads a netlist text that has no library lines: the header `sc.netlist 1` and structural
    /// Verilog, in a database that holds `libs` (a library set the caller built once, for the
    /// cases that share one). A library line in the text is an error, as the Verilog reader
    /// takes it for a module.
    ///
    /// # Errors
    /// `LB0148` for a wrong header, `LB0150` for a library set that does not set, then the
    /// diagnostics of the Verilog reader and loader.
    pub fn read_with_libs(
        text: &str,
        file: &str,
        libs: craft_db::LibSet,
    ) -> Result<NetlistText, Vec<Diagnostic>> {
        let (header_line, offset) = find_header(text, file)?;
        let mut db = Db::new();
        let (netlist, mut notes) = craft_verilog::read(&text.as_bytes()[offset..], file)?;
        let mut t = db.begin();
        t.set_libs(libs).map_err(|e| {
            line_error(
                LB0150,
                file,
                header_line,
                &format!("the library does not set: {e}"),
            )
        })?;
        let (_, d) = sc_io::verilog::load(&[netlist], None, &mut t)?;
        notes.extend(d);
        let _ = t.commit("pass.netlist");
        Ok(NetlistText {
            db,
            header: Vec::new(),
            notes,
            sdc: Vec::new(),
            wire_rc: None,
        })
    }

    /// The notes and warnings of the read: the library build, the Verilog reader and the loader.
    /// The caller emits them; none is dropped here.
    #[must_use]
    pub fn notes(&self) -> &[Diagnostic] {
        &self.notes
    }

    /// The wire resistance (kOhm per um) and capacitance (fF per um) of the `wire_rc` line, for
    /// the knobs `wire.signal_r_kohm_per_um` and `wire.signal_c_ff_per_um`; `None` leaves the
    /// layer average of the technology file.
    #[must_use]
    pub fn wire_rc(&self) -> Option<(f64, f64)> {
        self.wire_rc
    }

    /// The text of the netlist: the header, the lines of the constraints and the placement and
    /// the Verilog of our own writer. The `place` and `pin` lines are those of the database
    /// now, so a pass that placed a cell shows it.
    ///
    /// # Errors
    /// The error of the writer (`VLG02xx`), `LB0155` for a placed instance that has no path
    /// from the top, `LB0160` for two placed instances with one path.
    pub fn print(&self) -> Result<String, Diagnostic> {
        let v = sc_io::verilog::write(&self.db.snapshot().design)?;
        let mut out = String::from("sc.netlist 1\n");
        for l in &self.header {
            out.push_str(l);
            out.push('\n');
        }
        if let Some((r, c)) = self.wire_rc {
            let _ = writeln!(out, "wire_rc {r} {c}");
        }
        for c in &self.sdc {
            let _ = writeln!(out, "sdc {c}");
        }
        self.print_placement(&mut out)?;
        out.push_str(&v);
        Ok(out)
    }

    /// The `die`, `row`, `pin` and `place` lines of the database.
    fn print_placement(&self, out: &mut String) -> Result<(), Diagnostic> {
        let d = self.db.snapshot().design;
        if let Some(r) = d.die {
            let _ = writeln!(out, "die {} {} {} {}", r.lo.x, r.lo.y, r.hi.x, r.hi.y);
        }
        for r in 0..d.rows.len() {
            if !*d.rows.alive.get(r) {
                continue;
            }
            let o = *d.rows.orient.get(r);
            let (at, step) = (*d.rows.origin.get(r), *d.rows.step.get(r));
            let _ = writeln!(
                out,
                "row {} {} {} {} {} {} {} {}",
                d.name(*d.rows.name.get(r)),
                d.name(*d.rows.site.get(r)),
                at.x,
                at.y,
                ORIENTS
                    .iter()
                    .find(|(_, k)| *k == o)
                    .map_or("N", |(n, _)| *n),
                *d.rows.count.get(r),
                step.x,
                step.y
            );
        }
        let tail = |o: Orient, status: PlaceStatus| {
            let name = ORIENTS
                .iter()
                .find(|(_, k)| *k == o)
                .map_or("N", |(n, _)| *n);
            let mut t = String::new();
            if o != Orient::N {
                let _ = write!(t, " {name}");
            }
            if status == PlaceStatus::Fixed {
                t.push_str(" fixed");
            }
            t
        };
        for p in 0..d.ports.len() {
            let port = PortId::new(p);
            if !*d.ports.alive.get(p) || Some(*d.ports.module.get(p)) != d.top {
                continue;
            }
            for pin in d.io_pins_of(port) {
                let i = pin.raw();
                let status = *d.io_pins.status.get(i);
                if status == PlaceStatus::Unplaced {
                    continue;
                }
                let at = *d.io_pins.at.get(i);
                let _ = writeln!(
                    out,
                    "pin {} {} {}{}",
                    port_name(&d, p),
                    at.x,
                    at.y,
                    tail(*d.io_pins.orient.get(i), status)
                );
            }
        }
        let all = inst_paths(&d);
        let mut seen_path: BTreeSet<&str> = BTreeSet::new();
        let paths: BTreeMap<InstId, &str> = all.iter().map(|(p, i)| (*i, p.as_str())).collect();
        for i in 0..d.insts.len() {
            let inst = InstId::new(i);
            let status = *d.insts.status.get(i);
            if !d.insts.is_alive(inst) || status == PlaceStatus::Unplaced {
                continue;
            }
            let Some(name) = paths.get(&inst) else {
                return Err(Diagnostic::new(
                    LB0155,
                    format!(
                        "instance `{}` is placed and has no path from the top: a module on the \
                         way has more than one instance, or the top does not reach it",
                        d.inst_name(i)
                    ),
                ));
            };
            if !seen_path.insert(name) {
                return Err(Diagnostic::new(
                    LB0160,
                    format!(
                        "the placed instance `{}` has the path `{name}` of another placed \
                         instance (an escaped name has a `/`)",
                        d.inst_name(i)
                    ),
                ));
            }
            let _ = writeln!(
                out,
                "place {name} {} {}{}",
                *d.insts.x.get(i),
                *d.insts.y.get(i),
                tail(*d.insts.orient.get(i), status)
            );
        }
        Ok(())
    }

    /// The database of the text.
    #[must_use]
    pub fn db(&self) -> &Db {
        &self.db
    }

    /// The database of the text, to run a pass on it.
    pub fn db_mut(&mut self) -> &mut Db {
        &mut self.db
    }

    /// The database of the text, by value (a netlist subject owns it while a pass runs).
    #[must_use]
    pub fn into_db(self) -> Db {
        self.db
    }
}
