//! The transistor data of the two kits: model files, cell netlists, supply and the header
//! lines of a deck.
//!
//! sky130 reads the schematic netlists and the typical models of `SC_SKY130_SPICE`
//! (`nix/sky130-spice.nix`). ASAP7 reads the extracted netlists and the model card of
//! `SC_ASAP7_SPICE` (`nix/asap7-spice.nix`) and converts them for ngspice: the card is a
//! BSIM-CMG 107 level 72 card and ngspice runs BSIM-CMG as an OSDI module of the same version
//! (the 111 module gives a weaker transistor on this card), so `level = 72` cards become
//! `bsimcmg` cards with `devtype` and the `M` instances become OSDI `N` instances, with `W`
//! dropped (it is no instance parameter of the module).

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result, bail};
use regex::Regex;

/// The kit.
#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
pub enum Kind {
    /// sky130 `sky130_fd_sc_hd`.
    Sky130,
    /// ASAP7 `asap7sc7p5t_28`.
    Asap7,
}

/// A kit opened for a run.
pub struct Pdk {
    kind: Kind,
    root: PathBuf,
    models: PathBuf,
    osdi: Option<PathBuf>,
    /// The text of each netlist class file, and the cell files written, behind one lock.
    cache: Mutex<Cache>,
}

#[derive(Default)]
struct Cache {
    classes: BTreeMap<String, Arc<String>>,
    cells: BTreeMap<String, (PathBuf, Vec<String>)>,
}

impl Pdk {
    /// Opens the kit: reads `SC_SKY130_SPICE` or `SC_ASAP7_SPICE` and writes the model file
    /// into `out`.
    ///
    /// # Errors
    /// The environment variable is not set or a file cannot be read.
    pub fn open(kind: Kind, out: &Path) -> Result<Pdk> {
        let var = match kind {
            Kind::Sky130 => "SC_SKY130_SPICE",
            Kind::Asap7 => "SC_ASAP7_SPICE",
        };
        let root = PathBuf::from(
            std::env::var_os(var)
                .with_context(|| format!("{var} is not set (`nix develop .#ref`)"))?,
        );
        let (models, osdi) = match kind {
            Kind::Sky130 => (write_sky130_models(out, &root)?, None),
            Kind::Asap7 => {
                let card = root.join("models/7nm_TT_160803.pm");
                let text =
                    std::fs::read_to_string(&card).with_context(|| card.display().to_string())?;
                let path = out.join("models.spice");
                std::fs::write(&path, convert_models(&text)?)?;
                (path, Some(root.join("bsimcmg.osdi")))
            }
        };
        Ok(Pdk {
            kind,
            root,
            models,
            osdi,
            cache: Mutex::new(Cache::default()),
        })
    }

    /// The supply voltage in V.
    #[must_use]
    pub fn vdd(&self) -> f64 {
        match self.kind {
            Kind::Sky130 => 1.8,
            Kind::Asap7 => 0.7,
        }
    }

    /// The lines at the top of a deck: the OSDI library, the temperature, the models.
    #[must_use]
    pub fn header(&self) -> String {
        let mut s = String::new();
        if let Some(o) = &self.osdi {
            let _ = writeln!(s, ".control\npre_osdi {}\n.endc", o.display());
        }
        let _ = writeln!(s, ".temp 25");
        if self.kind == Kind::Asap7 {
            // The extracted cells have nodes that float at the operating point (a NAND2 with its
            // first input low); a shunt of 1 GOhm to ground gives it a solution and moves no
            // crossing (0.7 nA against fF loads).
            let _ = writeln!(s, ".option rshunt=1e9");
        }
        let _ = writeln!(s, ".include \"{}\"", self.models.display());
        s
    }

