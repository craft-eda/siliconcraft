//! The cut store as an analysis of a session: the cuts of every module of the Bit IR in the
//! database, kept by the manager ([`craft_kernel::Analyses`]) until a commit changes the `bit`
//! extension.
//!
//! The key is the database, its generation and the limits. The cuts
//! are ranked by one unit each ([`enumerate`]): a ranking by a cost model or by arrival reads a
//! library and arrival times that are no part of the database, so a store made with one is no
//! analysis of the database and stays with its caller ([`enumerate_priced`](super::api::enumerate_priced) and the others).
//! A commit that does not set the extension leaves the store as it is; one that does makes the
//! manager build it again (the units of the extension that changed are not read before the
//! change tracking of the IR names them).
//!
//! The modules are enumerated one after the other, each over the waves of its own nodes (the
//! work of a module runs in parallel inside it, and the table of a module is sized by its own
//! nodes); after the stage `lower` with the default flat mode the IR is one module.

use craft_api::diag::Diagnostic;
use craft_bit::{BIT, BModuleId, BitIr};
use craft_core::id::Epoch;
use craft_db::{Db, Snapshot};
use craft_kernel::{Analysis, Env, Refresh, Rollback};

use super::api::enumerate;
use super::store::Cuts;
use crate::codes::SYN0506;

/// The limits of an enumeration: `k` is clamped to 2 to 6 and `keep` to at least 1.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CutKnobs {
    /// The most leaves of a cut.
    pub k: u8,
    /// The most cuts kept per node.
    pub keep: u16,
}

/// The cuts of the modules of the Bit IR of the database, in module order.
#[derive(Debug)]
pub struct CutStore {
    by_module: Vec<(BModuleId, Cuts)>,
    epoch: Epoch,
}

impl CutStore {
    /// The cuts of module `m`, `None` for a module the Bit IR does not hold.
    #[must_use]
    pub fn of(&self, m: BModuleId) -> Option<&Cuts> {
        self.by_module.iter().find(|(x, _)| *x == m).map(|(_, c)| c)
    }

    /// The cuts of every module, in module order.
    #[must_use]
    pub fn modules(&self) -> &[(BModuleId, Cuts)] {
        &self.by_module
    }
}

impl Rollback for CutStore {}

impl Analysis for CutStore {
    const NAME: &'static str = "cuts";
    const CROSSES_STEPS: bool = false;
    /// The whole Bit IR.
    type Scope = ();
    type Knobs = CutKnobs;

    fn build(db: &Db, _: &mut Env, (): &(), knobs: &CutKnobs) -> Result<CutStore, Diagnostic> {
        let snap = db.snapshot();
        let ir = snap.design.ext::<BitIr>(&BIT).ok_or_else(|| {
            Diagnostic::new(
                SYN0506,
                "the design holds no Bit IR: run the stage `lower` of `synthesize` first",
            )
        })?;
        let by_module = ir
            .modules()
            .into_iter()
            .map(|m| (m, enumerate(ir, m, knobs.k, knobs.keep)))
            .collect();
        Ok(CutStore {
            by_module,
            epoch: snap.epoch,
        })
    }

    fn epoch(&self) -> Epoch {
        self.epoch
    }

    /// Not counted: a value of this type never crosses a step, so no figure is reported.
    fn bytes(&self) -> u64 {
        0
    }

    fn current(&self, snap: &Snapshot) -> bool {
        self.epoch == snap.epoch
    }

    fn sync(&mut self, db: &Db, _: &mut Env) -> Result<Refresh, Diagnostic> {
        match db.changes_since(self.epoch) {
            Some(d) if !d.extensions.contains(&BIT.name) => {
                self.epoch = db.snapshot().epoch;
                Ok(Refresh::Synced)
            }
            _ => Ok(Refresh::Rebuild),
        }
    }
}
