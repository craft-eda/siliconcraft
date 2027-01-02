//! `techmap`: the Bit IR mapped to library cells and written as the netlist, as a pass that
//! changes the IR.
//!
//! [`Techmap`] is a [`craft_pass::Transition`] from a [`BitSubject`] to a [`NetlistSubject`]. The
//! pass borrows the database of the command for the run and never takes it: it maps
//! ([`map_design_live`]) and writes the netlist and the literal table of the cover into one
//! transaction that it holds open. The result handed to the runner is a frozen view of the
//! design of that transaction (the tables are shared, nothing is copied), so the runner
//! verifies the netlist (`SYN1605`) and checks it through [`TechmapRefinement`] (the netlist is
//! read back as a Bit IR and compared with the Bit IR it was written from, by simulation and
//! then SAT, paired by name) before anything is committed. [`Transition::keep`] commits the
//! transaction with the label the stage `map`; [`Transition::undo`] drops it.
//!
//! Order: check, then commit, as the step did before it was a pass. A failed check leaves the
//! database as it was, with no commit, no journal mark and no epoch spent. Taking a commit back
//! through a journal mark (what [`NetlistSubject`] does for a pass that edits the netlist)
//! publishes two epochs and a change log entry, which a reader of the database can see, so the
//! pass does not commit first. The database is never moved out of the command, so a panic
//! anywhere in the run drops the transaction and the database stays where it was; that is the
//! guarantee of [`crate::netlist::with_subject`], reached here without lending the database
//! because the transaction is the only thing the pass holds.
//!
//! Cost: the mapping is per module in parallel inside [`map_design_live`]; the read-back check
//! is per module and per unit of cone cost. The commit is serial and in proportion to the
//! netlist written.

use std::sync::{Arc, Mutex};

use craft_api::diag::Diagnostic;
use craft_api::fact::Fact;
use craft_api::knob::Knobs as _;
use craft_bit::BitIr;
use craft_db::{Db, LibSet, Snapshot, Txn};
use craft_kernel::{Env, fail_in, split_failure};
use craft_pass::{
    Check, CheckKind, IrKind, Mismatch, OutputBy, PassMeta, SubjectCodes, Transition,
};
use craft_sat::SatKnobs;
use sc_check::CheckKnobs;

use crate::check::check_opts;
use crate::codes::{SYN0001, SYN0002, SYN0005, SYN0006, SYN0546, SYN1602};
use crate::dce::BitSubject;
use crate::map::import::check_netlist_with;
use crate::map::netlist::NetlistStats;
use crate::map::{MapOpts, Mapped, map_design_live};
use crate::matchlib::MatchLib;
use crate::netlist::NetlistSubject;
use crate::progress::LiveProgress;
use crate::stored::StoredLitNets;

/// The runner codes of the technology map: the input is a Bit IR and the result a netlist.
#[must_use]
pub fn techmap_codes() -> SubjectCodes {
    SubjectCodes {
        metric_prefix: "synth",
        bad_input: SYN0006,
        bad_result: SYN1602,
        mismatch: SYN0002,
        unchecked: SYN0005,
    }
}

/// A test-only fault of the exact passes of [`Techmap`]. Each one changes what the pass asks of
/// the cover or reports of it, on the thread of the caller, so no worker thread reads a fault.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TechmapFault {
    /// One exact pass runs, whatever the passes after it would gain (`exact_one_pass`).
    ExactOnePass,
    /// The exact passes do not end at the first that gains nothing: all `map.exact_passes` run
    /// (`exact_no_stop`).
    ExactNoStop,
    /// The note of the passes that the bound ended while they gained is dropped
    /// (`exact_no_limit_note`).
    ExactNoLimitNote,
}

impl TechmapFault {
    /// Every fault.
    pub const ALL: [TechmapFault; 3] = [
        TechmapFault::ExactOnePass,
        TechmapFault::ExactNoStop,
        TechmapFault::ExactNoLimitNote,
    ];

    /// The name after `techmap.` in a `MUTATE:` line.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            TechmapFault::ExactOnePass => "exact_one_pass",
            TechmapFault::ExactNoStop => "exact_no_stop",
            TechmapFault::ExactNoLimitNote => "exact_no_limit_note",
        }
    }

    /// The fault of that name.
    #[must_use]
    pub fn parse(name: &str) -> Option<TechmapFault> {
        TechmapFault::ALL.into_iter().find(|f| f.name() == name)
    }
}