    /// The deck node of a supply or bulk pin, or `None` for a signal pin.
    #[must_use]
    pub fn supply_node(&self, pin: &str) -> Option<&'static str> {
        match (self.kind, pin) {
            (Kind::Sky130, "VGND" | "VNB") | (Kind::Asap7, "VSS") => Some("VGND"),
            (Kind::Sky130, "VPWR" | "VPB") | (Kind::Asap7, "VDD") => Some("VPWR"),
            _ => None,
        }
    }

    /// The file with the subcircuit of `cell` and its pins, in order. For ASAP7 the file is
    /// written into `dir`, converted.
    ///
    /// # Errors
    /// The cell is not in the netlists.
    pub fn cell(&self, cell: &str, dir: &Path) -> Result<(PathBuf, Vec<String>)> {
        match self.kind {
            Kind::Sky130 => sky130_subckt(&self.root, cell),
            Kind::Asap7 => {
                let mut c = self
                    .cache
                    .lock()
                    .map_err(|_| anyhow::anyhow!("the cell cache lock is poisoned"))?;
                if let Some(v) = c.cells.get(cell) {
                    return Ok(v.clone());
                }
                let class = cell
                    .rsplit('_')
                    .next()
                    .filter(|c| matches!(*c, "R" | "L" | "SL"))
                    .with_context(|| format!("{cell} has no Vt class suffix"))?
                    .to_owned();
                if !c.classes.contains_key(&class) {
                    let p = self
                        .root
                        .join(format!("netlists/asap7sc7p5t_28_{class}.sp"));
                    let t = std::fs::read_to_string(&p).with_context(|| p.display().to_string())?;
                    c.classes.insert(class.clone(), Arc::new(t));
                }
                let text = Arc::clone(&c.classes[&class]);
                let (body, pins) = convert_cell(&text, cell)
                    .with_context(|| format!("{cell} is not in the {class} netlist"))?;
                let path = dir.join(format!("{cell}.sp"));
                std::fs::write(&path, body)?;
                c.cells
                    .insert(cell.to_owned(), (path.clone(), pins.clone()));
                Ok((path, pins))
            }
        }
    }

    /// The text that decides what a deck of `cell` simulates: the model file and the netlist of
    /// the cell. Hashed for the cache key of a characterisation.
    ///
    /// # Errors
    /// The files cannot be read.
    pub fn data_text(&self, cell_file: &Path) -> Result<String> {
        let mut s = std::fs::read_to_string(&self.models)?;
        s.push_str(&std::fs::read_to_string(cell_file)?);
        Ok(s)
    }
}

/// The models of the two transistors of the sky130 cells.
fn write_sky130_models(out: &Path, root: &Path) -> Result<PathBuf> {
    let pr = root.join("pr");
    let mut s = String::from("* the typical models of the two transistors of the cells\n");
    s.push_str(".option scale=1.0u\n.param mc_mm_switch=0\n.param mc_pr_switch=0\n");
    writeln!(
        s,
        ".include \"{}/models/parameters/lod.spice\"",
        pr.display()
    )?;
    s.push_str(".param sky130_fd_pr__nfet_01v8__dlc_rotweak=0\n");
    s.push_str(".param sky130_fd_pr__pfet_01v8_hvt__dlc_rotweak=0\n");
    for f in [
        "nfet_01v8/sky130_fd_pr__nfet_01v8__tt.pm3.spice",
        "nfet_01v8/sky130_fd_pr__nfet_01v8__mismatch.corner.spice",
        "pfet_01v8_hvt/sky130_fd_pr__pfet_01v8_hvt__tt.pm3.spice",
        "pfet_01v8_hvt/sky130_fd_pr__pfet_01v8_hvt__mismatch.corner.spice",
    ] {
        writeln!(s, ".include \"{}/cells/{f}\"", pr.display())?;
    }
    let path = out.join("models.spice");
    std::fs::write(&path, s)?;
    Ok(path)
}

/// The file of the transistor netlist of a sky130 cell and the pins of its subcircuit.
fn sky130_subckt(root: &Path, cell: &str) -> Result<(PathBuf, Vec<String>)> {
    let short = cell
        .strip_prefix("sky130_fd_sc_hd__")
        .with_context(|| format!("{cell} is no sky130_fd_sc_hd cell"))?;
    let (kind, _) = short
        .rsplit_once('_')
        .with_context(|| format!("{cell} has no drive suffix"))?;
    let path = root
        .join("sc_hd/cells")
        .join(kind)
        .join(format!("{cell}.spice"));
    let text = std::fs::read_to_string(&path).with_context(|| path.display().to_string())?;
    let pins = text
        .lines()
        .find_map(|l| l.strip_prefix(".subckt "))
        .with_context(|| format!("no subcircuit in {}", path.display()))?;
    Ok((
        path,
        pins.split_whitespace().skip(1).map(str::to_owned).collect(),
    ))
}

/// The ASAP7 model card for ngspice: `level = 72` cards become `bsimcmg` cards (the module of
/// BSIM-CMG 107, the version of the card) with `devtype` (1 for n, 0 for p), and the `version`
/// parameter, which the module has as a fixed value, is dropped.
///
/// # Errors
/// The card has no model of that form.
pub fn convert_models(card: &str) -> Result<String> {
    let model = Regex::new(r"(?i)\.model\s+(\S+)\s+(nmos|pmos)\s+level\s*=\s*72")?;
    if !model.is_match(card) {
        bail!("the model card has no level 72 model");
    }
    let out = model.replace_all(card, |c: &regex::Captures<'_>| {
        let t = if c[2].eq_ignore_ascii_case("nmos") {
            1
        } else {
            -1
        };
        format!(".model {} bsimcmg_va type={t}", &c[1])
    });
    let version = Regex::new(r"(?i)\bversion\s*=\s*\S+")?;
    Ok(version.replace_all(&out, "").into_owned())
}

/// The lines of a netlist with the extractor's `$` comments removed and every continuation
/// line (it starts with a plus sign) joined to the line before it.
fn logical_lines(netlist: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for raw in netlist.lines() {
        // A dollar sign starts a comment of the extractor (coordinates).
        let line = raw.split_once(" $").map_or(raw, |(a, _)| a);
        if let Some(rest) = line.strip_prefix('+')
            && let Some(last) = out.last_mut()
        {
            last.push(' ');
            last.push_str(rest.trim());
        } else {
            out.push(line.to_owned());
        }
    }
    out
}

