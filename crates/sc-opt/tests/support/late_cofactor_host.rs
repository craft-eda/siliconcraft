//! The pass test host of `late_cofactor`: [`run_late`] runs `bit(late_cofactor)` on a Bit IR
//! text with the library set of the case and the constraints of its `SDC:` file, the knob
//! `logic_opt.late_cofactor` on. The `RUN:` line takes `knob=<name>:<value>` words (a knob of the
//! run) and `threads=<n>` (the size of the pool, 1 by default).

use std::sync::Arc;

use sc_api::diag::Diagnostic;
use sc_api::knob::KnobValue;
use sc_bit::BitIr;
use sc_db::{Db, LibSet};
use sc_pass::{IrKind, Item, Pipeline, run_pass};
use sc_synth::BitSubject;
use sc_synth::codes::{SYN1501, SYN1503, SYN1507, SYN1509, SYN1510};
use sc_synth::host::BitText;

use sc_opt::hooks::LateCofactorFault;
use sc_opt::late_cofactor::LateCofactor;

use crate::datapath_host::{datapath_env, set_knob, split_extras};

/// What [`run_late`] made: the Bit IR before and after the pass, the database of the run and
/// the notes of the pass.
pub(crate) struct Lated {
    /// The Bit IR of the text.
    pub(crate) before: BitIr,
    /// The Bit IR after the pass.
    pub(crate) after: BitIr,
    /// The database of the run.
    pub(crate) db: Db,
    /// The notes of the pass (`SYN093x`, `SYN094x`), as comment lines.
    pub(crate) lines: Vec<String>,
}

impl Lated {
    /// The canonical text of the Bit IR after the pass, then the notes as `// ` comments.
    #[must_use]
    pub(crate) fn print(&self) -> String {
        let mut out = sc_bit::text::print(&self.after, &self.db.snapshot().design);
        for l in &self.lines {
            out.push_str("// ");
            out.push_str(l);
            out.push('\n');
        }
        out
    }
}

/// Checks that `pipeline` is `bit(late_cofactor)`.
fn check_pipeline(pipeline: &str) -> Result<(), Diagnostic> {
    let parsed = Pipeline::parse(pipeline).map_err(|e| {
        Diagnostic::new(
            SYN1501,
            format!("pipeline `{pipeline}`, column {}: {}", e.column, e.message),
        )
    })?;
    let segments = parsed.segments();
    let [(IrKind::Bit, items)] = &segments[..] else {
        return Err(Diagnostic::new(
            SYN1507,
            format!("pipeline `{pipeline}` is not `bit(late_cofactor)`"),
        ));
    };
    let [Item::Pass(spec)] = &items[..] else {
        return Err(Diagnostic::new(
            SYN1507,
            format!("pipeline `{pipeline}` is not `bit(late_cofactor)`"),
        ));
    };
    if spec.name != LateCofactor::META.name {
        return Err(Diagnostic::new(
            SYN1503,
            format!(
                "pipeline `{pipeline}`, column {}: `{}` is no pass of this pipeline, which is `bit(late_cofactor)`",
                spec.column, spec.name
            ),
        ));
    }
    Ok(())
}

/// The pipeline of `run` without a trailing `threads=<n>` word, and `n` (1 without one).
fn split_threads(run: &str) -> (String, usize) {
    let mut threads = 1;
    let mut rest = Vec::new();
    for w in run.split_whitespace() {
        match w.strip_prefix("threads=").map(str::parse) {
            Some(Ok(n)) => threads = n,
            _ => rest.push(w),
        }
    }
    (rest.join(" "), threads)
}

/// Runs `bit(late_cofactor)` on `text` with the constraints `sdc` (text and name) and the library
/// set `libs`, with the fault `fault` armed; see the module.
///
/// # Errors
/// `SYN1501`, `SYN1503` and `SYN1507` for the pipeline, `SYN1509` for constraints that do not
/// read, `SYN1510` for the library set, and whatever the runner and the pass raise.
pub(crate) fn run_late(
    text: &BitText,
    run: &str,
    sdc: Option<(&str, &str)>,
    libs: &Arc<LibSet>,
    fault: Option<LateCofactorFault>,
) -> Result<Lated, Diagnostic> {
    let (run, threads) = split_threads(run);
    let (pipeline, extras) = split_extras(&run);
    check_pipeline(&pipeline)?;
    let mut env = datapath_env();
    env.knobs
        .insert("logic_opt.late_cofactor".to_owned(), KnobValue::Bool(true));
    for (k, v) in &extras.knobs {
        set_knob(&mut env, k, v);
    }
    let before = text.ir.clone();
    let mut db = Db::from_snapshot(&text.db().snapshot());
    {
        let mut t = db.begin();
        t.set_libs((**libs).clone())
            .map_err(|e| Diagnostic::new(SYN1510, format!("the library set does not set: {e}")))?;
        t.set_extension(Arc::new(before.clone()))
            .map_err(Diagnostic::from)?;
        if let Some((s, name)) = sdc {
            let (cmds, _) = sc_io::sdc::read(s.as_bytes(), name).map_err(|ds| {
                let why = ds.first().map_or_else(String::new, |d| {
                    format!(": {} {}", d.code().as_str(), d.message)
                });
                Diagnostic::new(
                    SYN1509,
                    format!("the constraints `{name}` do not read{why}"),
                )
            })?;
            t.add_constraints(name, "default", cmds)
                .map_err(Diagnostic::from)?;
        }
        let _ = t.commit("pass.late_cofactor");
    }
    let mut subject = BitSubject {
        ir: before.clone(),
        regions: db.snapshot().design.dp_regions.clone(),
        libs: Some(libs.clone()),
        tops: Vec::new(),
        kept: Vec::new(),
    };
    let notes = sc_kernel::run_at(threads, || {
        // the fault is armed on the thread that runs the pass, which reads it once there
        let _armed = fault.map(sc_opt::hooks::arm);
        let mut pass = LateCofactor::new(&db);
        let check = pass.check();
        run_pass(&mut env, &mut pass, &mut subject, &check)?;
        Ok::<_, Diagnostic>(std::mem::take(&mut pass.report.notes))
    })??;
    let (emitted, _) = env.events.take_sorted();
    let line = |d: &Diagnostic| format!("{}: {}", d.code().as_str(), d.message.replace('\n', " "));
    let lines = emitted
        .iter()
        .map(|(_, _, d)| d)
        .chain(&notes)
        .filter(|d| {
            let c = d.code().as_str();
            c.starts_with("SYN093") || c.starts_with("SYN094")
        })
        .map(line)
        .collect();
    Ok(Lated {
        before,
        after: subject.ir,
        db,
        lines,
    })
}