/// The technology map of the Bit IR.
pub struct Techmap<'a> {
    /// The database the netlist is written into, borrowed for one run: the run moves it into
    /// `txn`.
    db: Option<&'a mut Db>,
    libs: &'a LibSet,
    lib: &'a MatchLib,
    opts: &'a MapOpts,
    /// What the last run mapped: the counts, the notes and the statistics of the cover.
    pub mapped: Option<Arc<Mapped>>,
    /// A fault for the tests of the pass; `None` in every flow.
    pub fault: Option<TechmapFault>,
    /// The netlist written by the last run, open until `keep` commits it or `undo` drops it.
    txn: Option<Txn<'a>>,
}

impl<'a> Techmap<'a> {
    /// The description of the pass. Its check reads the netlist back and compares it with the
    /// Bit IR within `sat.inproc_conflicts` conflicts a call.
    pub const META: PassMeta = PassMeta::new(
        "techmap",
        "Map the Bit IR to library cells and write the netlist",
        IrKind::Bit,
    )
    .with_produces(IrKind::Netlist)
    .with_parts(
        &[Fact::Bit, Fact::Library, Fact::Constraints],
        &[Fact::Netlist],
    )
    .with_knobs(&["map", "synth", "run.self_check", "dft", "check", "sat"])
    .with_codes(&["SYN0546", "SYN0548"])
    .with_phases(&["map", "check", "commit"])
    .with_facts(
        &[Fact::Bit, Fact::Library, Fact::Constraints],
        &[Fact::Netlist],
        &[],
    )
    .with_check(CheckKind::Output {
        by: OutputBy::Prove {
            conflicts: "sat.inproc_conflicts",
        },
    });

    /// A map of the Bit IR into `db`, with the usable cells `lib` of `libs`.
    #[must_use]
    pub fn new(db: &'a mut Db, libs: &'a LibSet, lib: &'a MatchLib, opts: &'a MapOpts) -> Self {
        Techmap {
            db: Some(db),
            libs,
            lib,
            opts,
            mapped: None,
            fault: None,
            txn: None,
        }
    }
}

/// The boundary nets of the arithmetic regions by role, and the literal table, written into `t`.
fn write_back(t: &mut Txn<'_>, bit: &BitIr, s: &NetlistStats) -> Result<(), Diagnostic> {
    for (bm, r, ports) in bit.arith_regions() {
        if r.raw() >= t.design().dp_regions.len() || !t.design().dp_regions.is_alive(r) {
            continue;
        }
        let Some(nets) = s.lit_nets.module(bm) else {
            continue;
        };
        // The net of a role is the net of its literal, or the net of the complement when the
        // cover made the signal in the other polarity (the port says so). A constant has no
        // net: the port holds its value. Any other signal must have a net.
        let mut v = Vec::with_capacity(ports.len());
        for &(role, l) in ports {
            if l.node().raw() == 0 {
                v.push((role, None, l.is_compl()));
                continue;
            }
            let found = nets
                .net(l)
                .map(|n| (n, false))
                .or_else(|| nets.net(l.not()).map(|n| (n, true)));
            // A node whose function is constant has no net: the port holds its value.
            if found.is_none()
                && let Some(&value) = s.constants.get(&(bm.raw(), l.raw()))
            {
                v.push((role, None, value));
                continue;
            }
            let Some((n, inverted)) = found else {
                return Err(Diagnostic::new(
                    SYN0546,
                    format!(
                        "the signal of the role {role:?} of the arithmetic region {r} has no net in the netlist"
                    ),
                ));
            };
            v.push((role, Some(n), inverted));
        }
        t.set_dp_ports(r, v).map_err(Diagnostic::from)?;
    }
    t.set_extension(Arc::new(StoredLitNets::new(&s.lit_nets)))
        .map_err(Diagnostic::from)
}

impl<'a> Transition<BitSubject, NetlistSubject> for Techmap<'a> {
    type Evidence = Arc<Mapped>;

    fn meta(&self) -> PassMeta {
        Self::META
    }

    fn codes(&self) -> SubjectCodes {
        techmap_codes()
    }

