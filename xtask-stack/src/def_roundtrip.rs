//! `cargo xtask bench def-roundtrip`: the round trip of a DEF that `OpenROAD` routed.
//!
//! `OpenROAD` (`SC_OPENROAD`, run as a process only) places and routes a generated sky130
//! netlist (`netlist()`: 16 flops in a ring of `xor` gates, fixed by `FLOPS`, so the netlist
//! is always the same) and writes the routed DEF. `sc` then reads that DEF into a database
//! with the sky130 libraries, writes it as DEF 5.8, reads that back and writes it again.
//! The checks (`check`):
//!
//! - the read and the load give no unknown (`DEF0004`) or out-of-version (`DEF0008`)
//!   construct and no error, and no ignored (`DEF0003`) wiring, `VIAS` or `GCELLGRID`
//!   construct (the data of a special net is ignored by design);
//! - the `NETS` section of the written file equals the one `OpenROAD` wrote, net by net:
//!   the connections as a set and the routing (wires with their end extensions, vias with
//!   their orientation, rectangle patches) as sets, both read by a small parser of this
//!   module and not by the DEF reader (the writer emits one statement per row, so the
//!   text itself differs);
//! - the routing of the regular nets that this parser reads from the file equals the route
//!   rows of the database that the DEF reader loaded;
//! - the database of the written file holds equal content (every table, so the special
//!   wiring, via definitions and the gcell grid too);
//! - the second written text equals the first (a fixed point).
//!
//! The same check runs on the committed copy of such a file (`FIXTURE`) in the unit tests,
//! which do not need `OpenROAD`, together with controls that must fail: a writer that
//! changes a coordinate, a via or the fixed point, and a file whose independent reading
//! disagrees with the loaded rows. The fixture is the output of this command (see
//! `bench/reference/routed-def/README.md` for its source), kept because it is small and
//! reference data; regenerate it with `--update-fixture`.
//!
//! Not part of CI (the flow needs `nix develop .#ref`).

#![allow(
    clippy::many_single_char_names,
    clippy::too_many_lines,
    clippy::type_complexity,
    reason = "a small parser and set comparisons over tuples (x, y, layer, extension)"
)]

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use sc_db::{Db, LibSet};
use sc_io::def::{self, LoadOptions, Version};

/// The routed DEF of this flow, as `OpenROAD` wrote it.
const FIXTURE: &str = include_str!("../../bench/reference/routed-def/routed.def");

/// The flops of the generated netlist.
const FLOPS: usize = 16;

/// The generated netlist: flop `i` is fed by the `xor` of flop `i + 1` and flop `i + 5`
/// (modulo `FLOPS`), except that the first two take the inputs `a` and `b`; `y` is the `xor`
/// of two flops. All cells are sky130 high-density cells.
pub fn netlist() -> String {
    let mut t = String::from("module top (clk, a, b, y);\n  input clk, a, b;\n  output y;\n");
    for i in 0..FLOPS {
        let _ = writeln!(t, "  wire q{i}, d{i};");
    }
    for i in 0..FLOPS {
        let second = match i {
            0 => "a".to_owned(),
            1 => "b".to_owned(),
            _ => format!("q{}", (i + 5) % FLOPS),
        };
        let _ = writeln!(
            t,
            "  sky130_fd_sc_hd__xor2_1 x{i} (.A(q{}), .B({second}), .X(d{i}));",
            (i + 1) % FLOPS
        );
        let _ = writeln!(
            t,
            "  sky130_fd_sc_hd__dfxtp_1 f{i} (.CLK(clk), .D(d{i}), .Q(q{i}));"
        );
    }
    t.push_str("  sky130_fd_sc_hd__xor2_1 xo (.A(q3), .B(q9), .X(y));\nendmodule\n");
    t
}

/// The cells `netlist()` uses.
const CELLS: [&str; 2] = ["xor2_1", "dfxtp_1"];

