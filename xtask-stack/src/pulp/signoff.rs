//! `bench corpus signoff-link`: checks that `OpenROAD` links the sign-off files of a variant
//! (the ones `bench synth-compare --buffering full` keeps, or any folder with `netlist.v` and
//! `design.def`) and places every instance where the DEF says.
//!
//! `OpenROAD` (`SC_OPENROAD`, `nix develop .#ref`) reads the `TECH_LEF` and `SC_LEF` of the
//! sky130hd platform of OpenROAD-flow-scripts (`SC_ORFS`, the files `bench place-eval` reads),
//! the LEF files of `--lef` (views of black boxes), the Liberty file (`SC_SKY130_HD`), the
//! hierarchical netlist, `link_design <top>` (which flattens it and names each instance by the
//! path of instance names joined with `/`), then the DEF with `read_def -floorplan_initialize`
//! (die, rows, pins) and `read_def -incremental` (the placement of the linked instances), and
//! writes name, placed flag, location, orientation and master of every instance. The command
//! reads the `COMPONENTS` of the DEF with our reader and fails unless both name the same
//! instances, every instance is placed at the location and orientation of its component, and
//! the log has no `[ERROR`. Not part of CI.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::Path;

use anyhow::{Context, Result, bail};
use sc_def::{DefOrient, Placement};

/// One placed component: location and orientation as `OpenROAD` names it.
type Place = (i32, i32, &'static str);

/// The orientation of a DEF component in the names of `OpenROAD` (`dbOrientType`).
fn or_orient(o: DefOrient) -> &'static str {
    match o {
        DefOrient::N => "R0",
        DefOrient::W => "R90",
        DefOrient::S => "R180",
        DefOrient::E => "R270",
        DefOrient::Fn => "MY",
        DefOrient::Fe => "MYR90",
        DefOrient::Fs => "MX",
        DefOrient::Fw => "MXR90",
    }
}

/// The components of the DEF text by name (as our reader gives it, without escapes); an
/// unplaced component has `None`.
fn def_components(text: &[u8]) -> Result<BTreeMap<String, Option<Place>>> {
    let (def, _) = sc_def::read(text, "design.def").map_err(|d| {
        anyhow::anyhow!(
            "our DEF reader refuses the file: {}",
            d.first().map_or(String::new(), |d| d.message.clone())
        )
    })?;
    Ok(def
        .components
        .into_iter()
        .map(|c| {
            let at = match c.place {
                Placement::Placed(p, o) | Placement::Fixed(p, o) | Placement::Cover(p, o) => {
                    Some((p.x, p.y, or_orient(o)))
                }
                Placement::Unplaced => None,
            };
            (c.name.value.to_string(), at)
        })
        .collect())
}

