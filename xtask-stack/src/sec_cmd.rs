//! `cargo xtask bench sec`: the sign-off check of a gate netlist against the RTL of a pinned
//! design, and the check of the clock gate model.

use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};

use crate::pinned::{PINNED, Pinned, pinned_designs};
use crate::pulp::kit_table::{CONFIG, Config};
use crate::pulp::proc::yosys;

/// The reset ports `port=level` of `name` (from `bench/reference/synth.toml`) and its clock
/// ports: from `bench/designs.toml` for a pinned design, from the `clocks` of its `synth.toml`
/// entry for another one. A design with neither has no clock list, and the check refuses it.
pub(crate) fn sec_ports(
    cfg: &Config,
    listed: &[Pinned],
    name: &str,
) -> Result<(Vec<String>, Vec<String>)> {
    let design = cfg
        .design
        .get(name)
        .with_context(|| format!("{CONFIG}: no design `{name}`"))?;
    let pinned: Option<Vec<String>> = listed
        .iter()
        .find(|p| p.name == name)
        .map(|p| p.clocks.iter().map(|c| c.port.clone()).collect());
    let clocks = match pinned {
        Some(_) if !design.clocks.is_empty() => {
            bail!("{name}: clocks are listed in {PINNED} and in {CONFIG}")
        }
        Some(c) => c,
        None => design.clocks.clone(),
    };
    Ok((design.reset.clone(), clocks))
}

/// The paths of the tools of the sign-off.
pub(crate) struct SecTools {
    pub(crate) yosys: PathBuf,
    pub(crate) ric3: PathBuf,
    pub(crate) hd: PathBuf,
}

/// What the sign-off jobs of one command line share.
pub(crate) struct SecCtx<'a> {
    pub(crate) root: &'a Path,
    pub(crate) cfg: &'a Config,
    pub(crate) listed: &'a [Pinned],
    pub(crate) sec: &'a crate::sec::Config,
    pub(crate) tools: &'a SecTools,
}

/// The sign-off job of the design `name` against `netlist`, in the folder `work`.
pub(crate) fn sec_job(
    c: &SecCtx,
    name: &str,
    netlist: &Path,
    work: &Path,
) -> Result<crate::sec::Job> {
    let design = c
        .cfg
        .design
        .get(name)
        .with_context(|| format!("{CONFIG}: no design `{name}`"))?;
    let lib = c
        .cfg
        .library
        .get(&design.library)
        .with_context(|| format!("{CONFIG}: no library `{}`", design.library))?;
    let liberty = c.tools.hd.join(&lib.liberty);
    if !liberty.is_file() {
        bail!("{} does not exist", liberty.display());
    }
    let (resets, clocks) = sec_ports(c.cfg, c.listed, name)?;
    let scratch = work.join("rtl");
    std::fs::create_dir_all(&scratch)?;
    let crate::pulp::kit_table::Inputs {
        sources, options, ..
    } = crate::pulp::kit_table::inputs(c.root, design, &crate::pulp::kit_table::env_dir, &scratch)?;
    let files: Vec<String> = sources.iter().map(|p| p.display().to_string()).collect();
    let gold_read = format!(
        "read_slang {} --top {} {}",
        files.join(" "),
        design.top,
        options.join(" ")
    );
    Ok(crate::sec::Job {
        name: name.to_owned(),
        top: design.top.clone(),
        gold_read,
        netlist: netlist.to_path_buf(),
        liberty,
        models: c.root.join("bench/reference/models"),
        resets,
        multiclock: clocks.len() > 1,
        clocks,
        work: work.join("run"),
        yosys: c.tools.yosys.clone(),
        ric3: c.tools.ric3.clone(),
        config: c.sec.clone(),
        control: false,
        keep_assertions: true,
    })
}

pub(crate) fn load_sec_config(root: &Path) -> Result<crate::sec::Config> {
    let text = std::fs::read_to_string(root.join(CONFIG))
        .with_context(|| format!("cannot read {CONFIG}"))?;
    crate::sec::load_config(&text)
}