/// The Tcl script of the flow. `{hd}`, `{netlist}` and `{def}` are replaced.
const SCRIPT: &str = "read_lef {hd}/sky130_fd_sc_hd__nom.tlef\n\
    {cells}\
    read_liberty {hd}/sky130_fd_sc_hd__tt_025C_1v80.lib\n\
    read_verilog {netlist}\n\
    link_design top\n\
    initialize_floorplan -utilization 30 -aspect_ratio 1 -core_space 2 -site unithd\n\
    make_tracks\n\
    add_global_connection -net VDD -pin_pattern {^VPWR$} -power\n\
    add_global_connection -net VSS -pin_pattern {^VGND$} -ground\n\
    global_connect\n\
    set_voltage_domain -power VDD -ground VSS\n\
    define_pdn_grid -name grid\n\
    add_pdn_stripe -layer met1 -followpins -width 0.48\n\
    add_pdn_stripe -layer met4 -width 1.6 -pitch 20 -offset 6\n\
    add_pdn_connect -layers {met1 met4}\n\
    pdngen\n\
    place_pins -hor_layers met3 -ver_layers met2\n\
    global_placement -skip_io\n\
    global_placement\n\
    detailed_placement\n\
    set_routing_layers -signal met1-met5\n\
    global_route\n\
    detailed_route\n\
    write_def {def}\n";

/// What `check` found.
#[derive(Debug)]
pub struct Report {
    /// Route rows (wires) and vias of the design.
    pub segs: u32,
    pub vias: u32,
    pub via_defs: u32,
    pub gcell_lines: u32,
    /// The DEF 5.8 text that `sc` wrote.
    pub written: String,
}

type Pt = (i32, i32);

/// What one net of a `NETS` section holds, as sets.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
struct NetRouting {
    /// `(instance or PIN, pin)`.
    conns: BTreeSet<(String, String)>,
    /// `(layer, from, to, extension at from, extension at to)` with the ends ordered.
    wires: BTreeSet<(String, Pt, Pt, Option<i32>, Option<i32>)>,
    /// `(via, point, orientation)`.
    vias: BTreeSet<(String, Pt, String)>,
    /// `(layer, low corner, high corner)` of a `RECT` patch.
    rects: BTreeSet<(String, Pt, Pt)>,
}

/// The nets of a `NETS` section by name.
type Routing = BTreeMap<String, NetRouting>;

const ORIENTS: [&str; 8] = ["N", "S", "W", "E", "FN", "FS", "FW", "FE"];

