//! The pass `uniquify` of `synthesize`: gives every module exactly one instance.
//!
//! [`Uniquify`] is the pass of the runner on a [`NetlistSubject`]: it copies each module that is
//! instantiated more than once in one transaction, checks that the power intent record follows
//! the copies (`check_change`) and commits with the label `uniquify`. A design where every
//! module has one instance is not touched: the pass returns before it opens a transaction, so
//! the epoch stays.
//!
//! A copy is an ordinary module with one instance. Later steps may change it for its own
//! context, so copies of one block may differ after this pass.
//!
//! Check ([`UniquifyRefinement`], kind `Structural`, under `run.self_check`): every module of the
//! input has the same structure in the result (ports, instances by name, masters with a copy read
//! as its origin, connections: [`same_structure_between`]), every module the pass made has a copy
//! link to a module of the input and the structure of that module, the tree of module instances
//! under the top is the one of the input (the same path of instance names with the same module,
//! a copy read as its origin), and no module under the top has more than one instance in the
//! result. It reads the two designs once, linear in their rows.
//!
//! Power intent: the pass keeps it. The hook of the record follows the copies, and the pass
//! refuses (before it commits) a change that would lose names.
//!
//! Cost: the copies are one serial transaction in proportion to the rows copied. The test whether
//! there is work is one pass over the instances.
//!
//! Faults ([`UniquifyFault`], test only): each breaks the result so that one rule of the check
//! must refuse it.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use craft_api::diag::Diagnostic;
use craft_api::fact::Fact;
use craft_core::hier_name::{self, HierPath};
use craft_core::id::{InstId, ModuleId};
use craft_core::names::NameLookup;
use craft_db::{Design, HierRecord, MasterRef};
use craft_kernel::Env;
use craft_pass::{Check, CheckKind, IrKind, Mismatch, Pass, PassMeta};

use crate::map::{ModIndex, Side, copy_origins, same_structure_between};
use crate::netlist::NetlistSubject;

/// A test-only fault of [`Uniquify`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UniquifyFault {
    /// The copy links are not recorded.
    CopyNotLinked,
    /// The last copy loses the connection of one pin.
    CopyDiffers,
    /// An instance of the last copy points back at the module it was copied from.
    InstanceNotCopied,
    /// The last module instance of the design is deleted.
    InstanceDropped,
}

impl UniquifyFault {
    /// Every fault, in a fixed order.
    pub const ALL: [UniquifyFault; 4] = [
        UniquifyFault::CopyNotLinked,
        UniquifyFault::CopyDiffers,
        UniquifyFault::InstanceNotCopied,
        UniquifyFault::InstanceDropped,
    ];

    /// The name of the fault as the `MUTATE:` line of a case writes it after `uniquify.`.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            UniquifyFault::CopyNotLinked => "copy_not_linked",
            UniquifyFault::CopyDiffers => "copy_differs",
            UniquifyFault::InstanceNotCopied => "instance_not_copied",
            UniquifyFault::InstanceDropped => "instance_dropped",
        }
    }

    /// The fault called `name`.
    #[must_use]
    pub fn parse(name: &str) -> Option<UniquifyFault> {
        UniquifyFault::ALL.into_iter().find(|f| f.name() == name)
    }
}