/// The sign-off of the netlist `netlist` of the pinned design `name`, run in the folder `work`:
/// rIC3 on the RTL of the design against the netlist.
///
/// # Errors
/// A missing tool or input, or a check that cannot start.
pub(crate) fn signoff_report(
    root: &Path,
    name: &str,
    netlist: &Path,
    work: &Path,
) -> Result<crate::sec::Report> {
    let hd = std::env::var_os("SC_SKY130_HD")
        .map(PathBuf::from)
        .context("SC_SKY130_HD is not set")?;
    let st = SecTools {
        yosys: crate::reference::binary("Yosys", "SC_YOSYS", "bin/yosys")?,
        ric3: crate::reference::binary("rIC3", "SC_RIC3", "bin/ric3")?,
        hd,
    };
    let cfg: Config = toml::from_str(
        &std::fs::read_to_string(root.join(CONFIG))
            .with_context(|| format!("cannot read {CONFIG}"))?,
    )
    .with_context(|| format!("bad {CONFIG}"))?;
    let listed = pinned_designs(root)?;
    let sec_cfg = load_sec_config(root)?;
    let ctx = SecCtx {
        root,
        cfg: &cfg,
        listed: &listed,
        sec: &sec_cfg,
        tools: &st,
    };
    let job = sec_job(&ctx, name, netlist, work)?;
    crate::sec::run(&job)
}

/// `cargo xtask bench sec --design NAME`.
pub fn sec_command(
    root: &Path,
    name: &str,
    netlist: Option<&Path>,
    timeout: Option<u64>,
    negative_control: bool,
) -> Result<()> {
    let hd = std::env::var_os("SC_SKY130_HD")
        .map(PathBuf::from)
        .context("SC_SKY130_HD is not set (run inside `nix develop .#ref`)")?;
    let st = SecTools {
        yosys: crate::reference::binary("Yosys", "SC_YOSYS", "bin/yosys")?,
        ric3: crate::reference::binary("rIC3", "SC_RIC3", "bin/ric3")?,
        hd,
    };
    let cfg: Config = toml::from_str(
        &std::fs::read_to_string(root.join(CONFIG))
            .with_context(|| format!("cannot read {CONFIG}"))?,
    )
    .with_context(|| format!("bad {CONFIG}"))?;
    let listed = pinned_designs(root)?;
    let mut sec_cfg = load_sec_config(root)?;
    if let Some(s) = timeout {
        sec_cfg.timeout_s = s;
    }
    let dir = root.join("out/designs").join(name);
    let given = netlist.map_or_else(|| dir.join("netlist.v"), Path::to_path_buf);
    if !given.is_file() {
        bail!(
            "{} does not exist (run `cargo xtask bench ref-synth --design {name}` first)",
            given.display()
        );
    }
    let netlist = if negative_control {
        let bad = dir.join("perturbed.v");
        std::fs::create_dir_all(&dir)?;
        std::fs::write(&bad, perturb(&std::fs::read_to_string(&given)?)?)?;
        bad
    } else {
        given
    };
    println!("{}", yosys(&st.yosys, &["-V"])?.trim());
    println!("rIC3 {}", ric3_version(&st.ric3));
    let ctx = SecCtx {
        root,
        cfg: &cfg,
        listed: &listed,
        sec: &sec_cfg,
        tools: &st,
    };
    let mut job = sec_job(&ctx, name, &netlist, &dir.join("sec"))?;
    job.control = negative_control;
    println!("{name}: netlist {}", netlist.display());
    let report = crate::sec::run(&job)?;
    report.print();
    if negative_control {
        // The perturbed netlist must not be proved: a difference is the answer.
        negative_control_result(name, &report.row)
    } else {
        report.finish()
    }
}

/// The exit status of a negative control: zero only when the check found a difference.
pub(crate) fn negative_control_result(name: &str, row: &crate::sec::SecRow) -> Result<()> {
    if row.differs + row.differs_unreset >= 1 {
        Ok(())
    } else {
        bail!("{name}: the negative control was not found: {}", row.line())
    }
}

pub(crate) fn ric3_version(bin: &Path) -> String {
    Command::new(bin).arg("--version").output().map_or_else(
        |_| "(unknown version)".to_owned(),
        |o| String::from_utf8_lossy(&o.stdout).trim().to_owned(),
    )
}

/// `cargo xtask bench sec --model-check`.
pub fn model_check(root: &Path) -> Result<()> {
    let var = |v: &str| {
        std::env::var_os(v)
            .map(PathBuf::from)
            .with_context(|| format!("{v} is not set (run inside `nix develop .#ref`)"))
    };
    let cfg: Config = toml::from_str(
        &std::fs::read_to_string(root.join(CONFIG))
            .with_context(|| format!("cannot read {CONFIG}"))?,
    )
    .with_context(|| format!("bad {CONFIG}"))?;
    let lib = cfg
        .library
        .get("sky130_hd")
        .with_context(|| format!("{CONFIG}: no library `sky130_hd`"))?;
    let env = crate::sec::ModelCheckEnv {
        yosys: crate::reference::binary("Yosys", "SC_YOSYS", "bin/yosys")?,
        ric3: crate::reference::binary("rIC3", "SC_RIC3", "bin/ric3")?,
        iverilog: var("SC_IVERILOG")?,
        pdk: var("SC_SKY130_MODELS")?,
        models: root.join("bench/reference/models"),
        liberty: var("SC_SKY130_HD")?.join(&lib.liberty),
        work: root.join("out/sec-model-check"),
        timeout: std::time::Duration::from_mins(30),
    };
    crate::sec::model_check(&env)
}

