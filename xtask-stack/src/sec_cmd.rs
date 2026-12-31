//! `cargo xtask bench sec`: the sign-off check of a gate netlist against the RTL of a corpus
//! variant, and the check of the clock gate model.

use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};

use std::collections::BTreeMap;

use crate::pulp::kit_table::{CONFIG, Config};
use crate::pulp::proc::yosys;
use crate::pulp::synth::{EQUIV_TABLE, EquivEntry, equiv_table};

/// The library of the sign-off: the corpus variants run on sky130.
const LIBRARY: &str = "sky130_hd";

/// The reset ports `port=level` and the clock ports of the corpus variant `variant`, from its
/// entry of `bench/corpus/equiv.toml` (the table `bench corpus pnr --equiv` reads). A variant
/// without an entry, without a clock (`clock = ["none"]`) or with a clock edge other than
/// `posedge` is refused, naming it. An entry lists every clock as a `port, edge` pair, so
/// `["a", "posedge", "b", "posedge"]` is two clocks.
pub(crate) fn sec_ports(
    table: &BTreeMap<String, EquivEntry>,
    variant: &str,
) -> Result<(Vec<String>, Vec<String>)> {
    let e = table
        .get(variant)
        .with_context(|| format!("{EQUIV_TABLE}: no entry for variant `{variant}`"))?;
    let clocks = match e.clock.as_slice() {
        [none] if none == "none" => {
            bail!("{variant}: {EQUIV_TABLE} says it has no clock, so there is nothing to check")
        }
        list if !list.is_empty() && list.len() % 2 == 0 => {
            let mut clocks = Vec::new();
            for pair in list.chunks(2) {
                if pair[1] != "posedge" {
                    bail!(
                        "{variant}: {EQUIV_TABLE}: clock {} has the edge `{}`, not `posedge`, the only edge the sign-off takes",
                        pair[0],
                        pair[1]
                    );
                }
                clocks.push(pair[0].clone());
            }
            clocks
        }
        other => bail!(
            "{variant}: {EQUIV_TABLE}: clock {other:?} is not a list of `port, \"posedge\"` pairs, the form the sign-off takes"
        ),
    };
    let mut resets = Vec::new();
    for (port, level) in &e.resets {
        let v = match level.as_str() {
            "low" => 0,
            "high" => 1,
            other => bail!("{variant}: {EQUIV_TABLE}: reset {port} is `{other}`, not low or high"),
        };
        resets.push(format!("{port}={v}"));
    }
    Ok((resets, clocks))
}

/// Refuses by name, before any tool runs, what the sign-off does not model: a netlist of another
/// kit than sky130, a variant with macros (memory views or black boxes: the RTL has their
/// behaviour, the netlist has a stand-in) and a variant with an adapter of sky130 that builds a
/// module from a hard cell (a `[[replace]]` row of `bench/corpus/rtl-bench-overlay.toml` with a
/// `liberty` or `lef`: the pad cells, whose function the RTL does not have). The rows that
/// replace a module by standard cells only (clock gate, clock mux) are functions of the
/// Liberty file and stay.
///
/// # Errors
/// The first of these that applies, naming the variant and the reason.
pub(crate) fn refuse_unsupported(
    v: &crate::pulp::rtl_bench::Variant,
    netlist_text: &str,
) -> Result<()> {
    let id = &v.id;
    if netlist_text.contains("_ASAP7_75t_") || !netlist_text.contains("sky130_fd_sc_hd__") {
        bail!(
            "{id}: the netlist has no cell of the kit `sky130` (`sky130_fd_sc_hd__*`) or has cells of the kit `asap7`; the sign-off takes sky130 only"
        );
    }
    if let Some(m) = v.macros.first() {
        bail!(
            "{id}: the variant keeps memory macros as views or black boxes (`{}` is the first, of {}); the sign-off does not model them",
            m.module,
            v.macros.len()
        );
    }
    if let Some(r) = v
        .replacements_for("sky130")
        .into_iter()
        .find(|r| r.liberty.is_some() || !r.lef.is_empty())
    {
        bail!(
            "{id}: the kit sky130 builds {:?} from the adapter {} (a `[[replace]]` row of bench/corpus/rtl-bench-overlay.toml with a hard cell); the sign-off does not model it",
            r.modules,
            r.adapter
        );
    }
    Ok(())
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
    pub(crate) table: &'a BTreeMap<String, EquivEntry>,
    pub(crate) sec: &'a crate::sec::Config,
    pub(crate) tools: &'a SecTools,
}

