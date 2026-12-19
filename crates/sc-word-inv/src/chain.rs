//! The chain: model, model checker, invariant, Lean.

use std::path::{Path, PathBuf};
use std::time::Duration;

use sc_api::diag::Diagnostic;
use sc_word::WordIr;

use crate::codes::WIV0004;
use crate::invariant::{Invariant, from_certificate};
use crate::lake::{Check, Package};
use crate::model::{InvModel, InvSpec, build};
use crate::ric3::{Answer, run};

/// A proof that Lean accepted, or the file Lean rejected.
#[derive(Clone, Debug)]
pub struct Proof {
    /// The invariant.
    pub invariant: Invariant,
    /// The wall time of rIC3.
    pub ric3: Duration,
    /// The Lean run on the export and the theorems.
    pub lean: Check,
    /// The Lean file.
    pub file: PathBuf,
}

/// What the chain found.
#[derive(Clone, Debug)]
pub enum Outcome {
    /// The property is violated. The witness is in the AIGER witness format (`cert.aig` in the
    /// work folder holds it too).
    Falsified {
        /// The text of the witness.
        witness: String,
    },
    /// rIC3 gave no result.
    Unknown,
    /// An invariant, checked by Lean or not (see `Proof::lean`).
    Proved(Box<Proof>),
}

/// Runs the chain on `ir` in the folder `work`: writes `model.aig`, runs rIC3 (`ric3`) for
/// `cert.aig`, builds the invariant, writes `<top>_inv.lean` (the export `lean_export` of the
/// same design and the theorems) and checks it in `pkg`.
///
/// # Errors
///
/// The errors of the stages: model (`WIV0001`, `WIV0002`, `WLN`, `EQV`), rIC3 (`WIV0003`),
/// certificate (`WIV0004`) and Lean (`WIV0005`).
pub fn prove(
    ir: &WordIr,
    spec: &InvSpec,
    lean_export: &str,
    work: &Path,
    ric3: &Path,
    pkg: &Package,
) -> Result<(InvModel, Outcome), Vec<Diagnostic>> {
    let m = build(ir, spec)?;
    let io = |what: &str, e: std::io::Error| vec![Diagnostic::new(WIV0004, format!("{what}: {e}"))];
    std::fs::create_dir_all(work).map_err(|e| io("work folder", e))?;
    let model = work.join("model.aig");
    let cert = work.join("cert.aig");
    std::fs::write(&model, m.aiger().map_err(|e| io("model", e))?).map_err(|e| io("model", e))?;
    let r = run(ric3, &model, &cert)?;
    match r.answer {
        Answer::Unsafe => {
            let witness = std::fs::read_to_string(&cert).map_err(|e| io("witness", e))?;
            return Ok((m, Outcome::Falsified { witness }));
        }
        Answer::Unknown => return Ok((m, Outcome::Unknown)),
        Answer::Safe => {}
    }
    let file = std::fs::File::open(&cert).map_err(|e| io("certificate", e))?;
    let invariant = from_certificate(&m, std::io::BufReader::new(file))?;
    let mut text = lean_export.to_owned();
    if let crate::model::Property::Module(mon) = &spec.property {
        // The module of the monitor goes after the design, without its header lines.
        let export = sc_word_lean::export(&mon.ir, &mon.top)?;
        let body = export
            .split_once("import ScWord\n")
            .map_or(export.as_str(), |(_, rest)| rest);
        text.push_str(body);
    }
    text.push_str(&crate::lean::theorems(&m, &invariant));
    let path = work.join(format!("{}_inv.lean", spec.top));
    std::fs::write(&path, text).map_err(|e| io("lean file", e))?;
    let lean = pkg.check(&path)?;
    Ok((
        m,
        Outcome::Proved(Box::new(Proof {
            invariant,
            ric3: r.wall,
            lean,
            file: path,
        })),
    ))
}