/// The `NETS` section of `text`, read by a small parser of its own that knows only what
/// `OpenROAD` and the writer emit: `( inst pin )`, `+ USE`, `+ ROUTED`, `NEW`,
/// `( x y [ext] )` with `*`, via names with an optional orientation, and `RECT`. A path point
/// that equals the one before it is a via position, not a wire.
fn parse_nets(text: &str) -> Result<Routing> {
    let toks: Vec<&str> = text.split_whitespace().collect();
    let Some(start) = toks
        .windows(2)
        .position(|w| w[0] == "NETS" && w[1].parse::<u32>().is_ok())
    else {
        bail!("no NETS section");
    };
    let mut nets = Routing::new();
    let mut i = start + 3; // past `NETS n ;`
    while i < toks.len() && toks[i] != "END" {
        // `- name`, the connections, then `+ ...` until `;`.
        let name = toks[i + 1].to_owned();
        i += 2;
        let mut net = NetRouting::default();
        let (mut layer, mut cur): (Option<&str>, Option<(Pt, Option<i32>)>) = (None, None);
        while toks[i] != ";" {
            match toks[i] {
                "+" => match toks[i + 1] {
                    "USE" => i += 3,
                    "ROUTED" | "FIXED" | "COVER" | "NOSHIELD" => {
                        layer = Some(toks[i + 2]);
                        cur = None;
                        i += 3;
                    }
                    other => bail!("net {name}: unexpected `+ {other}`"),
                },
                "NEW" => {
                    layer = Some(toks[i + 1]);
                    cur = None;
                    i += 2;
                }
                "(" => {
                    let close = (i..toks.len())
                        .find(|&k| toks[k] == ")")
                        .context("unterminated `(`")?;
                    let inner = &toks[i + 1..close];
                    i = close + 1;
                    let Some(l) = layer else {
                        let [inst, pin] = inner else {
                            bail!("net {name}: a connection of {inner:?}");
                        };
                        net.conns.insert(((*inst).to_owned(), (*pin).to_owned()));
                        continue;
                    };
                    let (x, y, ext) = match inner {
                        [x, y] => (*x, *y, None),
                        [x, y, e] => (
                            *x,
                            *y,
                            Some(e.parse().with_context(|| format!("extension `{e}`"))?),
                        ),
                        _ => bail!("net {name}: a point of {inner:?}"),
                    };
                    let coord = |t: &str, old: Option<i32>| -> Result<i32> {
                        if t == "*" {
                            old.with_context(|| format!("net {name}: `*` without a point"))
                        } else {
                            t.parse()
                                .with_context(|| format!("net {name}: coordinate `{t}`"))
                        }
                    };
                    let pt = (coord(x, cur.map(|c| c.0.0))?, coord(y, cur.map(|c| c.0.1))?);
                    if let Some((prev, prev_ext)) = cur
                        && prev != pt
                    {
                        let row = if prev <= pt {
                            (l.to_owned(), prev, pt, prev_ext, ext)
                        } else {
                            (l.to_owned(), pt, prev, ext, prev_ext)
                        };
                        net.wires.insert(row);
                    }
                    cur = Some((pt, ext));
                }
                "RECT" => {
                    // `RECT ( dx1 dy1 dx2 dy2 )`, relative to the last point.
                    let (at, _) =
                        cur.with_context(|| format!("net {name}: RECT before any point"))?;
                    let l = layer.context("RECT before any layer")?;
                    let d: Vec<i32> = toks[i + 2..i + 6]
                        .iter()
                        .map(|t| t.parse().with_context(|| format!("RECT value `{t}`")))
                        .collect::<Result<_>>()?;
                    net.rects.insert((
                        l.to_owned(),
                        (at.0 + d[0], at.1 + d[1]),
                        (at.0 + d[2], at.1 + d[3]),
                    ));
                    i += 7;
                }
                w => {
                    // A via, with an optional orientation.
                    let (at, _) =
                        cur.with_context(|| format!("net {name}: `{w}` before any point"))?;
                    let orient = match toks.get(i + 1) {
                        Some(o) if ORIENTS.contains(o) => {
                            i += 1;
                            (*o).to_owned()
                        }
                        _ => "N".to_owned(),
                    };
                    net.vias.insert((w.to_owned(), at, orient));
                    i += 1;
                }
            }
        }
        i += 1;
        if nets.insert(name.clone(), net).is_some() {
            bail!("net {name} twice");
        }
    }
    Ok(nets)
}

/// The names of the nets in the `SPECIALNETS` section of `text`.
fn special_names(text: &str) -> BTreeSet<String> {
    let toks: Vec<&str> = text.split_whitespace().collect();
    let Some(start) = toks
        .windows(2)
        .position(|w| w[0] == "SPECIALNETS" && w[1].parse::<u32>().is_ok())
    else {
        return BTreeSet::new();
    };
    let mut out = BTreeSet::new();
    let mut prev = ";";
    for w in toks[start + 2..].windows(2) {
        if w[0] == "-" && prev == ";" {
            out.insert(w[1].to_owned());
        }
        if w[0] == "END" {
            break;
        }
        prev = w[0];
    }
    out
}