    fn run(
        &mut self,
        from: &BitSubject,
        env: &mut Env,
    ) -> Result<(NetlistSubject, Arc<Mapped>), Diagnostic> {
        let Some(db) = self.db.take() else {
            return Err(Diagnostic::new(
                SYN0001,
                "the pass techmap ran twice: it is lent the database for one run",
            ));
        };
        let epoch = db.snapshot().epoch;
        let mapping = env.live.phase("map");
        let mut t: Txn<'a> = Db::begin(db);
        // The map writes the whole netlist: one counted op, not one logged op for each call.
        t.bulk();
        let progress = |d, n| env.live.progress(d, n);
        // The faults of the exact passes (test only) change the options of this run.
        let faulty = self.fault.map(|f| {
            let mut o = self.opts.clone();
            match f {
                TechmapFault::ExactOnePass => o.exact_passes = o.exact_passes.min(1),
                TechmapFault::ExactNoStop => o.exact_stop = false,
                TechmapFault::ExactNoLimitNote => {}
            }
            o
        });
        let opts = faulty.as_ref().unwrap_or(self.opts);
        let result = map_design_live(
            &from.ir, self.lib, self.libs, opts, &mut t, &progress, &env.live,
        );
        let mut mapped = match result {
            Ok(m) => m,
            Err(diags) => return Err(fail_in(env, diags, "mapping")),
        };
        if self.fault == Some(TechmapFault::ExactNoLimitNote) {
            mapped.notes.retain(|n| n.code().as_str() != "SYN0548");
        }
        drop(mapping);
        write_back(&mut t, &from.ir, &mapped.stats)?;
        let view = NetlistSubject::new(Db::from_snapshot(&Snapshot {
            design: t.design().clone(),
            epoch,
        }));
        self.txn = Some(t);
        let mapped = Arc::new(mapped);
        self.mapped = Some(mapped.clone());
        Ok((view, mapped))
    }

    fn keep(&mut self, _to: &mut NetlistSubject, env: &mut Env) -> Result<(), Diagnostic> {
        if let Some(t) = self.txn.take() {
            let _commit = env.live.phase("commit");
            let _ = t.commit("synth.map");
        }
        Ok(())
    }

    fn undo(&mut self, _to: NetlistSubject) -> Result<(), Diagnostic> {
        // Nothing was committed: the transaction goes and the database is as it was.
        self.txn = None;
        Ok(())
    }
}

/// The check of the map: the netlist read back against the Bit IR it was written from.
#[derive(Debug, Default)]
pub struct TechmapRefinement {
    /// What the check left to say: the notes of an open output, or the diagnostics of a failure
    /// besides its error, for the caller to emit in order.
    notes: Mutex<Vec<Diagnostic>>,
    /// The outputs proved and the outputs left open, after a check that ended.
    counts: Mutex<Option<(u64, u64)>>,
}

impl TechmapRefinement {
    /// The diagnostics the check holds, in order.
    #[must_use]
    pub fn take_notes(&self) -> Vec<Diagnostic> {
        std::mem::take(
            &mut *self
                .notes
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        )
    }

    /// The outputs proved and the outputs left open; `None` when the check did not run.
    #[must_use]
    pub fn counts(&self) -> Option<(u64, u64)> {
        *self
            .counts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

impl Check<BitSubject, NetlistSubject> for TechmapRefinement {
    type Evidence = Arc<Mapped>;

    /// The read-back runs `check.sim_words` words on every node of the Bit IR; its budget
    /// (`sat.inproc_conflicts`) is a conflict count, not a pattern count.
    fn cost(
        &self,
        _before: &BitSubject,
        _after: &NetlistSubject,
        charged: u64,
        _patterns: u32,
        env: &Env,
    ) -> Result<u64, Diagnostic> {
        let words = CheckKnobs::from_values(&env.knobs)?.sim_words;
        Ok(charged.saturating_mul(u64::try_from(words).unwrap_or(u64::MAX)))
    }

    fn check(
        &self,
        before: &BitSubject,
        after: &NetlistSubject,
        mapped: &Arc<Mapped>,
        env: &Env,
        _patterns: u32,
    ) -> Result<Vec<Mismatch>, Diagnostic> {
        let check = CheckKnobs::from_values(&env.knobs)?;
        let sat = SatKnobs::from_values(&env.knobs)?;
        let opts = check_opts(env, &check, &sat);
        let _phase = env.live.phase("check");
        let design = after.design();
        let found = check_netlist_with(
            &before.ir,
            &design,
            Some(&mapped.stats.lit_nets),
            &opts,
            &env.job,
            &LiveProgress(&env.live),
        );
        let mut notes = self
            .notes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        match found {
            Ok(c) => {
                notes.extend(c.notes);
                *self
                    .counts
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) =
                    Some((c.outputs.saturating_sub(c.unproved), c.unproved));
                Ok(Vec::new())
            }
            Err(diags) => {
                let (first, rest) = split_failure(diags, "checking the netlist");
                notes.extend(rest);
                Err(first)
            }
        }
    }
}
