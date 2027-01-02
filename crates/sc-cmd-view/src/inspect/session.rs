//! The indexes of a session. A served view builds its name index and net index once
//! (`ObjectIndex`, `LazyNetIndex`, in the environment). A session has no such view: it runs one
//! command at a time on a database that changes. The database keeps the indexes of the last
//! snapshot a command read (`Db::derived`), so a script that asks a thousand references builds
//! them once; a later epoch builds anew, and the indexes go with the database. The build runs on
//! the calling thread's pool (the command is a task of the session), without a shared cell to
//! wait on.

use std::sync::Arc;

use craft_db::{Db, Snapshot};

use super::{Built, Error, NetIndex};

/// The name index of `snap`, built by the first call for this snapshot.
pub(super) fn names(db: &Db, snap: &Snapshot) -> Arc<Result<Built, Error>> {
    db.derived(snap.epoch, || super::names::build(&snap.design))
}

/// The net index of `snap`, built by the first call for this snapshot.
pub(super) fn nets(db: &Db, snap: &Snapshot) -> Arc<NetIndex> {
    db.derived(snap.epoch, || NetIndex::build(&snap.design))
}