/// The `--sec-reset-port` options of the reset ports `port=level`.
pub(crate) fn sec_reset_args(reset: &[String]) -> Vec<String> {
    reset
        .iter()
        .flat_map(|r| ["--sec-reset-port".to_owned(), r.clone()])
        .collect()
}

/// The netlist with its first `xor2_1` cell replaced by an `or2_1`, which has the same pins.
pub fn perturb(netlist: &str) -> Result<String> {
    const XOR: &str = "sky130_fd_sc_hd__xor2_1 ";
    if !netlist.contains(XOR) {
        bail!("the netlist has no {XOR}cell to swap");
    }
    Ok(netlist.replacen(XOR, "sky130_fd_sc_hd__or2_1 ", 1))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resets_and_clocks_come_from_existing_files() {
        let root = crate::xtask_dir().join("..");
        let read = |rel: &str| std::fs::read_to_string(root.join(rel)).unwrap();
        let cfg: Config = toml::from_str(&read(CONFIG)).unwrap();
        let listed = pinned_designs(&root).unwrap();
        let ports = |name: &str| sec_ports(&cfg, &listed, name).unwrap();
        // The resets are the `reset` lists of synth.toml, the clocks the ports of designs.toml.
        assert_eq!(
            ports("ibex-small"),
            (vec!["rst_ni=0".to_owned()], vec!["clk_i".to_owned()])
        );
        assert_eq!(
            ports("cdc-fifo-gray"),
            (
                vec!["src_rst_ni=0".to_owned(), "dst_rst_ni=0".to_owned()],
                vec!["src_clk_i".to_owned(), "dst_clk_i".to_owned()]
            )
        );
        // A design that is not pinned takes its clocks from its entry of synth.toml; one with
        // none has no clock list (the check refuses it).
        assert_eq!(
            ports("mac4"),
            (vec!["rst_n=0".to_owned()], vec!["clk".to_owned()])
        );
        let mut both = toml::from_str::<Config>(&read(CONFIG)).unwrap();
        both.design.get_mut("ibex-small").unwrap().clocks = vec!["x".to_owned()];
        let err = sec_ports(&both, &listed, "ibex-small")
            .unwrap_err()
            .to_string();
        assert!(err.contains("listed in"), "{err}");
        let err = sec_ports(&cfg, &listed, "nope").unwrap_err().to_string();
        assert!(err.contains(CONFIG) && err.contains("nope"), "{err}");
        // The checker options are the only addition to synth.toml, and they parse.
        let opts = crate::sec::load_config(&read(CONFIG)).unwrap();
        assert!(opts.timeout_s >= opts.per_output_s && opts.jobs >= 1);
    }

    #[test]
    fn a_negative_control_passes_only_when_a_difference_is_found() {
        use crate::sec::Outcome::{Differs, DiffersUnreset, Proved, TimedOut, Undecided, Vacuous};
        use crate::sec::SecRow;
        let row = |results: &[crate::sec::Outcome]| SecRow::tally("d", results, false);
        assert!(negative_control_result("d", &row(&[Proved, Differs])).is_ok());
        assert!(negative_control_result("d", &row(&[Proved, DiffersUnreset])).is_ok());
        for none in [
            row(&[Proved, Proved]),
            row(&[Proved, TimedOut]),
            row(&[Proved, Vacuous]),
            row(&[Proved, Undecided("x".to_owned())]),
        ] {
            let e = negative_control_result("d", &none).unwrap_err().to_string();
            assert!(e.contains("negative control was not found"), "{e}");
        }
    }

    #[test]
    fn perturbation_swaps_only_the_first_xor() {
        let n = "a sky130_fd_sc_hd__xor2_1 u1 (); sky130_fd_sc_hd__xor2_1 u2 ();";
        assert_eq!(
            perturb(n).unwrap(),
            "a sky130_fd_sc_hd__or2_1 u1 (); sky130_fd_sc_hd__xor2_1 u2 ();"
        );
        assert!(perturb("none").is_err());
    }
}