/// The modules under the top that more than one instance has, ascending: the instances are
/// counted in the modules reached from the top, as [`craft_db::uniquify_avoiding`] copies them, so a
/// module that the top does not reach (a helper nothing uses) counts nothing. A design with no
/// top counts every live module. One pass over the instances and one walk over the modules,
/// tables sized by the modules.
#[must_use]
pub fn shared_modules(d: &Design) -> Vec<ModuleId> {
    let n = d.modules.len();
    let mut children: Vec<Vec<ModuleId>> = vec![Vec::new(); n as usize];
    for i in 0..d.insts.len() {
        if !*d.insts.alive.get(i) {
            continue;
        }
        let MasterRef::Module(c) = *d.insts.master.get(i) else {
            continue;
        };
        let parent = *d.insts.parent.get(i);
        if parent.raw() < n && c.raw() < n && *d.modules.alive.get(parent.raw()) {
            children[parent.index()].push(c);
        }
    }
    let mut reached = vec![d.top.is_none(); n as usize];
    if let Some(top) = d.top
        && top.raw() < n
    {
        reached[top.index()] = true;
        let mut stack = vec![top];
        while let Some(m) = stack.pop() {
            for &c in &children[m.index()] {
                if !reached[c.index()] {
                    reached[c.index()] = true;
                    stack.push(c);
                }
            }
        }
    }
    let mut seen = vec![0u8; n as usize];
    for (m, kids) in children.iter().enumerate() {
        if !reached[m] {
            continue;
        }
        for c in kids {
            let slot = &mut seen[c.index()];
            *slot = slot.saturating_add(1);
        }
    }
    (0..n)
        .filter(|&m| seen[m as usize] > 1 && *d.modules.alive.get(m))
        .map(ModuleId::new)
        .collect()
}

/// Whether the design has a module with more than one instance, so that the pass has work.
#[must_use]
pub fn needs_copies(d: &Design) -> bool {
    !shared_modules(d).is_empty()
}

/// Why a design cannot be timed or edited as units of blocks ([`block_units`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UnitRefusal {
    /// A module that several instances share is the definition of no block.
    SharedNotBlock {
        /// The name of the module.
        module: String,
    },
    /// A block lies in another block.
    Nested {
        /// The inner block.
        inner: String,
        /// The outer block.
        outer: String,
    },
}

/// The definitions of the blocks of the design as units, ascending, when every module that
/// several instances share is the definition of a block and no block lies in another block.
/// One pass over the instances and one walk below each block.
///
/// # Errors
/// [`UnitRefusal`] for a shared module that is no block, or a block in a block.
pub fn block_units(d: &Design) -> Result<Vec<ModuleId>, UnitRefusal> {
    // A copy of a block (`uniquify`) or a variant of it is a block too (`HierRecord::is_block`
    // resolves it to its definition): the top timer cuts it, so it is a unit of its own.
    let rec = d.ext::<craft_db::HierRecord>(&craft_db::HIER);
    let name_of = |m: ModuleId| d.name(*d.modules.name.get(m.raw())).to_owned();
    let defs: Vec<ModuleId> = (0..d.modules.len())
        .filter(|&m| *d.modules.alive.get(m))
        .map(ModuleId::new)
        .filter(|&m| rec.is_some_and(|r| r.is_block(&name_of(m))))
        .collect();
    for m in shared_modules(d) {
        if !defs.contains(&m) {
            return Err(UnitRefusal::SharedNotBlock { module: name_of(m) });
        }
    }
    let mut children: BTreeMap<ModuleId, Vec<ModuleId>> = BTreeMap::new();
    for i in 0..d.insts.len() {
        if let (true, MasterRef::Module(c)) = (*d.insts.alive.get(i), *d.insts.master.get(i)) {
            children.entry(*d.insts.parent.get(i)).or_default().push(c);
        }
    }
    for &b in &defs {
        let mut todo = vec![b];
        let mut seen = BTreeSet::new();
        while let Some(m) = todo.pop() {
            for &c in children.get(&m).into_iter().flatten() {
                if seen.insert(c) {
                    if defs.contains(&c) {
                        return Err(UnitRefusal::Nested {
                            inner: name_of(c),
                            outer: name_of(b),
                        });
                    }
                    todo.push(c);
                }
            }
        }
    }
    Ok(defs)
}

/// The copies of the modules that are instantiated more than once, as a pass of the runner.
#[derive(Debug, Default)]
pub struct Uniquify {
    /// The number of module copies the last run made.
    pub copies: u32,
    /// A fault for the tests of the pass; `None` in every flow.
    pub fault: Option<UniquifyFault>,
}