/// The first difference between two readings of `NETS`, as a message; `what` names the
/// pair. Connections are compared only when `conns` is set.
fn diff_nets(a: &Routing, b: &Routing, what: &str, conns: bool) -> Option<String> {
    if a.len() != b.len() {
        return Some(format!("{what}: {} nets against {}", a.len(), b.len()));
    }
    for (name, x) in a {
        let Some(y) = b.get(name) else {
            return Some(format!("{what}: net {name} is missing on the right"));
        };
        if conns && x.conns != y.conns {
            return Some(format!(
                "{what}: net {name}: connections {:?} against {:?}",
                x.conns, y.conns
            ));
        }
        if x.wires != y.wires {
            let l: Vec<_> = x.wires.difference(&y.wires).take(2).collect();
            let r: Vec<_> = y.wires.difference(&x.wires).take(2).collect();
            return Some(format!(
                "{what}: net {name}: wires only left {l:?}, only right {r:?}"
            ));
        }
        if x.vias != y.vias {
            let l: Vec<_> = x.vias.difference(&y.vias).take(2).collect();
            let r: Vec<_> = y.vias.difference(&x.vias).take(2).collect();
            return Some(format!(
                "{what}: net {name}: vias only left {l:?}, only right {r:?}"
            ));
        }
        if x.rects != y.rects {
            let l: Vec<_> = x.rects.difference(&y.rects).take(2).collect();
            let r: Vec<_> = y.rects.difference(&x.rects).take(2).collect();
            return Some(format!(
                "{what}: net {name}: rectangles only left {l:?}, only right {r:?}"
            ));
        }
    }
    None
}

/// The route rows of the regular nets of the design in the same form, without connections.
/// Nets without rows are left out, as `parse_nets` keeps them empty (see `non_empty`).
fn design_routing(db: &Db) -> Result<Routing> {
    use sc_core::id::{SegId, ViaId};
    use sc_db::{RouteKind, SegForm, ViaRef};
    let d = db.snapshot().design;
    let libs = d.libs.as_ref().context("no libraries")?;
    let net = |n: sc_core::id::NetId| db.name(*d.nets.name.get(n.raw())).to_owned();
    let mut out = Routing::new();
    for i in 0..d.segs.len() {
        let r = d.segs.row(SegId::new(i));
        if r.kind == RouteKind::Special {
            continue;
        }
        let layer = libs.layers()[r.layer.index()].name.clone();
        let (a, b) = ((r.a.x, r.a.y), (r.b.x, r.b.y));
        let n = out.entry(net(r.net)).or_default();
        match r.form {
            SegForm::Path => {
                let row = if a <= b {
                    (layer, a, b, r.ext_a, r.ext_b)
                } else {
                    (layer, b, a, r.ext_b, r.ext_a)
                };
                n.wires.insert(row);
            }
            SegForm::Rect => {
                n.rects.insert((layer, a, b));
            }
            SegForm::Virtual => bail!("row {i}: a virtual connection"),
        }
    }
    for i in 0..d.vias.len() {
        let r = d.vias.row(ViaId::new(i));
        if r.kind == RouteKind::Special {
            continue;
        }
        let name = match r.via {
            ViaRef::Lib(v) => libs.vias()[v as usize].name.clone(),
            ViaRef::Design(v) => db.name(*d.via_defs.name.get(v.raw())).to_owned(),
        };
        out.entry(net(r.net)).or_default().vias.insert((
            name,
            (r.at.x, r.at.y),
            format!("{:?}", r.orient),
        ));
    }
    Ok(out)
}

/// The nets of `r` that have routing, without their connections: what `design_routing` can
/// give.
fn non_empty(r: &Routing) -> Routing {
    r.iter()
        .filter(|(_, n)| !(n.wires.is_empty() && n.vias.is_empty() && n.rects.is_empty()))
        .map(|(k, n)| {
            (
                k.clone(),
                NetRouting {
                    conns: BTreeSet::new(),
                    ..n.clone()
                },
            )
        })
        .collect()
}

/// The routing that `text` has, against the rows of `db`.
fn compare_to_db(db: &Db, text: &str) -> Result<Routing> {
    let file = parse_nets(text)?;
    if let Some(m) = diff_nets(
        &non_empty(&file),
        &design_routing(db)?,
        "file against rows",
        false,
    ) {
        bail!("{m}");
    }
    Ok(file)
}

