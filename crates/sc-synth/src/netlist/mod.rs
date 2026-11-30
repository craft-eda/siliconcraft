//! The netlist of the database as a subject of the pass runner.
//!
//! [`NetlistSubject`] owns a [`Db`]. A pass of the subject edits it through one transaction and
//! commits it with the label of the pass, so the change log of the database is the journal of
//! the pass: there is no second one. The runner keeps the input as a frozen copy
//! ([`Subject::save`]): a database that holds the snapshot of the input (the tables are shared
//! copy-on-write, so nothing is copied) and a [`Mark`] on the journal of the working database.
//! A failed pass takes its commit back through the mark ([`Db::back_to`]); a kept pass lets the
//! mark go. A frozen copy is for reading only.
//!
//! - Verifier ([`verify_design`]): every pin and every port is on a live net of its own module
//!   (`SYN1605`). It reads the connectivity only, so it costs time in the pins and ports of
//!   the design. It runs with `run.self_check` only.
//! - Units: a pass that commits nothing leaves the epoch of the snapshot as it was, so
//!   [`Subject::touched`] names no unit and the runner does not verify the result again. After
//!   a commit the touched units are not known and the whole netlist is verified.
//! - Metrics: the live instances and nets before and after the pass.
//! - Work: one unit for each instance row and net row.
//! - Self-check: [`NetlistRefinement`] pairs every load of the input with the same load of the
//!   result and compares what each one reads, on the patterns of `synth.self_check_patterns`.
//!   The knobs are `run.self_check` and `synth.self_check_patterns`; a command that runs a
//!   netlist pass declares those two and not the whole `synth` set.

mod refine;
mod roles;

use sc_api::diag::Diagnostic;
use sc_api::knob::{KnobValue, KnobValues, Knobs as _};
use sc_core::id::{NetId, PinId, PortId};
use sc_core::names::NameLookup;
use sc_db::{Db, Design, Mark};
use sc_pass::{SelfCheck, Subject, SubjectCodes};

use crate::codes::{SYN1601, SYN1602, SYN1603, SYN1604, SYN1605, SYN1607};
use crate::knobs::RunSelfCheck;

pub use refine::NetlistRefinement;
pub use roles::{PortDirs, constant_output, drives, port_dirs};

/// The netlist of a database that a pass edits.
#[derive(Debug)]
pub struct NetlistSubject {
    db: Db,
    /// The mark on the journal of the working database that [`Subject::save`] opened, held by
    /// the frozen copy that it returned. `None` in the working subject.
    mark: Option<Mark>,
}

impl Clone for NetlistSubject {
    /// A frozen copy: a database that holds the snapshot of this subject (the tables are shared,
    /// nothing is copied) and no mark. It is for reading: the check compares with it and the
    /// verifier reads it; a pass must not edit it. [`Subject::save`] is the copy that also pins
    /// the journal.
    fn clone(&self) -> Self {
        NetlistSubject {
            db: Db::from_snapshot(&self.db.snapshot()),
            mark: None,
        }
    }
}

impl NetlistSubject {
    /// A subject over `db`.
    #[must_use]
    pub fn new(db: Db) -> Self {
        NetlistSubject { db, mark: None }
    }

    /// The database, with every commit the passes made.
    #[must_use]
    pub fn into_db(self) -> Db {
        self.db
    }

    /// The database, to read.
    #[must_use]
    pub fn db(&self) -> &Db {
        &self.db
    }

    /// The database, for a pass to open its transaction on.
    pub fn db_mut(&mut self) -> &mut Db {
        &mut self.db
    }

    /// The design of the latest snapshot (a clone of the columns, which are shared).
    #[must_use]
    pub fn design(&self) -> Design {
        self.db.snapshot().design
    }
}

/// Runs `f` on a [`NetlistSubject`] that owns `db` for the call. The database goes back into
/// `db` when `f` returns and when it unwinds, so a panic never leaves `db` empty. After a panic
/// the database is as the pass left it: the mark that [`Subject::save`] opened stays open until
/// the step ends (it is no longer used), and a commit made before the panic stays. The host that
/// catches the panic (the session of `sc-server`) stops the session, so neither is read again.
pub fn with_subject<R>(db: &mut Db, f: impl FnOnce(&mut NetlistSubject) -> R) -> R {
    struct Back<'a> {
        slot: &'a mut Db,
        subject: NetlistSubject,
    }
    impl Drop for Back<'_> {
        fn drop(&mut self) {
            *self.slot = std::mem::take(&mut self.subject.db);
        }
    }
    let taken = std::mem::take(db);
    let mut back = Back {
        slot: db,
        subject: NetlistSubject::new(taken),
    };
    f(&mut back.subject)
}

/// The runner codes of the netlist subject. The metrics of a pass are `synth.<pass>.*`.
#[must_use]
pub fn netlist_codes() -> SubjectCodes {
    SubjectCodes {
        metric_prefix: "synth",
        bad_input: SYN1601,
        bad_result: SYN1602,
        mismatch: SYN1603,
        unchecked: SYN1604,
    }
}