impl Uniquify {
    /// The description of the pass. Its check is [`UniquifyRefinement`].
    pub const META: PassMeta = PassMeta::new(
        "uniquify",
        "Give every module exactly one instance",
        IrKind::Netlist,
    )
    .with_parts(&[Fact::Netlist], &[Fact::Netlist])
    .with_knobs(&["synth.self_check_patterns", "run.self_check"])
    .with_codes(&[
        "DB0013", "PWI0004", "PWI0005", "PWI0006", "PWI0007", "PWI0008", "PWI0009", "PWI0013",
    ])
    .with_facts(
        &[Fact::Netlist],
        &[],
        &[
            Fact::Placed,
            Fact::Legal,
            Fact::Parasitics,
            Fact::GlobalRouted,
        ],
    )
    .with_check(CheckKind::Structural);
}

impl Pass<NetlistSubject> for Uniquify {
    type Evidence = ();

    fn meta(&self) -> PassMeta {
        Self::META
    }

    fn run(&mut self, subject: &mut NetlistSubject, env: &mut Env) -> Result<(), Diagnostic> {
        self.copies = 0;
        // Nothing to copy: no transaction, the epoch stays. The stage `uniquify` tests this before
        // it runs the pass at all; this pass is also run by the pass host, which has no stage.
        if !needs_copies(&subject.design()) {
            return Ok(());
        }
        let before = subject.db().snapshot();
        let mut t = subject.db_mut().begin();
        // A copy never takes the name of a module of the Word IR, of its frozen copy (the golden
        // side, which the sign-off pairs with the netlist by name; this pass only reads the
        // names) or of the Bit IR.
        let design = &before.design;
        let mut other: BTreeSet<String> = BTreeSet::new();
        for ext in [&craft_word::WORD, &craft_word::WORD_GOLDEN] {
            if let Some(ir) = design.ext::<craft_word::WordIr>(ext) {
                other.extend(
                    ir.modules()
                        .into_iter()
                        .map(|m| ir.module_name(m).to_owned()),
                );
            }
        }
        if let Some(bit) = design.ext::<craft_bit::BitIr>(&craft_bit::BIT) {
            other.extend(
                bit.modules()
                    .into_iter()
                    .map(|m| bit.module_name(m).to_owned()),
            );
        }
        let copies = craft_db::uniquify_avoiding(&mut t, &|n| other.contains(n))
            .map_err(Diagnostic::from)?;
        if let Some(f) = self.fault {
            apply_fault(&mut t, f, design.modules.len());
        }
        if copies > 0 {
            sc_power_intent::check_change(&before.design, t.design())?;
            for n in t.commit("uniquify").notes {
                env.emit(n);
            }
        }
        self.copies = copies;
        Ok(())
    }
}

/// Breaks the result of the pass as `fault` says (a test design has no block, so no guard
/// refuses the edit). `first` is the number of modules before.
fn apply_fault(t: &mut craft_db::Txn, fault: UniquifyFault, first: u32) {
    let d = t.design().clone();
    let last_copy = (first..d.modules.len())
        .rev()
        .find(|&m| *d.modules.alive.get(m))
        .map(ModuleId::new);
    match fault {
        UniquifyFault::CopyNotLinked => {
            // The record as it was before the copies: it has no link of theirs.
            let rec = HierRecord::default();
            let _ = t.set_extension(Arc::new(rec));
        }
        UniquifyFault::CopyDiffers => {
            let pin = last_copy.and_then(|c| {
                (0..d.insts.len())
                    .filter(|&i| *d.insts.alive.get(i) && *d.insts.parent.get(i) == c)
                    .find_map(|i| d.pins_of(InstId::new(i)).into_iter().next())
            });
            if let Some(p) = pin {
                let _ = t.connect(p, None);
            }
        }
        UniquifyFault::InstanceNotCopied => {
            if let Some(c) = last_copy
                && let Some(&o) = copy_origins(&d).get(&c.raw())
                && let Some(i) = (0..d.insts.len()).rev().find(|&i| {
                    *d.insts.alive.get(i) && *d.insts.master.get(i) == MasterRef::Module(c)
                })
            {
                let _ = t.set_master(InstId::new(i), MasterRef::Module(o));
            }
        }
        UniquifyFault::InstanceDropped => {
            if let Some(i) = (0..d.insts.len()).rev().find(|&i| {
                *d.insts.alive.get(i) && matches!(*d.insts.master.get(i), MasterRef::Module(_))
            }) {
                let _ = t.delete_inst(InstId::new(i));
            }
        }
    }
}

