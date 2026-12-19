//! `cargo xtask word-inv`: an inductive invariant of a Word IR module, found by rIC3 and checked
//! in Lean.
//!
//! Reads a Word IR text (`io.write_word`), builds the model of the module with one property
//! output (`sc-word-inv`), runs rIC3 on it and turns its certificate into a Lean predicate on
//! the state, then runs Lean on the export of the design with the theorems that check it
//! (`inv_base`, `inv_ind`, `inv_safe`). Prints the sizes and the times. The folder `--out` keeps
//! `model.aig`, `cert.aig`, `<top>_inv.lean` and the built copy of the library `ScWord`.

use std::path::PathBuf;

use anyhow::{Context, Result, bail};
use clap::Args;
use sc_word_inv::{InvSpec, Monitor, Outcome, Property, ResetPort, prove, ric3};

/// `cargo xtask word-inv` arguments.
#[derive(Args, Debug)]
pub struct Options {
    /// The Word IR text of the design.
    #[arg(long, value_name = "FILE")]
    word: PathBuf,
    /// The top module.
    #[arg(long)]
    top: String,
    /// The clock port (one bit, the positive edge).
    #[arg(long)]
    clock: String,
    /// The reset port, held at its active level in the first step.
    #[arg(long)]
    reset: Option<String>,
    /// The reset is active while its port is 0.
    #[arg(long, requires = "reset")]
    reset_active_low: bool,
    /// The output port of the top module that must be all ones after the first step.
    #[arg(long, conflicts_with = "monitor")]
    property: Option<String>,
    /// A monitor, as `FILE=MODULE`: a Word IR text and the monitor module in it. May be given
    /// more than once. The inputs of a monitor are bound by name to the state of the design
    /// (`reg:<path>`, `in:<port>`, `out:<port>`) or to a register of a monitor
    /// (`mon:<monitor>.<register>`), its outputs are the properties and the `assume_*`
    /// assumptions (page of `sc-word-inv`).
    #[arg(long, value_name = "FILE=MODULE")]
    monitor: Vec<String>,
    /// The folder of the results. Default: `.scratch/word-inv/<top>` in the workspace root.
    #[arg(long, value_name = "DIR")]
    out: Option<PathBuf>,
    /// The rIC3 binary. Default: `bin/ric3` of `SC_RIC3`.
    #[arg(long, value_name = "FILE")]
    ric3: Option<PathBuf>,
}

fn diags<T>(r: Result<T, Vec<sc_api::diag::Diagnostic>>, what: &str) -> Result<T> {
    r.map_err(|d| {
        let lines: Vec<String> = d
            .iter()
            .map(|d| format!("{}: {}", d.code().as_str(), d.message))
            .collect();
        anyhow::anyhow!("{what}:\n{}", lines.join("\n"))
    })
}

/// Runs the command.
///
/// # Errors
///
/// A stage that fails, a property that is false, or a Lean file that is rejected.
pub fn run(o: &Options) -> Result<()> {
    let text = std::fs::read_to_string(&o.word).with_context(|| o.word.display().to_string())?;
    let (ir, _) = diags(
        sc_equiv_word::read_text(&text, &o.word.display().to_string()),
        "the Word IR text is not read",
    )?;
    let lean = diags(sc_word_lean::export(&ir, &o.top), "the Lean export")?;
    let spec = InvSpec {
        top: o.top.clone(),
        clock: o.clock.clone(),
        reset: o.reset.clone().map(|port| ResetPort {
            port,
            active_low: o.reset_active_low,
        }),
        property: if o.monitor.is_empty() {
            match &o.property {
                Some(p) => Property::Port(p.clone()),
                None => bail!("give --property, or one or more --monitor"),
            }
        } else {
            let mut list = Vec::new();
            for m in &o.monitor {
                let Some((file, top)) = m.rsplit_once('=') else {
                    bail!("--monitor takes FILE=MODULE, not `{m}`");
                };
                let text = std::fs::read_to_string(file).with_context(|| file.to_owned())?;
                list.push(Monitor {
                    text,
                    file: file.to_owned(),
                    top: top.to_owned(),
                });
            }
            Property::Monitors(list)
        },
    };
    let out = o.out.clone().unwrap_or_else(|| {
        crate::workspace_root()
            .join(".scratch/word-inv")
            .join(&o.top)
    });
    let bin = match &o.ric3 {
        Some(b) => b.clone(),
        None => diags(ric3::binary_from_env(), "rIC3")?,
    };
    let src = crate::workspace_root().join("crates/sc-word-lean/lean");
    let pkg = diags(
        sc_word_inv::lake::Package::build(&src, &out.join("pkg")),
        "the Lean library",
    )?;
    let (m, outcome) = diags(prove(&ir, &spec, &lean, &out, &bin, &pkg), "the chain")?;
    println!(
        "model: {} latches ({} state bits), {} gates, {} inputs",
        m.aig.latches().len(),
        m.latches.len(),
        m.aig.num_ands(),
        m.aig.num_inputs()
    );
    match outcome {
        Outcome::Falsified { .. } => bail!(
            "the property is false: rIC3 found a counterexample ({})",
            out.join("cert.aig").display()
        ),
        Outcome::Unknown => bail!("rIC3 gave no result"),
        Outcome::Proved(p) => {
            println!(
                "invariant: {} lemmas, {} gates, {} state bits",
                p.invariant.roots.len(),
                p.invariant.gates(),
                p.invariant.bits()
            );
            println!("rIC3: {:.2?}", p.ric3);
            println!("Lean: {:.2?} ({})", p.lean.wall, p.file.display());
            if !p.lean.accepted {
                bail!("Lean rejected the invariant:\n{}", p.lean.output);
            }
            println!("proved:\n{}", p.lean.output.trim_end());
        }
    }
    Ok(())
}