/// The self-check of a netlist pass: `run.self_check` and `synth.self_check_patterns`.
///
/// # Errors
/// `API0003` for a knob that is missing or has a bad value.
pub fn self_check(knobs: &KnobValues) -> Result<SelfCheck, Diagnostic> {
    let on = RunSelfCheck::from_values(knobs)?.self_check;
    let patterns = match knobs.get("synth.self_check_patterns") {
        Some(KnobValue::Int(n)) if *n >= 2 => u32::try_from(*n).unwrap_or(u32::MAX),
        _ => {
            return Err(Diagnostic::new(
                sc_api::diag::API0003,
                "knob `synth.self_check_patterns` is missing or is not an integer of at least 2",
            ));
        }
    };
    Ok(SelfCheck { on, patterns })
}

fn count(alive: impl Iterator<Item = bool>) -> f64 {
    #[allow(clippy::cast_precision_loss, reason = "counts of rows, far below 2^53")]
    let n = alive.filter(|a| *a).count() as f64;
    n
}

impl Subject for NetlistSubject {
    fn verify(&self) -> Vec<Diagnostic> {
        verify_design(&self.design())
    }

    fn metrics(&self) -> Vec<(&'static str, f64)> {
        let d = self.design();
        vec![
            (
                "instances",
                count((0..d.insts.len()).map(|i| *d.insts.alive.get(i))),
            ),
            (
                "nets",
                count((0..d.nets.len()).map(|i| *d.nets.alive.get(i))),
            ),
        ]
    }

    fn work(&self) -> u64 {
        let d = self.design();
        (u64::from(d.insts.len()) + u64::from(d.nets.len())).max(1)
    }

    /// No unit when nothing was committed since `since` (the snapshot is the same), else not
    /// known.
    fn touched(&self, since: &Self) -> Option<Vec<u32>> {
        (self.db.snapshot().epoch == since.db.snapshot().epoch).then(Vec::new)
    }

    fn codes() -> SubjectCodes {
        netlist_codes()
    }

    fn self_check(knobs: &KnobValues) -> Result<SelfCheck, Diagnostic> {
        self_check(knobs)
    }

    fn save(&mut self) -> Self {
        let mark = self.db.mark();
        NetlistSubject {
            db: Db::from_snapshot(&self.db.snapshot()),
            mark: Some(mark),
        }
    }

    fn restore(&mut self, mut saved: Self) -> Result<(), Diagnostic> {
        let Some(mark) = saved.mark.take() else {
            return Ok(());
        };
        self.db.back_to(mark).map(|_| ()).map_err(|e| {
            Diagnostic::new(
                SYN1607,
                format!("the commit of the pass could not be taken back: {e}"),
            )
        })
    }

    fn keep(&mut self, mut saved: Self) -> Result<(), Diagnostic> {
        let Some(mark) = saved.mark.take() else {
            return Ok(());
        };
        self.db.release_mark(mark).map_err(|e| {
            Diagnostic::new(
                SYN1607,
                format!("the journal mark of the pass could not be released: {e}"),
            )
        })
    }
}

/// The problems of the connectivity of `d`: a pin or a port on a dead net or on a net of
/// another module (`SYN1605`), at most 16.
#[must_use]
pub fn verify_design(d: &Design) -> Vec<Diagnostic> {
    const MAX: usize = 16;
    let mut out = Vec::new();
    for i in 0..d.pins.len() {
        if out.len() >= MAX {
            return out;
        }
        let pin = PinId::new(i);
        if !d.pins.is_alive(pin) {
            continue;
        }
        let inst = *d.pins.inst.get(i);
        if !d.insts.is_alive(inst) {
            continue;
        }
        let Some(net) = *d.pins.net.get(i) else {
            continue;
        };
        if let Some(why) = bad_net(d, net, *d.insts.parent.get(inst.raw())) {
            out.push(Diagnostic::new(
                SYN1605,
                format!(
                    "pin `{}` of instance `{}` is on net `{}`, {why}",
                    d.name(*d.pins.port.get(i)),
                    d.name(*d.insts.name.get(inst.raw())),
                    d.name(*d.nets.name.get(net.raw())),
                ),
            ));
        }
    }
    for i in 0..d.ports.len() {
        if out.len() >= MAX {
            return out;
        }
        let port = PortId::new(i);
        if !d.ports.is_alive(port) {
            continue;
        }
        let Some(net) = d.ports.net_of(port) else {
            continue;
        };
        if let Some(why) = bad_net(d, net, *d.ports.module.get(i)) {
            out.push(Diagnostic::new(
                SYN1605,
                format!(
                    "port `{}` is on net `{}`, {why}",
                    d.name(*d.ports.name.get(i)),
                    d.name(*d.nets.name.get(net.raw())),
                ),
            ));
        }
    }
    out
}

/// Why `net` cannot be on a pin or port of `module`, if it cannot.
fn bad_net(d: &Design, net: NetId, module: sc_core::id::ModuleId) -> Option<&'static str> {
    if !d.nets.is_alive(net) {
        Some("which is dead")
    } else if *d.nets.parent.get(net.raw()) != module {
        Some("which is a net of another module")
    } else {
        None
    }
}