fn load_db(libs: &LibSet, text: &str, what: &str) -> Result<Db> {
    let (parsed, mut diags) = def::read::read(text.as_bytes(), what)
        .map_err(|d| anyhow::anyhow!("{what}: read failed: {d:#?}"))?;
    let mut db = Db::new();
    let mut txn = db.begin();
    txn.set_libs(libs.clone())
        .map_err(|e| anyhow::anyhow!("{e:?}"))?;
    let (_, more) = def::load(
        &parsed,
        LoadOptions {
            require_placed: true,
        },
        &mut txn,
    )
    .map_err(|d| anyhow::anyhow!("{what}: load failed: {d:#?}"))?;
    diags.extend(more);
    let _ = txn.commit("def");
    let bad: Vec<_> = diags
        .iter()
        .filter(|d| match d.code().as_str() {
            "DEF0004" | "DEF0008" => true,
            // An ignored construct is allowed unless it is wiring, a via definition or the
            // gcell grid. The data of a special net (`USE`, connections) is ignored by design.
            "DEF0003" => d
                .payload
                .get("context")
                .and_then(|c| c.as_str())
                .is_none_or(|c| c.contains("wiring") || matches!(c, "NETS" | "VIAS" | "GCELLGRID")),
            _ => false,
        })
        .collect();
    if !bad.is_empty() {
        bail!("{what}: ignored wiring, unknown or out-of-version constructs: {bad:#?}");
    }
    Ok(db)
}

/// Writes a design as DEF 5.8 text; the real writer, or a broken one in a control.
type Writer<'a> = &'a dyn Fn(&sc_db::Design) -> Result<String>;

/// The DEF 5.8 writer of `sc_io`.
fn real_writer(d: &sc_db::Design) -> Result<String> {
    def::write(d, Version::V5_8)
        .map(|w| w.text)
        .map_err(|d| anyhow::anyhow!("write failed: {}", d.message))
}

/// The round trip of `text`, a routed DEF, against `libs`.
///
/// # Errors
/// Any check of the module header that fails.
pub fn check(libs: &LibSet, text: &str) -> Result<Report> {
    check_with(libs, text, &real_writer)
}

/// `check` with the writer given.
fn check_with(libs: &LibSet, text: &str, write: Writer<'_>) -> Result<Report> {
    let db1 = load_db(libs, text, "routed.def")?;
    let d1 = db1.snapshot().design;
    // The routing rows against the file, read by the parser of this module.
    let file = compare_to_db(&db1, text)?;
    let w1 = write(&d1)?;
    // The written file against the file, net by net. The writer lists every net of the
    // database in `NETS`, so a net that the file has only in `SPECIALNETS` is there too, with
    // no connection and no routing; only such nets may be extra.
    let special = special_names(text);
    let mut written = parse_nets(&w1)?;
    written.retain(|name, n| {
        file.contains_key(name) || !(special.contains(name) && *n == NetRouting::default())
    });
    if let Some(m) = diff_nets(&file, &written, "file against written file", true) {
        bail!("{m}");
    }
    let db2 = load_db(libs, &w1, "written.def")?;
    let d2 = db2.snapshot().design;
    if !d1.content_eq(&d2) {
        bail!("the written file does not read back to the same design");
    }
    let w2 = write(&d2)?;
    if w1 != w2 {
        bail!("the second write differs from the first");
    }
    let routed = non_empty(&file);
    if routed.is_empty()
        || routed.values().all(|n| n.vias.is_empty())
        || routed.values().all(|n| n.rects.is_empty())
        || d1.via_defs.is_empty()
    {
        bail!("the DEF has no routing, no vias, no rectangle patches or no via definitions");
    }
    Ok(Report {
        segs: d1.segs.len(),
        vias: d1.vias.len(),
        via_defs: d1.via_defs.len(),
        gcell_lines: d1.gcell_grid.len(),
        written: w1,
    })
}