/// The subcircuits of `cell` of an extracted ASAP7 netlist (the cell and its parasitic
/// subcircuits `PM_<cell>%...`), converted for ngspice, and the pins of the cell.
#[must_use]
pub fn convert_cell(netlist: &str, cell: &str) -> Option<(String, Vec<String>)> {
    let pm = format!("PM_{cell}%");
    let mut out = String::new();
    let mut pins = None;
    let mut on = false;
    for line in logical_lines(netlist) {
        let line = line.as_str();
        let head: Vec<&str> = line.split_whitespace().collect();
        if head
            .first()
            .is_some_and(|h| h.eq_ignore_ascii_case(".subckt"))
        {
            let name = head.get(1).copied().unwrap_or("");
            on = name == cell || name.starts_with(&pm);
            if name == cell {
                pins = Some(head[2..].iter().map(|s| (*s).to_owned()).collect());
            }
        }
        if on {
            if line.starts_with(['M', 'm']) {
                // An OSDI instance is `N`; the module has no `W`.
                let mut l = String::from("N");
                l.push_str(&line[1..]);
                let l: Vec<&str> = l
                    .split_whitespace()
                    .filter(|t| !t.to_ascii_lowercase().starts_with("w="))
                    .collect();
                out.push_str(&l.join(" "));
            } else {
                out.push_str(line);
            }
            out.push('\n');
        }
        if head
            .first()
            .is_some_and(|h| h.eq_ignore_ascii_case(".ends"))
        {
            on = false;
        }
    }
    pins.map(|p| (out, p))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_level_72_card_becomes_a_bsimcmg_card() {
        let card = ".model nmos_rvt nmos level = 72 \n+version = 107   bulkmod = 1\n\
                    .model pmos_rvt pmos level = 72\n+VERSION=107 x=1\n";
        let out = convert_models(card).unwrap();
        assert!(out.contains(".model nmos_rvt bsimcmg_va type=1"), "{out}");
        assert!(out.contains(".model pmos_rvt bsimcmg_va type=-1"), "{out}");
        assert!(!out.to_lowercase().contains("version"), "{out}");
        assert!(out.contains("bulkmod = 1") && out.contains("x=1"));
        assert!(convert_models("* nothing\n").is_err());
    }

    #[test]
    fn a_cell_netlist_keeps_its_parasitics_and_changes_its_transistors() {
        let net = ".subckt PM_INVx1_ASAP7_75t_R%A vss 1 2\nc1 1 vss 0.1f\nr1 1 2 6.0\n+\n.ends\n\
            .subckt INVx1_ASAP7_75t_R VSS VDD A Y\n\
            M0 Y A VSS VSS nmos_rvt L=2e-08 W=8.1e-08 nfin=3 $X=0.071 $Y=0.027\n\
            XPM VSS A Y PM_INVx1_ASAP7_75t_R%A\n.ends\n\
            .subckt INVx2_ASAP7_75t_R VSS VDD A Y\nM0 Y A VSS VSS nmos_rvt W=1\n.ends\n";
        let (text, pins) = convert_cell(net, "INVx1_ASAP7_75t_R").unwrap();
        assert_eq!(pins, ["VSS", "VDD", "A", "Y"]);
        assert!(
            text.contains("N0 Y A VSS VSS nmos_rvt L=2e-08 nfin=3\n"),
            "{text}"
        );
        assert!(!text.contains("W=") && !text.contains('$'), "{text}");
        assert!(text.contains("c1 1 vss 0.1f") && text.contains("PM_INVx1_ASAP7_75t_R%A"));
        assert!(!text.contains("INVx2"), "{text}");
        assert!(convert_cell(net, "NOPE").is_none());
    }

    #[test]
    fn a_transistor_line_that_wraps_loses_its_w_too() {
        let net = ".subckt NAND2x4_ASAP7_75t_R VSS VDD A B Y\n\
            M0 Y A VSS VSS nmos_rvt L=2e-08 $X=0.1\n\
            + W=8.1e-08 nfin=3 $Y=0.2\n\
            + m=2\n\
            M1 Y B VDD VDD pmos_rvt L=2e-08 W=1e-07 nfin=4\n.ends\n";
        let (text, _) = convert_cell(net, "NAND2x4_ASAP7_75t_R").unwrap();
        assert!(
            text.contains("N0 Y A VSS VSS nmos_rvt L=2e-08 nfin=3 m=2\n"),
            "{text}"
        );
        assert!(
            text.contains("N1 Y B VDD VDD pmos_rvt L=2e-08 nfin=4\n"),
            "{text}"
        );
        assert!(!text.contains("W=") && !text.contains('+'), "{text}");
    }
}