/// The sign-off job of the corpus variant `variant` against `netlist`, in the folder `work`: the
/// top and the sources of the variant as the corpus reads them
/// ([`crate::pulp::kit_table::pulp_inputs`]), its clocks and resets from `equiv.toml`.
pub(crate) fn sec_job(
    c: &SecCtx,
    variant: &str,
    netlist: &Path,
    work: &Path,
) -> Result<crate::sec::Job> {
    let lib = c
        .cfg
        .library
        .get(LIBRARY)
        .with_context(|| format!("{CONFIG}: no library `{LIBRARY}`"))?;
    let liberty = c.tools.hd.join(&lib.liberty);
    if !liberty.is_file() {
        bail!("{} does not exist", liberty.display());
    }
    let (resets, clocks) = sec_ports(c.table, variant)?;
    let top = crate::pulp::rtl_bench::variant_of(c.root, variant)?.top;
    let crate::pulp::kit_table::Inputs { sources, options } =
        crate::pulp::kit_table::pulp_inputs(c.root, variant)?;
    let files: Vec<String> = sources.iter().map(|p| p.display().to_string()).collect();
    let gold_read = format!(
        "read_slang {} --top {top} {}",
        files.join(" "),
        options.join(" ")
    );
    Ok(crate::sec::Job {
        name: variant.to_owned(),
        top,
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

/// [`EQUIV_TABLE`] of the repository.
pub(crate) fn load_equiv_table(root: &Path) -> Result<BTreeMap<String, EquivEntry>> {
    equiv_table(
        &std::fs::read_to_string(root.join(EQUIV_TABLE))
            .with_context(|| format!("cannot read {EQUIV_TABLE}"))?,
    )
}

pub(crate) fn load_sec_config(root: &Path) -> Result<crate::sec::Config> {
    let text = std::fs::read_to_string(root.join(CONFIG))
        .with_context(|| format!("cannot read {CONFIG}"))?;
    crate::sec::load_config(&text)
}

/// `cargo xtask bench sec --variant ID`.
pub fn sec_command(
    root: &Path,
    name: &str,
    given: &Path,
    timeout: Option<u64>,
    negative_control: bool,
) -> Result<()> {
    let variant = crate::pulp::rtl_bench::variant_of(root, name)?;
    if !given.is_file() {
        bail!("{} does not exist", given.display());
    }
    refuse_unsupported(
        &variant,
        &std::fs::read_to_string(given)
            .with_context(|| format!("cannot read {}", given.display()))?,
    )?;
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
    let table = load_equiv_table(root)?;
    let mut sec_cfg = load_sec_config(root)?;
    if let Some(s) = timeout {
        sec_cfg.timeout_s = s;
    }
    let dir = root.join("out/sec").join(name);
    let netlist = if negative_control {
        let bad = dir.join("perturbed.v");
        std::fs::create_dir_all(&dir)?;
        std::fs::write(&bad, perturb(&std::fs::read_to_string(given)?)?)?;
        bad
    } else {
        given.to_path_buf()
    };
    println!("{}", yosys(&st.yosys, &["-V"])?.trim());
    println!("rIC3 {}", ric3_version(&st.ric3));
    let ctx = SecCtx {
        root,
        cfg: &cfg,
        table: &table,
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
    fn resets_and_clocks_come_from_the_equiv_table() {
        let root = crate::xtask_dir().join("..");
        let table = load_equiv_table(&root).unwrap();
        assert_eq!(
            sec_ports(&table, "ibex.minimal").unwrap(),
            (vec!["rst_ni=0".to_owned()], vec!["clk_i".to_owned()])
        );
        // A variant without a clock is refused, naming it and the table.
        let err = sec_ports(&table, "cvfpu.fp32_fma").unwrap_err().to_string();
        assert!(
            err.contains("cvfpu.fp32_fma") && err.contains("no clock") && err.contains(EQUIV_TABLE),
            "{err}"
        );
        // A variant without an entry is refused, naming it.
        let err = sec_ports(&table, "nope.variant").unwrap_err().to_string();
        assert!(
            err.contains("nope.variant") && err.contains(EQUIV_TABLE),
            "{err}"
        );
        // A clock edge or a reset level the check does not take is refused.
        let text = "[[variant]]\nid = \"a\"\nclock = [\"c\", \"negedge\"]\n\
                    [[variant]]\nid = \"b\"\nclock = [\"c\", \"posedge\"]\nresets = { r = \"up\" }\n\
                    [[variant]]\nid = \"c\"\nclock = [\"c\", \"posedge\"]\nresets = { r = \"high\", s = \"low\" }\n";
        let t = equiv_table(text).unwrap();
        assert!(
            sec_ports(&t, "a")
                .unwrap_err()
                .to_string()
                .contains("negedge")
        );
        assert!(sec_ports(&t, "b").unwrap_err().to_string().contains("`up`"));
        assert_eq!(
            sec_ports(&t, "c").unwrap().0,
            vec!["r=1".to_owned(), "s=0".to_owned()]
        );
        // Every `[port, edge]` pair is a clock; an edge other than `posedge` is refused by name.
        let t = equiv_table(
            "[[variant]]\nid = \"m\"\nclock = [\"a\", \"posedge\", \"b\", \"posedge\"]\n\
             [[variant]]\nid = \"n\"\nclock = [\"a\", \"posedge\", \"b\", \"negedge\"]\n",
        )
        .unwrap();
        assert_eq!(
            sec_ports(&t, "m").unwrap().1,
            vec!["a".to_owned(), "b".to_owned()]
        );
        let err = sec_ports(&t, "n").unwrap_err().to_string();
        assert!(err.contains("clock b has the edge `negedge`"), "{err}");
        // The checker options are the only addition to synth.toml, and they parse.
        let opts =
            crate::sec::load_config(&std::fs::read_to_string(root.join(CONFIG)).unwrap()).unwrap();
        assert!(opts.timeout_s >= opts.per_output_s && opts.jobs >= 1);
    }

    #[test]
    fn what_the_sign_off_does_not_model_is_refused_by_name_before_any_run() {
        let root = crate::xtask_dir().join("..");
        let sky = "sky130_fd_sc_hd__nand2_1 u ();";
        let v = |id: &str| crate::pulp::rtl_bench::variant_of(&root, id).unwrap();
        // ibex.minimal has clock cells from standard cells only, and passes.
        let ibex = v("ibex.minimal");
        assert_eq!(ibex.replacements_for("sky130").len(), 2);
        refuse_unsupported(&ibex, sky).unwrap();
        // Another kit.
        let e = refuse_unsupported(&ibex, "NAND2x1_ASAP7_75t_R u ();\nsky130_fd_sc_hd__a u;")
            .unwrap_err()
            .to_string();
        assert!(e.contains("ibex.minimal") && e.contains("asap7"), "{e}");
        let e = refuse_unsupported(&ibex, "nand2 u ();")
            .unwrap_err()
            .to_string();
        assert!(e.contains("no cell of the kit `sky130`"), "{e}");
        // Macros.
        let e = refuse_unsupported(&v("blackparrot.unicore"), sky)
            .unwrap_err()
            .to_string();
        assert!(
            e.contains("blackparrot.unicore") && e.contains("memory macros"),
            "{e}"
        );
        // An adapter of a hard cell: the pad row of opentitan.earlgrey on a copy without macros.
        let mut pad = v("opentitan.earlgrey");
        pad.macros.clear();
        let e = refuse_unsupported(&pad, sky).unwrap_err().to_string();
        assert!(
            e.contains("prim_pad_wrapper") && e.contains("adapters/sky130/prim_pad_wrapper.sv"),
            "{e}"
        );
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