/// The check of the pass `uniquify`, see the module documentation.
#[derive(Debug, Default, Clone, Copy)]
pub struct UniquifyRefinement;

/// The module instances of `d` below the top: the path of instance names and the module, a copy
/// read as the module it was copied from. Sorted. The key is the path of the parent and the
/// instance: a name that is a path segment is joined to the path (`hier_name`) with an empty
/// second part, and a name that is no segment keeps the path of its parent with the name as the
/// second part and is not walked into, so both sides of the check pair it the same way.
fn instance_tree(d: &Design) -> Vec<((HierPath, String), String)> {
    let Some(top) = d.top else {
        return Vec::new();
    };
    let origins = copy_origins(d);
    let ix = ModIndex::new(d);
    let canon = |m: ModuleId| origins.get(&m.raw()).copied().unwrap_or(m);
    let name = |m: ModuleId| d.name(*d.modules.name.get(m.raw())).to_owned();
    let mut out = Vec::new();
    let mut stack = vec![(top, HierPath::root(), vec![top])];
    while let Some((m, path, above)) = stack.pop() {
        for &i in ix.insts(m) {
            let MasterRef::Module(c) = *d.insts.master.get(i.raw()) else {
                continue;
            };
            let inst = d.inst_name(i);
            let Ok(leaf) = hier_name::seg(&inst) else {
                out.push(((path.clone(), inst.into_owned()), name(canon(c))));
                continue;
            };
            let p = path.join(leaf);
            out.push(((p.clone(), String::new()), name(canon(c))));
            if !above.contains(&c) {
                let mut a = above.clone();
                a.push(c);
                stack.push((c, p, a));
            }
        }
    }
    out.sort();
    out
}

/// The first difference between the trees of module instances of `db` and `da`, if any.
fn tree_mismatch(db: &Design, da: &Design) -> Option<Mismatch> {
    let (tb, ta) = (instance_tree(db), instance_tree(da));
    if tb == ta {
        return None;
    }
    let before: BTreeMap<_, _> = tb.into_iter().collect();
    let after: BTreeMap<_, _> = ta.into_iter().collect();
    let (path, was, now) = before
        .iter()
        .find(|(p, m)| after.get(*p) != Some(*m))
        .map(|(p, m)| (p.clone(), m.clone(), after.get(p).cloned()))
        .or_else(|| {
            after
                .iter()
                .find(|(p, _)| !before.contains_key(*p))
                .map(|(p, m)| (p.clone(), String::new(), Some(m.clone())))
        })?;
    let (path, raw) = path;
    let unit = if raw.is_empty() {
        path.display()
    } else {
        format!("{} {raw}", path.display())
    };
    Some(Mismatch {
        unit,
        what: "instance tree".to_owned(),
        pattern: 0,
        before: was,
        after: now.unwrap_or_else(|| "no instance".to_owned()),
    })
}

impl Check<NetlistSubject> for UniquifyRefinement {
    type Evidence = ();

