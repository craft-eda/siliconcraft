//! `cargo xtask sram`: abstract black-box SRAM views.
//!
//! - `fit` fits the model to the efabless sky130 macros (`SC_SKY130_SRAM`) and writes the
//!   profile `xtask/data/sram/sky130-openram-v1.toml`.
//! - `gen` writes a LEF and a Liberty file for each macro of a TOML spec.
//! - `golden` compares (or with `--bless` rewrites) the golden files of `xtask/data/sram/golden`.
//! - `demo` generates a small example design with one SRAM and runs it through `sc` (see `demo.rs`).
//!
//! Design page: `design/library-and-delay/sram-abstract-views`.

mod calibrate;
mod data;
mod demo;
mod fit;
mod profile;
mod views;

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use clap::Subcommand;

pub use profile::Profile;
pub use views::{Tech, generate, parse_spec};

/// The `sram` actions.
#[derive(Subcommand)]
pub enum Action {
    /// Fit the model to the efabless macros and write the profile. Needs `SC_SKY130_SRAM`.
    Fit {
        /// A tab separated file of extra points for the fit (not stored in the repository).
        #[arg(long)]
        extra: Option<PathBuf>,
        /// The profile file to write. Default: the built-in one in `xtask/data/sram`.
        #[arg(long)]
        out: Option<PathBuf>,
        /// Fit again and fail if the profile file differs, instead of writing it.
        #[arg(long)]
        check: bool,
        /// Write the report (candidate forms, per-point errors) to this file.
        #[arg(long)]
        report: Option<PathBuf>,
    },
    /// Write the LEF and Liberty files of the macros of a spec.
    Gen {
        /// The TOML spec.
        spec: PathBuf,
        /// The folder for `<name>.lef` and `<name>.lib`.
        #[arg(long)]
        out_dir: PathBuf,
        /// The technology LEF. Default: the sky130 high-density one of `SC_SKY130_HD`.
        #[arg(long)]
        tech_lef: Option<PathBuf>,
        /// Generate macros more than a factor of two outside the fitted range.
        #[arg(long)]
        force: bool,
    },
    /// Compare the golden files with the generator output, or rewrite them.
    Golden {
        /// Rewrite the golden files.
        #[arg(long)]
        bless: bool,
    },
    /// Place and time the example design with one generated SRAM, and read the same files
    /// with `OpenSTA`. Needs `nix develop .#ref` for the `OpenSTA` part.
    Demo {
        /// The folder for the run. Default: `out/sram-demo`.
        #[arg(long)]
        out_dir: Option<PathBuf>,
        /// Skip the `OpenSTA` check.
        #[arg(long)]
        no_opensta: bool,
    },
}

/// The folder of the profile and the golden files.
fn data_dir(root: &Path) -> PathBuf {
    root.join("xtask/data/sram")
}

fn sky130_sram() -> Result<PathBuf> {
    std::env::var_os("SC_SKY130_SRAM")
        .map(PathBuf::from)
        .context("SC_SKY130_SRAM is not set; run inside `nix develop`")
}

fn default_tech_lef() -> Result<PathBuf> {
    let hd = std::env::var_os("SC_SKY130_HD")
        .map(PathBuf::from)
        .context("SC_SKY130_HD is not set; run inside `nix develop`, or pass --tech-lef")?;
    Ok(hd.join("sky130_fd_sc_hd__nom.tlef"))
}

/// Runs an action.
///
/// # Errors
/// The action fails; the message says why.
pub fn run(root: &Path, action: &Action) -> Result<()> {
    match action {
        Action::Fit {
            extra,
            out,
            check,
            report,
        } => fit_cmd(
            root,
            extra.as_deref(),
            out.as_deref(),
            *check,
            report.as_deref(),
        ),
        Action::Gen {
            spec,
            out_dir,
            tech_lef,
            force,
        } => {
            let tech = match tech_lef {
                Some(p) => p.clone(),
                None => default_tech_lef()?,
            };
            gen_cmd(spec, out_dir, &tech, *force)
        }
        Action::Golden { bless } => golden(root, *bless),
        Action::Demo {
            out_dir,
            no_opensta,
        } => demo::run(
            root,
            &out_dir
                .clone()
                .unwrap_or_else(|| root.join("out/sram-demo")),
            !*no_opensta,
        ),
    }
}

