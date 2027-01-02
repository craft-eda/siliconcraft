//! The datapath regions of a text: names to indexes, use tracking and the plan a parse
//! verifies against before it changes the transaction.

use std::collections::BTreeMap;
use std::collections::btree_map::Entry;

use craft_api::diag::{Code, Diagnostic};
use craft_core::id::{DpRegionId, NameId};
use craft_db::{DpRegionTable, Txn};

use crate::cursor::RegionDecl;
use crate::span::{Span, error_at};

/// The `dp_region` lines of a text and which of them a line uses.
pub struct Regions<'a> {
    decls: &'a [RegionDecl],
    map: BTreeMap<u32, usize>,
    used: Vec<bool>,
}

impl<'a> Regions<'a> {
    /// Indexes the declarations by key. A key declared twice gives a diagnostic with `dup`
    /// in `diags`.
    #[must_use]
    pub fn declare(
        decls: &'a [RegionDecl],
        dup: &Code,
        file: &str,
        diags: &mut Vec<Diagnostic>,
    ) -> Regions<'a> {
        let mut map = BTreeMap::new();
        for (i, r) in decls.iter().enumerate() {
            match map.entry(r.key) {
                Entry::Occupied(_) => diags.push(error_at(
                    dup.clone(),
                    r.span,
                    file,
                    format!("region #{} is declared twice", r.key),
                )),
                Entry::Vacant(v) => {
                    v.insert(i);
                }
            }
        }
        Regions {
            decls,
            map,
            used: vec![false; decls.len()],
        }
    }

    /// The index of region `#k`, which is marked used. An undeclared region gives a
    /// diagnostic with `missing` in `diags`.
    pub fn use_key(
        &mut self,
        k: u32,
        span: Span,
        missing: &Code,
        file: &str,
        diags: &mut Vec<Diagnostic>,
    ) -> Option<usize> {
        if let Some(i) = self.map.get(&k) {
            self.used[*i] = true;
            Some(*i)
        } else {
            diags.push(error_at(
                missing.clone(),
                span,
                file,
                format!("region #{k} is not declared"),
            ));
            None
        }
    }

    /// A diagnostic with `unused` for each declared region that nothing called `user` uses.
    pub fn report_unused(
        &self,
        unused: &Code,
        user: &str,
        file: &str,
        diags: &mut Vec<Diagnostic>,
    ) {
        for (i, r) in self.decls.iter().enumerate() {
            if !self.used[i] && self.map.get(&r.key) == Some(&i) {
                diags.push(error_at(
                    unused.clone(),
                    r.span,
                    file,
                    format!("region #{} is declared and no {user} uses it", r.key),
                ));
            }
        }
    }
}

/// The region table with one row appended for each declaration, and the IDs that the rows
/// will have. A verifier reads only the length and the liveness of a row, so the rows
/// carry no real name. The transaction stays as it was.
#[must_use]
pub fn plan(txn: &Txn<'_>, decls: &[RegionDecl]) -> (DpRegionTable, Vec<DpRegionId>) {
    plan_in(&txn.design().dp_regions, decls)
}

/// [`plan`] over a region table instead of a transaction.
#[must_use]
pub fn plan_in(current: &DpRegionTable, decls: &[RegionDecl]) -> (DpRegionTable, Vec<DpRegionId>) {
    let mut table = current.clone();
    let first = table.len();
    for _ in decls {
        table.name.push(NameId::new(0));
        table.alive.push(true);
    }
    let planned = (0..decls.len())
        .map(|i| DpRegionId::new(first.saturating_add(u32::try_from(i).unwrap_or(0))))
        .collect();
    (table, planned)
}

/// Creates the regions in `txn` and returns their IDs in declaration order.
pub fn create(txn: &mut Txn<'_>, decls: &[RegionDecl]) -> Vec<DpRegionId> {
    decls.iter().map(|r| txn.add_dp_region(&r.name)).collect()
}