/// Runs the flow and returns the routed DEF text.
fn flow(out: &Path) -> Result<String> {
    let hd = PathBuf::from(
        std::env::var_os("SC_SKY130_HD")
            .context("SC_SKY130_HD is not set (run inside `nix develop .#ref`)")?,
    );
    let bin = crate::reference::binary("OpenROAD", "SC_OPENROAD", "bin/openroad")?;
    std::fs::create_dir_all(out)?;
    let v = out.join("top.v");
    std::fs::write(&v, netlist())?;
    let def_path = out.join("routed.def");
    let mut cells = String::new();
    for c in CELLS {
        let _ = writeln!(
            cells,
            "read_lef {}/cells/sky130_fd_sc_hd__{c}.lef",
            hd.display()
        );
    }
    let tcl = SCRIPT
        .replace("{cells}", &cells)
        .replace("{hd}", &hd.display().to_string())
        .replace("{netlist}", &v.display().to_string())
        .replace("{def}", &def_path.display().to_string());
    let script = out.join("flow.tcl");
    std::fs::write(&script, tcl)?;
    let log = crate::reference::run_script("OpenROAD", &bin, &script)?;
    std::fs::write(out.join("flow.log"), &log)?;
    std::fs::read_to_string(&def_path).with_context(|| format!("no {}", def_path.display()))
}