fn fit_cmd(
    root: &Path,
    extra: Option<&Path>,
    out: Option<&Path>,
    check: bool,
    report: Option<&Path>,
) -> Result<()> {
    let extra_given = extra.is_some();
    let extra = match extra {
        Some(p) => {
            data::read_extra(&std::fs::read_to_string(p).with_context(|| p.display().to_string())?)?
        }
        None => Vec::new(),
    };
    let path = out.map_or_else(
        || data_dir(root).join("sky130-openram-v1.toml"),
        Path::to_path_buf,
    );
    if check && !extra_given {
        let have = std::fs::read_to_string(&path)?;
        let stored: Profile = toml::from_str(&have)?;
        let again = calibrate::reproduce(&sky130_sram()?, &stored)?;
        if again.profile != stored {
            bail!(
                "{} differs from what the efabless macros give (rows, constants, tables, envelope); run `cargo xtask sram fit` with the extra points",
                path.display()
            );
        }
        println!(
            "{} is current as far as the repository can tell: checked the efabless rows, the constants, the tables, the envelope and the errors of the constants.",
            path.display()
        );
        println!(
            "not checked, because the extra points are not given (--extra): the coefficients and fit errors of area, height, clock_to_q and leakage."
        );
        return Ok(());
    }
    let fitted = calibrate::run(&sky130_sram()?, &extra)?;
    print!("{}", fitted.report);
    if let Some(p) = report {
        std::fs::write(p, &fitted.report)?;
    }
    let text = format!(
        "# The fitted profile of the abstract SRAM views. Written by `cargo xtask sram fit`; see\n\
         # design/library-and-delay/sram-abstract-views. The [[efabless]] rows are Apache-2.0 data of\n\
         # efabless/sky130_sram_macros; the fit also used {} further points that are not stored.\n{}",
        extra.len(),
        inline_arrays(&toml::to_string_pretty(&fitted.profile)?)
    );
    if check {
        let have = std::fs::read_to_string(&path)?;
        if have != text {
            bail!(
                "{} differs from the fit; run `cargo xtask sram fit`",
                path.display()
            );
        }
        println!(
            "{} is current (full fit, with the extra points)",
            path.display()
        );
    } else {
        std::fs::write(&path, text)?;
        println!("wrote {}", path.display());
    }
    Ok(())
}

/// Puts each array that the TOML writer breaks over lines on one line, as `taplo fmt` does
/// for arrays that fit the column width.
fn inline_arrays(text: &str) -> String {
    let mut out = String::new();
    let mut lines = text.lines();
    while let Some(line) = lines.next() {
        if line.ends_with(" = [") {
            let mut items = Vec::new();
            for l in lines.by_ref() {
                if l.trim() == "]" {
                    break;
                }
                items.push(l.trim().trim_end_matches(',').to_owned());
            }
            let _ = writeln!(out, "{line}{}]", items.join(", "));
        } else {
            out.push_str(line);
            out.push('\n');
        }
    }
    out
}

fn gen_cmd(spec: &Path, out_dir: &Path, tech_lef: &Path, force: bool) -> Result<()> {
    let profile = Profile::builtin();
    let spec = parse_spec(
        &std::fs::read_to_string(spec).with_context(|| spec.display().to_string())?,
        &profile,
    )?;
    let tech = Tech::from_lef(tech_lef, &profile)?;
    std::fs::create_dir_all(out_dir)?;
    for m in &spec.macros {
        let v = generate(m, &profile, &tech, force)?;
        for w in &v.warnings {
            eprintln!("warning: {w}");
        }
        std::fs::write(out_dir.join(format!("{}.lef", m.name)), &v.lef)?;
        std::fs::write(out_dir.join(format!("{}.lib", m.name)), &v.lib)?;
        println!("{}", v.summary);
    }
    Ok(())
}