    fn check(
        &self,
        before: &NetlistSubject,
        after: &NetlistSubject,
        (): &(),
        _env: &Env,
        _patterns: u32,
    ) -> Result<Vec<Mismatch>, Diagnostic> {
        let (db, da) = (before.design(), after.design());
        let mut out = Vec::new();
        let miss = |unit: &str, what: &str, b: String, a: String| Mismatch {
            unit: unit.to_owned(),
            what: what.to_owned(),
            pattern: 0,
            before: b,
            after: a,
        };
        let (ob, oa) = (copy_origins(&db), copy_origins(&da));
        let (ixb, ixa) = (ModIndex::new(&db), ModIndex::new(&da));
        let live = |d: &Design| -> BTreeMap<String, ModuleId> {
            (0..d.modules.len())
                .filter(|&m| *d.modules.alive.get(m))
                .map(|m| (d.name(*d.modules.name.get(m)).to_owned(), ModuleId::new(m)))
                .collect()
        };
        let (had, has) = (live(&db), live(&da));
        // Every module of the input is in the result with the structure it had.
        for (name, &m) in &had {
            let Some(&n) = has.get(name) else {
                out.push(miss(
                    name,
                    "module",
                    "present".to_owned(),
                    "missing".to_owned(),
                ));
                continue;
            };
            let (sb, sa) = (
                Side {
                    design: &db,
                    index: &ixb,
                    origins: &ob,
                    module: m,
                },
                Side {
                    design: &da,
                    index: &ixa,
                    origins: &oa,
                    module: n,
                },
            );
            if let Err(why) = same_structure_between(&sb, &sa) {
                out.push(miss(name, "structure", "as in the input".to_owned(), why));
            }
        }
        // Every module the pass made is a copy of a module of the input.
        for (name, &copy) in has.iter().filter(|(n, _)| !had.contains_key(*n)) {
            let Some(&o) = oa.get(&copy.raw()) else {
                out.push(miss(
                    name,
                    "copy link",
                    "a link".to_owned(),
                    "none".to_owned(),
                ));
                continue;
            };
            let oname = da.name(*da.modules.name.get(o.raw()));
            if !had.contains_key(oname) {
                out.push(miss(
                    name,
                    "copy link",
                    "a module of the input".to_owned(),
                    oname.to_owned(),
                ));
                continue;
            }
            let side = |module| Side {
                design: &da,
                index: &ixa,
                origins: &oa,
                module,
            };
            if let Err(why) = same_structure_between(&side(copy), &side(o)) {
                out.push(miss(name, "structure", oname.to_owned(), why));
            }
        }
        for m in shared_modules(&da) {
            let name = da.name(*da.modules.name.get(m.raw()));
            out.push(miss(
                name,
                "instances",
                "one".to_owned(),
                "more than one".to_owned(),
            ));
        }
        out.extend(tree_mismatch(&db, &da));
        Ok(out)
    }

    /// The work of one pass over the rows of both designs: no pattern count.
    fn cost(
        &self,
        _before: &NetlistSubject,
        _after: &NetlistSubject,
        charged: u64,
        _patterns: u32,
        _env: &Env,
    ) -> Result<u64, Diagnostic> {
        Ok(charged)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::netlist::with_subject;
    use craft_db::Db;
    use craft_pass::run_pass;

    /// `top` with `uses` instances of `leaf` and `helper` with `helper_uses` of it; `top` is the
    /// top module, `helper` is reached by nothing.
    fn design(uses: usize, helper_uses: usize) -> Db {
        let mut db = Db::new();
        let mut t = db.begin();
        let leaf = t.add_module("leaf");
        let top = t.add_module("top");
        let helper = t.add_module("helper");
        for (parent, n, tag) in [(top, uses, "u"), (helper, helper_uses, "h")] {
            for k in 0..n {
                t.add_inst(
                    craft_db::ROOT_SCOPE,
                    &format!("{tag}{k}"),
                    parent,
                    MasterRef::Module(leaf),
                )
                .unwrap();
            }
        }
        t.set_top(Some(top)).unwrap();
        let _ = t.commit("design");
        db
    }

    #[test]
    fn a_module_that_only_an_unreachable_helper_shares_is_not_shared() {
        let db = design(1, 2);
        let d = db.snapshot().design;
        assert_eq!(shared_modules(&d), Vec::<ModuleId>::new());
        assert!(!needs_copies(&d));
        // The same helper does not hide a module that the top shares.
        let db = design(2, 2);
        assert_eq!(shared_modules(&db.snapshot().design).len(), 1);
    }

    #[test]
    fn a_correct_result_passes_with_an_unreachable_helper_that_uses_the_origin() {
        let mut db = design(2, 1);
        let mut env = crate::host::host_env("pass.netlist");
        let mut pass = Uniquify::default();
        with_subject(&mut db, |s| {
            run_pass(&mut env, &mut pass, s, &UniquifyRefinement)
        })
        .unwrap();
        assert_eq!(pass.copies, 1);
        // `leaf` has an instance in `top` and one in `helper`, and only the first counts.
        assert!(!needs_copies(&db.snapshot().design));
    }
}
