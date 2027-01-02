//! Generation-tagged IDs: tags that go stale when the design is compacted.

#[cfg(test)]
use craft_api::diag::ObjRef;
use craft_core::id::GenId;
#[cfg(test)]
use craft_core::id::{InstId, ModuleId, NetId, PinId};

use crate::db::Snapshot;
#[cfg(test)]
use crate::error::DbError;

impl Snapshot {
    /// Tags `id` with the generation of this snapshot.
    #[must_use]
    pub fn tag<T: Copy>(&self, id: T) -> GenId<T> {
        GenId {
            id,
            generation: self.design.generation,
        }
    }

    #[cfg(test)]
    fn check_gen(&self, generation: u32) -> Result<(), DbError> {
        let expected = self.design.generation;
        if generation == expected {
            Ok(())
        } else {
            Err(DbError::StaleId {
                expected,
                got: generation,
            })
        }
    }

    /// The module a tag names.
    ///
    /// # Errors
    /// [`DbError::StaleId`] when the generation differs, [`DbError::OutOfRange`] when the
    /// row does not exist, [`DbError::Dead`] when it is a tombstone.
    #[cfg(test)]
    pub(crate) fn resolve_module(&self, g: GenId<ModuleId>) -> Result<ModuleId, DbError> {
        self.check_gen(g.generation)?;
        let t = &self.design.modules;
        if g.id.raw() >= t.len() {
            Err(DbError::OutOfRange(ObjRef::Module(g.id)))
        } else if t.is_alive(g.id) {
            Ok(g.id)
        } else {
            Err(DbError::Dead(ObjRef::Module(g.id)))
        }
    }

    /// The instance a tag names.
    ///
    /// # Errors
    /// [`DbError::StaleId`] when the generation differs, [`DbError::OutOfRange`] when the
    /// row does not exist, [`DbError::Dead`] when it is a tombstone.
    #[cfg(test)]
    pub(crate) fn resolve_inst(&self, g: GenId<InstId>) -> Result<InstId, DbError> {
        self.check_gen(g.generation)?;
        let t = &self.design.insts;
        if g.id.raw() >= t.len() {
            Err(DbError::OutOfRange(ObjRef::Inst(g.id)))
        } else if t.is_alive(g.id) {
            Ok(g.id)
        } else {
            Err(DbError::Dead(ObjRef::Inst(g.id)))
        }
    }

    /// The net a tag names.
    ///
    /// # Errors
    /// [`DbError::StaleId`] when the generation differs, [`DbError::OutOfRange`] when the
    /// row does not exist, [`DbError::Dead`] when it is a tombstone.
    #[cfg(test)]
    pub(crate) fn resolve_net(&self, g: GenId<NetId>) -> Result<NetId, DbError> {
        self.check_gen(g.generation)?;
        let t = &self.design.nets;
        if g.id.raw() >= t.len() {
            Err(DbError::OutOfRange(ObjRef::Net(g.id)))
        } else if t.is_alive(g.id) {
            Ok(g.id)
        } else {
            Err(DbError::Dead(ObjRef::Net(g.id)))
        }
    }

    /// The pin a tag names.
    ///
    /// # Errors
    /// [`DbError::StaleId`] when the generation differs, [`DbError::OutOfRange`] when the
    /// row does not exist, [`DbError::Dead`] when it is a tombstone.
    #[cfg(test)]
    pub(crate) fn resolve_pin(&self, g: GenId<PinId>) -> Result<PinId, DbError> {
        self.check_gen(g.generation)?;
        let t = &self.design.pins;
        if g.id.raw() >= t.len() {
            Err(DbError::OutOfRange(ObjRef::Pin(g.id)))
        } else if t.is_alive(g.id) {
            Ok(g.id)
        } else {
            Err(DbError::Dead(ObjRef::Pin(g.id)))
        }
    }
}

#[cfg(test)]
mod tests {
    use craft_core::id::InstId;

    use crate::db::Db;
    use crate::error::DbError;
    use crate::tables::MasterRef;

    #[test]
    fn resolve_dead_is_error() {
        let mut db = Db::new();
        let mut t = db.begin();
        let top = t.add_module("top");
        let a = t
            .add_inst(crate::ROOT_SCOPE, "a", top, MasterRef::Module(top))
            .unwrap();
        let b = t
            .add_inst(crate::ROOT_SCOPE, "b", top, MasterRef::Module(top))
            .unwrap();
        let _ = t.commit("setup");
        let tag = db.snapshot().tag(b);
        let mut t = db.begin();
        t.delete_inst(b).unwrap();
        let _ = t.commit("delete");
        let snap = db.snapshot();
        assert!(matches!(snap.resolve_inst(tag), Err(DbError::Dead(_))));
        assert_eq!(snap.resolve_inst(snap.tag(a)), Ok(a));
        let far = snap.tag(InstId::new(99));
        assert!(matches!(
            snap.resolve_inst(far),
            Err(DbError::OutOfRange(_))
        ));
    }
}