fn golden(root: &Path, bless: bool) -> Result<()> {
    let dir = data_dir(root).join("golden");
    let outputs = golden_outputs(&dir.join("specs.toml"), &default_tech_lef()?)?;
    let mut bad = 0;
    for (name, text) in outputs {
        let path = dir.join(&name);
        if bless {
            std::fs::write(&path, text)?;
            println!("wrote {}", path.display());
        } else if std::fs::read_to_string(&path).ok().as_deref() != Some(text.as_str()) {
            println!("differs: {}", path.display());
            bad += 1;
        }
    }
    if bad > 0 {
        bail!("{bad} golden file(s) differ; review and run `cargo xtask sram golden --bless`");
    }
    Ok(())
}

/// The golden file names and their generated text.
fn golden_outputs(spec: &Path, tech_lef: &Path) -> Result<Vec<(String, String)>> {
    let profile = Profile::builtin();
    let spec = parse_spec(&std::fs::read_to_string(spec)?, &profile)?;
    let tech = Tech::from_lef(tech_lef, &profile)?;
    let mut out = Vec::new();
    for m in &spec.macros {
        let v = generate(m, &profile, &tech, false)?;
        out.push((format!("{}.lef", m.name), v.lef));
        out.push((format!("{}.lib", m.name), v.lib));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn root() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .map(Path::to_path_buf)
            .unwrap()
    }

    #[test]
    fn the_efabless_part_of_the_profile_is_reproducible_without_the_extra_points() {
        let stored = Profile::builtin();
        let again = calibrate::reproduce(&sky130_sram().unwrap(), &stored).unwrap();
        assert!(
            again.profile == stored,
            "the stored profile differs from the efabless macros"
        );
    }

    #[test]
    fn arrays_are_put_on_one_line() {
        let t = "a = 1\nx = [\n    0.5,\n    2.0,\n]\nb = 2\n";
        assert_eq!(inline_arrays(t), "a = 1\nx = [0.5, 2.0]\nb = 2\n");
    }

    #[test]
    fn the_builtin_profile_parses_and_has_the_three_efabless_rows() {
        let p = Profile::builtin();
        assert_eq!(p.profile.name, "sky130-openram-v1");
        assert_eq!(p.efabless.len(), 3);
        assert!(p.efabless.iter().all(|r| r.licence == "Apache-2.0"));
        for q in [
            "area",
            "height",
            "clock_to_q",
            "leakage",
            "setup",
            "hold",
            "input_cap",
        ] {
            assert!(p.error(q).is_some(), "{q}");
        }
    }

    #[test]
    fn the_stored_rows_are_the_numbers_of_the_pinned_files() {
        let p = Profile::builtin();
        let dir = sky130_sram().unwrap();
        for row in &p.efabless {
            let m = data::read_macro(&dir, &row.name).unwrap();
            assert_eq!(
                (m.point.words, m.point.bits, m.point.mux, m.rows, m.cols),
                (row.words, row.bits, row.mux, row.rows, row.cols),
                "{}",
                row.name
            );
            for (a, b) in [
                (m.point.width_um, row.width_um),
                (m.point.height_um, row.height_um),
                (m.point.area_um2, row.area_um2),
                (m.point.tcq_ns, row.tcq_ns),
                (m.point.leakage_mw, row.leakage_mw),
                (m.min_period_ns, row.min_period_ns),
            ] {
                assert_eq!(a.to_bits(), b.to_bits(), "{}", row.name);
            }
        }
    }

    #[test]
    fn the_golden_files_are_current() {
        let dir = data_dir(&root()).join("golden");
        let outs = golden_outputs(&dir.join("specs.toml"), &default_tech_lef().unwrap()).unwrap();
        assert!(outs.len() >= 4);
        for (name, text) in outs {
            let have = std::fs::read_to_string(dir.join(&name)).unwrap();
            assert!(
                have == text,
                "{name} differs; run `cargo xtask sram golden --bless`"
            );
        }
    }

    fn build_golden(name: &str) -> (sc_db::library::Master, Vec<sc_api::diag::Diagnostic>) {
        use sc_libbuild::{LibInputs, SourceFile, build};
        let dir = data_dir(&root()).join("golden");
        let file = |p: PathBuf| SourceFile {
            bytes: std::fs::read(&p).unwrap(),
            path: p.display().to_string(),
        };
        let b = build(
            &LibInputs {
                liberty: file(dir.join(format!("{name}.lib"))),
                tech_lef: file(default_tech_lef().unwrap()),
                cell_lefs: vec![file(dir.join(format!("{name}.lef")))],
            },
            "test",
        )
        .unwrap_or_else(|d| panic!("{name}: {d:?}"));
        let m = b
            .library
            .masters
            .iter()
            .find(|m| m.name == name)
            .unwrap()
            .clone();
        (m, b.diags)
    }

    #[test]
    fn the_golden_views_build_into_an_estimated_block() {
        use sc_api::diag::Severity;
        use sc_db::library::{ArcKind, MasterClass, PinDirection};
        let (m, diags) = build_golden("sc_sram_256x32_1rw1r");
        assert!(
            diags.iter().all(|d| d.severity() != Severity::Error),
            "{diags:?}"
        );
        let marker: Vec<_> = diags
            .iter()
            .filter(|d| d.code().as_str() == "LB0060")
            .collect();
        assert_eq!(marker.len(), 1);
        assert!(
            marker[0].message.contains("area +-27%"),
            "{}",
            marker[0].message
        );
        assert!(m.estimated);
        assert_eq!(m.class, MasterClass::Block);
        // The size is whole sites and rows, and the Liberty area is the LEF area.
        assert_eq!(m.size.x % 460, 0);
        assert_eq!(m.size.y % 2720, 0);
        let area = f64::from(m.size.x) * f64::from(m.size.y) / 1e6;
        assert!(
            (m.area_um2.unwrap() - area).abs() < 1e-6,
            "{:?} {area}",
            m.area_um2
        );
        // 32 din, 4 wmask, 32 dout0, 3 + 8 port 0 control and address, 32 dout1, 2 + 8 port 1,
        // and two supplies.
        assert_eq!(m.pins.len(), 32 + 4 + 32 + 3 + 8 + 32 + 2 + 8 + 2);
        let outputs = m
            .pins
            .iter()
            .filter(|p| p.direction == PinDirection::Output)
            .count();
        let clock_to_q = m
            .arcs
            .iter()
            .filter(|a| a.kind == ArcKind::FallingEdge)
            .count();
        assert_eq!(outputs, 64);
        assert_eq!(clock_to_q, 64);
        let setups = m
            .arcs
            .iter()
            .filter(|a| a.kind == ArcKind::SetupRising)
            .count();
        assert_eq!(setups, 32 + 4 + 8 + 2 + 8 + 1, "every input but the clocks");
    }

    #[test]
    fn a_single_port_view_has_no_second_port() {
        let (m, diags) = build_golden("sc_sram_64x48_1rw");
        assert!(m.estimated);
        for p in &m.pins {
            for second in ["dout1", "addr1", "csb1", "clk1"] {
                assert!(!p.name.starts_with(second), "{}", p.name);
            }
        }
        assert!(
            diags
                .iter()
                .all(|d| d.severity() != sc_api::diag::Severity::Error)
        );
        // No mask pins either.
        assert!(m.pins.iter().all(|p| !p.name.starts_with("wmask")));
    }

    #[test]
    fn generation_is_deterministic() {
        let dir = data_dir(&root()).join("golden");
        let a = golden_outputs(&dir.join("specs.toml"), &default_tech_lef().unwrap()).unwrap();
        let b = golden_outputs(&dir.join("specs.toml"), &default_tech_lef().unwrap()).unwrap();
        assert_eq!(a, b);
    }
}