/// A name as `OpenROAD` prints it, without the escapes of `[`, `]` and `\`.
fn unescape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars();
    while let Some(c) = it.next() {
        if c == '\\' {
            if let Some(n) = it.next() {
                out.push(n);
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// One instance of the `OpenROAD` dump: placed flag, location and orientation.
#[derive(Debug, PartialEq)]
struct OrInst {
    placed: bool,
    x: i32,
    y: i32,
    orient: String,
}

/// The dump of the Tcl script: `name \t placed \t x \t y \t orient \t master` per line.
fn parse_dump(text: &str) -> Result<BTreeMap<String, OrInst>> {
    let mut out = BTreeMap::new();
    for (k, line) in text.lines().enumerate() {
        let f: Vec<&str> = line.split('\t').collect();
        let [name, placed, x, y, orient, _master] = f[..] else {
            bail!("line {} of the dump has {} fields", k + 1, f.len());
        };
        let inst = OrInst {
            placed: placed == "1",
            x: x.parse().with_context(|| format!("x of {name}"))?,
            y: y.parse().with_context(|| format!("y of {name}"))?,
            orient: orient.to_owned(),
        };
        if out.insert(unescape(name), inst).is_some() {
            bail!("instance {name} appears twice in the dump");
        }
    }
    Ok(out)
}

/// What the comparison found.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct Link {
    /// Instances of `OpenROAD`.
    pub instances: usize,
    /// Components of the DEF.
    pub components: usize,
    /// Instances at the place of their component.
    pub matched: usize,
    /// Instances `OpenROAD` left unplaced (first names).
    pub unplaced: Vec<String>,
    /// Components with no instance of that name.
    pub missing: Vec<String>,
    /// Instances with no component of that name.
    pub extra: Vec<String>,
    /// Instances at another place or orientation than their component.
    pub moved: Vec<String>,
}

impl Link {
    /// True when there are instances and every one is a placed component at its place.
    pub(crate) fn ok(&self) -> bool {
        self.instances > 0
            && self.unplaced.is_empty()
            && self.missing.is_empty()
            && self.extra.is_empty()
            && self.moved.is_empty()
            && self.instances == self.components
            && self.matched == self.instances
    }
}

/// Compares the instances of `OpenROAD` with the components of the DEF.
fn compare(or: &BTreeMap<String, OrInst>, def: &BTreeMap<String, Option<Place>>) -> Link {
    let mut l = Link {
        instances: or.len(),
        components: def.len(),
        ..Link::default()
    };
    for (name, i) in or {
        if !i.placed {
            l.unplaced.push(name.clone());
            continue;
        }
        match def.get(name) {
            None => l.extra.push(name.clone()),
            Some(None) => l.moved.push(name.clone()),
            Some(Some((x, y, o))) => {
                if (i.x, i.y, i.orient.as_str()) == (*x, *y, *o) {
                    l.matched += 1;
                } else {
                    l.moved.push(name.clone());
                }
            }
        }
    }
    l.missing = def
        .keys()
        .filter(|n| !or.contains_key(*n))
        .cloned()
        .collect();
    l
}

/// A Tcl brace word for a path (the paths of this command have no braces).
fn tcl(p: &Path) -> Result<String> {
    let s = p.display().to_string();
    if s.contains(['{', '}']) {
        bail!("path {s} has a brace");
    }
    Ok(format!("{{{s}}}"))
}

/// The Tcl script: the LEF files `lefs` in order, the Liberty file of `hd`; the dump goes to
/// `dump`.
fn script(hd: &Path, lefs: &[&Path], dir: &Path, top: &str, dump: &Path) -> Result<String> {
    let mut t = String::new();
    for l in lefs {
        let _ = writeln!(t, "read_lef {}", tcl(l)?);
    }
    if top.contains(|c: char| !(c.is_ascii_alphanumeric() || c == '_')) {
        bail!("top {top} is not a plain name");
    }
    let _ = write!(
        t,
        "read_liberty {}\nread_verilog {}\nlink_design {top}\n\
         read_def -floorplan_initialize {def}\nread_def -incremental {def}\n\
         set b [ord::get_db_block]\nset f [open {} w]\n\
         foreach i [$b getInsts] {{\n  set l [$i getLocation]\n  \
         puts $f \"[$i getName]\\t[$i isPlaced]\\t[lindex $l 0]\\t[lindex $l 1]\\t[$i getOrient]\\t[[$i getMaster] getName]\"\n}}\n\
         close $f\nputs \"SC_ROWS [llength [$b getRows]]\"\n",
        tcl(&hd.join("sky130_fd_sc_hd__tt_025C_1v80.lib"))?,
        tcl(&dir.join("netlist.v"))?,
        tcl(dump)?,
        def = tcl(&dir.join("design.def"))?,
    );
    Ok(t)
}

/// Runs the check on the folder `dir` (`netlist.v`, `design.def`) with top module `top` and
/// the extra LEF files `lefs`; the script, log and dump go to `dir`.
pub(crate) fn run(dir: &Path, top: &str, lefs: &[std::path::PathBuf]) -> Result<Link> {
    let hd = std::path::PathBuf::from(
        std::env::var_os("SC_SKY130_HD").context("SC_SKY130_HD is not set (nix develop .#ref)")?,
    );
    let def_text = std::fs::read(dir.join("design.def"))
        .with_context(|| format!("no design.def in {}", dir.display()))?;
    let orfs = std::path::PathBuf::from(
        std::env::var_os("SC_ORFS").context("SC_ORFS is not set (nix develop .#ref)")?,
    );
    let (platform, files) = crate::place_eval::platform_files(crate::pulp::kit::Kit::Sky130);
    let platform = orfs.join("flow/platforms").join(platform);
    let platform: Vec<std::path::PathBuf> = files.iter().map(|f| platform.join(f)).collect();
    let dump = dir.join("openroad-insts.tsv");
    let lefs: Vec<&Path> = platform
        .iter()
        .chain(lefs)
        .map(std::path::PathBuf::as_path)
        .collect();
    let tcl = script(&hd, &lefs, dir, top, &dump)?;
    let log = crate::def_roundtrip::run_openroad(dir, "openroad-link", &tcl)?;
    let errors: Vec<&str> = log.lines().filter(|l| l.contains("[ERROR")).collect();
    if !errors.is_empty() {
        bail!("OpenROAD reported errors:\n{}", errors.join("\n"));
    }
    let rows = log
        .lines()
        .find_map(|l| l.strip_prefix("SC_ROWS "))
        .context("the script printed no row count")?;
    let or = parse_dump(&std::fs::read_to_string(&dump)?)?;
    let l = compare(&or, &def_components(&def_text)?);
    println!(
        "instances {} components {} matched {} unplaced {} missing {} extra {} moved {} rows {rows}",
        l.instances,
        l.components,
        l.matched,
        l.unplaced.len(),
        l.missing.len(),
        l.extra.len(),
        l.moved.len()
    );
    for (what, v) in [
        ("unplaced", &l.unplaced),
        ("missing", &l.missing),
        ("extra", &l.extra),
        ("moved", &l.moved),
    ] {
        for n in v.iter().take(10) {
            println!("  {what}: {n}");
        }
    }
    if !l.ok() {
        bail!("OpenROAD does not link the sign-off files to the placement of the DEF");
    }
    Ok(l)
}

#[cfg(test)]
mod tests {
    use super::*;

    const DEF: &str = "VERSION 5.8 ;\nDIVIDERCHAR \"/\" ;\nBUSBITCHARS \"[]\" ;\nDESIGN top ;\n\
        UNITS DISTANCE MICRONS 1000 ;\nDIEAREA ( 0 0 ) ( 50000 50000 ) ;\n\
        COMPONENTS 3 ;\n\
        - u_s\\[0\\].x/g\\[0\\] sky130_fd_sc_hd__buf_1 + PLACED ( 10001 12003 ) N ;\n\
        - u2/g1 sky130_fd_sc_hd__buf_1 + PLACED ( 40000 40000 ) FS ;\n\
        - g7 sky130_fd_sc_hd__buf_1 + PLACED ( 5 6 ) N ;\n\
        END COMPONENTS\nEND DESIGN\n";

    const DUMP: &str = "u_s\\[0\\].x/g\\[0\\]\t1\t10001\t12003\tR0\tsky130_fd_sc_hd__buf_1\n\
        u2/g1\t1\t40000\t40000\tMX\tsky130_fd_sc_hd__buf_1\n\
        g7\t1\t5\t6\tR0\tsky130_fd_sc_hd__buf_1\n";

    fn check(dump: &str) -> Link {
        compare(
            &parse_dump(dump).unwrap(),
            &def_components(DEF.as_bytes()).unwrap(),
        )
    }

    #[test]
    fn equal_names_and_places_link() {
        let l = check(DUMP);
        assert!(l.ok(), "{l:?}");
        assert_eq!((l.instances, l.components, l.matched), (3, 3, 3));
    }

    #[test]
    fn every_difference_is_found() {
        // A moved instance, a flipped one, an unplaced one, a missing and an extra one.
        let moved = check(&DUMP.replace("\t10001\t", "\t10002\t"));
        assert_eq!(moved.moved, ["u_s[0].x/g[0]"]);
        assert!(!moved.ok());
        let flipped = check(&DUMP.replace("\tMX\t", "\tR0\t"));
        assert_eq!(flipped.moved, ["u2/g1"]);
        let unplaced = check(&DUMP.replace("g7\t1\t", "g7\t0\t"));
        assert_eq!(unplaced.unplaced, ["g7"]);
        assert!(!unplaced.ok());
        let renamed = check(&DUMP.replace("g7\t", "g8\t"));
        assert_eq!(renamed.missing, ["g7"]);
        assert_eq!(renamed.extra, ["g8"]);
        assert!(!renamed.ok());
        let fewer = check(DUMP.lines().take(2).collect::<Vec<_>>().join("\n").as_str());
        assert_eq!(fewer.missing, ["g7"]);
        assert!(!fewer.ok());
    }

    #[test]
    fn nothing_to_compare_is_no_link() {
        let l = compare(&BTreeMap::new(), &BTreeMap::new());
        assert_eq!((l.instances, l.components), (0, 0));
        assert!(!l.ok());
    }

    #[test]
    fn a_broken_dump_is_an_error() {
        assert!(parse_dump("a\t1\t2\n").is_err());
        assert!(parse_dump("a\t1\tx\t2\tR0\tm\n").is_err());
        assert!(parse_dump(&format!("{DUMP}{DUMP}")).is_err());
    }
}