/// The suite: routes, checks and prints the counts.
///
/// # Errors
/// The flow, the library build or a check fails.
pub fn run(root: &Path, update_fixture: bool) -> Result<()> {
    let out = root.join("out/def-roundtrip");
    let text = flow(&out)?;
    let libs = crate::timing::design::sky130()?;
    let r = check(&libs, &text)?;
    std::fs::write(out.join("written.def"), &r.written)?;
    println!(
        "routed DEF round trip: {} route rows, {} vias, {} via definitions, {} gcell lines; \
         routing equal to the file read by an independent parser, fixed point",
        r.segs, r.vias, r.via_defs, r.gcell_lines
    );
    if update_fixture {
        let p = root.join("bench/reference/routed-def/routed.def");
        std::fs::create_dir_all(p.parent().context("no parent")?)?;
        std::fs::write(&p, &text)?;
        println!("updated {}", p.display());
    } else if text != FIXTURE {
        println!("note: the routed DEF differs from the committed fixture");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn libs() -> LibSet {
        crate::timing::design::sky130().unwrap()
    }

    #[test]
    fn netlist_is_stable() {
        let n = netlist();
        assert_eq!(n.lines().count(), 3 + FLOPS + 2 * FLOPS + 2);
        assert!(n.contains("xor2_1 x1 (.A(q2), .B(b), .X(d1));"));
    }

    #[test]
    fn fixture_round_trips() {
        let r = check(&libs(), FIXTURE).unwrap();
        assert!(r.segs > 100 && r.vias > 100, "{r:?}");
        assert!(r.via_defs == 3 && r.gcell_lines == 2, "{r:?}");
        assert_eq!(parse_nets(FIXTURE).unwrap().len(), 36);
    }

    #[test]
    fn parser_reads_extensions_orientations_and_patches() {
        let text = "NETS 2 ;\n - n ( PIN a ) ( x0 B ) + USE SIGNAL\n + ROUTED met3 ( 10 20 0 ) ( 50 * )\n \
                    NEW met2 ( 90 20 ) ( * 60 7 ) NEW met2 ( 50 90 ) M2M3_PR FS\n \
                    NEW met1 ( 100 200 ) RECT ( -30 -7 0 7 ) ;\n - m ( u Y ) ;\nEND NETS\n";
        let nets = parse_nets(text).unwrap();
        let n = &nets["n"];
        assert_eq!(
            n.conns,
            [("PIN", "a"), ("x0", "B")]
                .map(|(a, b)| (a.to_owned(), b.to_owned()))
                .into()
        );
        let w = |l: &str, a, b, ea, eb| (l.to_owned(), a, b, ea, eb);
        assert_eq!(
            n.wires,
            [
                w("met3", (10, 20), (50, 20), Some(0), None),
                w("met2", (90, 20), (90, 60), None, Some(7)),
            ]
            .into()
        );
        assert_eq!(
            n.vias,
            [("M2M3_PR".to_owned(), (50, 90), "FS".to_owned())].into()
        );
        assert_eq!(n.rects, [("met1".to_owned(), (70, 193), (100, 207))].into());
        assert!(nets["m"].wires.is_empty());
    }

    /// A reading of the file that disagrees with the loaded rows is an error that names the
    /// net and the difference: a moved end, another end extension, another layer.
    #[test]
    fn a_file_that_disagrees_with_the_rows_is_an_error() {
        let db = load_db(&libs(), FIXTURE, "fixture").unwrap();
        assert!(compare_to_db(&db, FIXTURE).is_ok());
        for (from, to, want) in [
            ("( 3910 * )", "( 3911 * )", "3911"),
            ("( 460 19380 0 )", "( 460 19380 5 )", "Some(5)"),
            ("ROUTED met3 ( 460", "ROUTED met4 ( 460", "met4"),
        ] {
            let bad = FIXTURE.replacen(from, to, 1);
            assert_ne!(bad, FIXTURE, "{from}");
            let e = compare_to_db(&db, &bad).unwrap_err().to_string();
            assert!(e.contains("net a:") && e.contains(want), "{from}: {e}");
        }
        // A via with another orientation.
        let bad = FIXTURE.replacen(
            "NEW met2 ( 3910 19380 ) M2M3_PR",
            "NEW met2 ( 3910 19380 ) M2M3_PR FS",
            1,
        );
        let e = compare_to_db(&db, &bad).unwrap_err().to_string();
        assert!(e.contains("net a:") && e.contains("FS"), "{e}");
    }

    /// Writers that break one thing each must fail the check, with the reason.
    #[test]
    fn broken_writers_are_found() {
        let libs = libs();
        let run = |f: &dyn Fn(String) -> String| {
            check_with(&libs, FIXTURE, &|d| real_writer(d).map(f))
                .unwrap_err()
                .to_string()
        };
        let e = run(&|t| t.replacen("( 3910 19380 )", "( 3911 19380 )", 1));
        assert!(
            e.contains("net a:") && e.contains("3911") && e.contains("3910"),
            "{e}"
        );
        let e = run(&|t| t.replacen("( 3910 19380 ) M2M3_PR", "( 3910 19380 ) M1M2_PR", 1));
        assert!(
            e.contains("net a:") && e.contains("M2M3_PR") && e.contains("M1M2_PR"),
            "{e}"
        );
        let e = run(&|t| t.replacen("( PIN a )", "( PIN b )", 1));
        assert!(e.contains("connections"), "{e}");
        // A writer that drops a net.
        let e = run(&|t| {
            let from = t.find("\n - a (").unwrap();
            let to = from + t[from..].find(" ;\n").unwrap() + 2;
            format!("{}{}", &t[..from], &t[to..])
        });
        assert!(e.contains("36 nets against 35"), "{e}");
        // A writer that adds a net the file does not have, even an empty one.
        let e = run(&|t| t.replacen("\n - a (", "\n - extra ;\n - a (", 1));
        assert!(e.contains("36 nets against 37"), "{e}");
        // A writer whose second output differs from its first.
        let calls = std::cell::Cell::new(0);
        let e = check_with(&libs, FIXTURE, &|d| {
            calls.set(calls.get() + 1);
            real_writer(d).map(|t| {
                if calls.get() > 1 {
                    format!("{t}# again\n")
                } else {
                    t
                }
            })
        })
        .unwrap_err()
        .to_string();
        assert!(e.contains("second write differs"), "{e}");
        // A writer that changes the special wiring is caught by the equal-content check.
        let e = run(&|t| {
            t.replacen(
                "( 2300 38080 ) ( 41400 38080 )",
                "( 2300 38080 ) ( 41300 38080 )",
                1,
            )
        });
        assert!(e.contains("does not read back"), "{e}");
    }
}
