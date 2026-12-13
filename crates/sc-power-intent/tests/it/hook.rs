//! The transaction hook: the names of the record through the `uniquify` stage of `synthesize` and
//! `design.flatten`.

use std::sync::Arc;

use sc_api::diag::Severity;
use sc_core::hier_name::{Form, HierPath};
use sc_core::id::InstId;
use sc_core::names::NameLookup;
use sc_db::Db;
use sc_power_intent::{DesignViewOf, FolderFiles, PowerIntent, read_upf};
use sc_upf::intent::AttrTarget;
use sc_upf::{DesignView, Intent, ObjectKind, ReadOpts};

use crate::common::{upf, world};

const TEXT: &str = r#"
upf_version 3.1
create_power_domain PD_T -elements {.} -exclude_elements {m0 b0}
create_power_domain PD_M -elements {m0/l0 m0/l1}
create_power_domain PD_B -elements {b0/g}
set n [find_objects m0 -pattern a -object_type net]
if {[llength $n] != 1} { error "the net m0/a is not found" }
set k [find_objects b0 -pattern g -object_type inst]
if {[llength $k] != 1} { error "the cell b0/g is not found" }
set_design_attributes -elements {m0/l0/c0} -attribute {tag 1}
set_design_attributes -models leaf_m -attribute {X 1}
set_port_attributes -model leaf_m -ports {i} -attribute {Y 2}
"#;

fn p(text: &str) -> HierPath {
    HierPath::parse(Form::Flat, text).unwrap()
}

/// The world with the record of [`TEXT`] set.
fn with_record() -> (Db, tempfile::TempDir, String) {
    let mut db = world();
    let (dir, f) = upf(TEXT);
    let (rec, _) = read_upf(&db.snapshot().design, std::slice::from_ref(&f)).unwrap();
    let mut t = db.begin();
    t.set_extension(Arc::new(rec)).unwrap();
    let _ = t.commit("io.read_upf");
    (db, dir, f)
}

fn record(db: &Db) -> Intent {
    PowerIntent::of(&db.snapshot().design)
        .unwrap()
        .intent
        .clone()
}

/// The intent of `file` against the design as it is now, without the record check of
/// `read_upf`.
fn reread(db: &Db, file: &str) -> Intent {
    let snap = db.snapshot();
    let libs = snap.design.libs.clone().unwrap();
    let view: Arc<dyn DesignView> = Arc::new(DesignViewOf::new(&snap.design, &libs).unwrap());
    let (model, _) = sc_upf::read(
        &[file.into()],
        Box::<FolderFiles>::default(),
        view.clone(),
        &ReadOpts::default(),
    )
    .unwrap_or_else(|e| panic!("{e:#?}"));
    sc_upf::resolve(&model, view.as_ref(), 0).unwrap().0
}

#[test]
fn domain_elements_resolve_after_uniquify() {
    let (mut db, _dir, f) = with_record();
    let before = record(&db);
    let mut t = db.begin();
    assert_eq!(sc_db::uniquify(&mut t).unwrap(), 1);
    let notes = t.commit("uniquify").notes;
    // One note: the model attributes went to the copy. No name was lost.
    assert_eq!(notes.len(), 1, "{notes:#?}");
    assert_eq!(notes[0].code().as_str(), "PWI0007");
    assert_eq!(notes[0].severity(), Severity::Note);
    assert_eq!(
        notes[0].message,
        "2 model attributes and power model targets were given to the 1 copies that uniquify made"
    );
    let after = record(&db);
    // The elements are the same names, and they resolve on the uniquified design.
    assert_eq!(after.domains, before.domains);
    let fresh = reread(&db, &f);
    assert_eq!(after.domains, fresh.domains);
    assert_eq!(
        after
            .design_attrs
            .iter()
            .filter(|a| a.name == "tag")
            .count(),
        1
    );
    // The model attribute is on the module and on its copy.
    let x: Vec<&AttrTarget> = after
        .design_attrs
        .iter()
        .filter(|a| a.name == "X")
        .map(|a| &a.target)
        .collect();
    assert_eq!(
        x,
        [
            &AttrTarget::Model("leaf_m".into()),
            &AttrTarget::Model("leaf_m_1".into())
        ]
    );
    let y: Vec<&AttrTarget> = after
        .port_attrs
        .iter()
        .filter(|a| a.name == "Y")
        .map(|a| &a.target)
        .collect();
    assert_eq!(
        y,
        [
            &AttrTarget::Model("leaf_m".into()),
            &AttrTarget::Model("leaf_m_1".into())
        ]
    );
}

#[test]
#[allow(clippy::many_single_char_names, reason = "short names of one fixture")]
fn domain_elements_resolve_after_flatten() {
    let (mut db, _dir, f) = with_record();
    let before = record(&db);
    let mut t = db.begin();
    // `blk` stays a cell of the flat view: the instance below a kept instance.
    sc_db::set_block(&mut t, "blk").unwrap();
    let flat = sc_db::flatten(&mut t).unwrap();
    assert!(flat.scopes >= 3, "{flat:?}");
    assert_eq!(flat.kept, 1);
    let notes = t.commit("design.flatten").notes;
    assert!(
        notes.iter().all(|n| n.severity() != Severity::Error),
        "{notes:#?}"
    );
    let snap = db.snapshot();
    let d = &snap.design;
    // The design is flat now: no module net `a` or `m0/a` is left in the top module, and the
    // instances are named by path.
    let names: Vec<&str> = (0..d.nets.len())
        .filter(|&n| d.nets.is_alive(sc_core::id::NetId::new(n)))
        .map(|n| d.name(*d.nets.name.get(n)))
        .collect();
    assert!(!names.contains(&"m0/a"), "{names:?}");
    assert!(
        (0..d.insts.len())
            .filter(|&i| d.insts.is_alive(InstId::new(i)))
            .any(|i| d.name(*d.insts.name.get(i)) == "m0/l0/c0")
    );
    // The record is unchanged and every name of it resolves the same way: the intent of the
    // same file on the flat design is the record.
    assert_eq!(record(&db), before);
    assert_eq!(reread(&db, &f), before);
    // The net `m0/a`, joined with the top net `clk`, is still a net of the scope m0, and the
    // cell below the kept instance is an instance of its scope.
    let libs = d.libs.clone().unwrap();
    let v = DesignViewOf::new(d, &libs).unwrap();
    let m0 = v.scope(&p("m0")).unwrap();
    let nets: Vec<&str> = v
        .objects(m0, ObjectKind::Net)
        .iter()
        .map(AsRef::as_ref)
        .collect();
    assert_eq!(nets, ["a", "w", "y"]);
    let b0 = v.scope(&p("b0")).unwrap();
    assert_eq!(v.module_of(b0), "blk");
    let g: Vec<&str> = v
        .objects(b0, ObjectKind::Instance)
        .iter()
        .map(AsRef::as_ref)
        .collect();
    assert_eq!(g, ["g"]);
    let c0 = v.scope(&p("m0/l0")).unwrap();
    let cells: Vec<&str> = v
        .objects(c0, ObjectKind::Instance)
        .iter()
        .map(AsRef::as_ref)
        .collect();
    assert_eq!(cells, ["c0", "c1"]);
    assert_eq!(v.scope_count(), 5);
}

#[test]
fn a_name_flatten_cannot_follow_is_an_error() {
    let (mut db, _dir, _f) = with_record();
    let before = record(&db);
    let mut t = db.begin();
    // The cell `c0` of the module `leaf_m`, named by the record as `m0/l0/c0`, is deleted in
    // the transaction that flattens.
    let d = t.design();
    let c0 = (0..d.insts.len())
        .map(InstId::new)
        .find(|&i| d.insts.is_alive(i) && d.name(*d.insts.name.get(i.raw())) == "c0")
        .unwrap();
    t.delete_inst(c0).unwrap();
    sc_db::flatten(&mut t).unwrap();
    let notes = t.commit("design.flatten").notes;
    assert_eq!(notes.len(), 1, "{notes:#?}");
    assert_eq!(notes[0].code().as_str(), "PWI0004");
    assert_eq!(notes[0].severity(), Severity::Error);
    assert_eq!(
        notes[0].message,
        "the power intent names `/m0/l0/c0`, which is not in the design any more"
    );
    // The name is kept: nothing is dropped.
    assert_eq!(record(&db), before);
}

#[test]
fn a_scope_that_is_gone_names_the_scope() {
    let (mut db, _dir, _f) = with_record();
    let mut t = db.begin();
    // The instance `l0` of `mid` is deleted: the scope `m0/l0` is gone after the flatten.
    let d = t.design();
    let l0 = (0..d.insts.len())
        .map(InstId::new)
        .find(|&i| d.insts.is_alive(i) && d.name(*d.insts.name.get(i.raw())) == "l0")
        .unwrap();
    t.delete_inst(l0).unwrap();
    sc_db::flatten(&mut t).unwrap();
    let notes = t.commit("design.flatten").notes;
    let msgs: Vec<&str> = notes.iter().map(|n| n.message.as_str()).collect();
    assert!(
        msgs.contains(
            &"the power intent names `/m0/l0/c0`, and its scope `/m0/l0` is not in the design any more"
        ),
        "{msgs:#?}"
    );
    assert!(notes.iter().all(|n| n.code().as_str() == "PWI0004"));
}

#[test]
fn a_commit_that_leaves_the_hierarchy_alone_does_nothing() {
    let (mut db, _dir, _f) = with_record();
    let before = record(&db);
    let mut t = db.begin();
    t.add_module("spare");
    let notes = t.commit("other").notes;
    assert_eq!(notes, [] as [sc_api::diag::Diagnostic; 0]);
    assert_eq!(record(&db), before);
}

/// The id of the instance `name` (the first live one).
fn inst_named(t: &sc_db::Txn<'_>, name: &str) -> InstId {
    let d = t.design();
    (0..d.insts.len())
        .map(InstId::new)
        .find(|&i| d.insts.is_alive(i) && d.name(*d.insts.name.get(i.raw())) == name)
        .unwrap()
}

/// A world whose record names a pin of the cell `m0/l0/c0`.
fn with_pin_record() -> Db {
    let mut db = world();
    let (_dir, f) = upf(
        "upf_version 3.1\ncreate_power_domain PD_T -elements {.}\ncreate_supply_net VDD\nconnect_supply_net VDD -ports {m0/l0/c0/VPWR}\n",
    );
    let (rec, _) = read_upf(&db.snapshot().design, &[f]).unwrap();
    let mut t = db.begin();
    t.set_extension(Arc::new(rec)).unwrap();
    let _ = t.commit("io.read_upf");
    db
}

#[test]
fn a_pin_path_lost_through_flatten_is_named() {
    let mut db = with_pin_record();
    let mut t = db.begin();
    let c0 = inst_named(&t, "c0");
    t.delete_inst(c0).unwrap();
    sc_db::flatten(&mut t).unwrap();
    let notes = t.commit("design.flatten").notes;
    let msgs: Vec<&str> = notes.iter().map(|n| n.message.as_str()).collect();
    assert_eq!(
        msgs,
        ["the power intent names `/m0/l0/c0/VPWR`, which is not in the design any more"]
    );
    assert_eq!(notes[0].code().as_str(), "PWI0004");
}

#[test]
fn a_pin_path_survives_flatten() {
    let mut db = with_pin_record();
    let mut t = db.begin();
    sc_db::flatten(&mut t).unwrap();
    assert_eq!(
        t.commit("design.flatten").notes,
        [] as [sc_api::diag::Diagnostic; 0]
    );
}

#[test]
fn the_check_before_flatten_refuses_a_lost_name() {
    let (mut db, _dir, _f) = with_record();
    let before = db.snapshot();
    let mut t = db.begin();
    let c0 = inst_named(&t, "c0");
    t.delete_inst(c0).unwrap();
    sc_db::flatten(&mut t).unwrap();
    let e = sc_power_intent::check_change(&before.design, t.design()).unwrap_err();
    assert_eq!(e.code().as_str(), "PWI0013");
    assert_eq!(e.severity(), Severity::Error);
    assert_eq!(
        e.message,
        "1 names of the power intent would not resolve after this step: the power intent names `/m0/l0/c0`, which is not in the design any more"
    );
}

#[test]
fn the_check_lists_the_first_names_and_the_count() {
    let (mut db, _dir, _f) = with_record();
    let before = db.snapshot();
    let mut t = db.begin();
    let l0 = inst_named(&t, "l0");
    t.delete_inst(l0).unwrap();
    sc_db::flatten(&mut t).unwrap();
    let e = sc_power_intent::check_change(&before.design, t.design()).unwrap_err();
    assert_eq!(e.code().as_str(), "PWI0013");
    assert!(
        e.message.starts_with("2 names of the power intent"),
        "{}",
        e.message
    );
}

#[test]
fn the_check_before_a_change_that_loses_nothing_passes() {
    let (mut db, _dir, _f) = with_record();
    let before = db.snapshot();
    let mut t = db.begin();
    sc_db::uniquify(&mut t).unwrap();
    sc_power_intent::check_change(&before.design, t.design()).unwrap();
    let mut t = db.begin();
    sc_db::flatten(&mut t).unwrap();
    sc_power_intent::check_change(&before.design, t.design()).unwrap();
    // A design without a record is not checked.
    let mut plain = world();
    let before = plain.snapshot();
    let mut t = plain.begin();
    let c0 = inst_named(&t, "c0");
    t.delete_inst(c0).unwrap();
    sc_db::flatten(&mut t).unwrap();
    sc_power_intent::check_change(&before.design, t.design()).unwrap();
}

/// The record of the scopes of an inlined body: the instances of `rec` and no port, pin, net or
/// bus, as the stage `map` writes it for a body with a scope tree.
fn scopes_only(rec: &sc_db::HierRecord) -> sc_db::HierRecord {
    let mut b = sc_db::hierarchy::TreeBuilder::default();
    for h in rec.scopes() {
        let (path, name) = (b.pool.id(rec.str(h.path)), b.pool.id(rec.str(h.name)));
        let (module, def) = (b.pool.id(rec.str(h.module)), b.pool.id(rec.str(h.def)));
        b.insts.push(sc_db::hierarchy::HInst {
            path,
            name,
            parent: h.parent,
            module,
            def,
            before_cells: h.before_cells,
            seq: h.seq,
            state: h.state,
        });
    }
    rec.with_tree(b.finish())
}

/// A design that flat synthesis made: its record lists the scopes and nothing else. Every name
/// of the power intent that the view reached through the full record is reached through the
/// scopes (the cells keep their flat names `m0/l0/c0`, a scope has its cells and its module),
/// so the change of the record gives no `PWI0004`; a scope that the new record lacks is
/// `PWI0006`.
#[test]
fn a_record_of_scopes_only_keeps_the_names_under_a_scope() {
    let (mut db, _dir, _f) = with_record();
    let mut t = db.begin();
    sc_db::flatten(&mut t).unwrap();
    let _ = t.commit("design.flatten");
    let full = db
        .snapshot()
        .design
        .ext::<sc_db::HierRecord>(&sc_db::HIER)
        .unwrap()
        .clone();
    assert_ne!(full.nets().len(), 0);
    let mut t = db.begin();
    t.set_extension(Arc::new(scopes_only(&full))).unwrap();
    let notes = t.commit("map").notes;
    assert_eq!(notes, [] as [sc_api::diag::Diagnostic; 0]);
    let snap = db.snapshot();
    let d = &snap.design;
    let libs = d.libs.clone().unwrap();
    let v = DesignViewOf::new(d, &libs).unwrap();
    let l0 = v.scope(&p("m0/l0")).unwrap();
    let cells: Vec<&str> = v
        .objects(l0, ObjectKind::Instance)
        .iter()
        .map(AsRef::as_ref)
        .collect();
    assert_eq!(cells, ["c0", "c1"]);
    assert_eq!(v.module_of(l0), "leaf_m");
    // The scope `m0/l0` left out of the record: its cells are named by the scope `m0` then,
    // and the view fails.
    let mut b = sc_db::hierarchy::TreeBuilder::default();
    for h in full.scopes().iter().filter(|h| full.str(h.path) != "m0/l0") {
        let (path, name) = (b.pool.id(full.str(h.path)), b.pool.id(full.str(h.name)));
        let (module, def) = (b.pool.id(full.str(h.module)), b.pool.id(full.str(h.def)));
        let parent = if h.parent == u32::MAX { h.parent } else { 0 };
        b.insts.push(sc_db::hierarchy::HInst {
            path,
            name,
            parent,
            module,
            def,
            before_cells: 0,
            seq: 0,
            state: sc_db::hierarchy::ScopeState::Kept,
        });
    }
    let mut t = db.begin();
    t.set_extension(Arc::new(full.with_tree(b.finish())))
        .unwrap();
    let notes = t.commit("map").notes;
    // The cells `m0/l0/c0` name a scope the record lacks: the view cannot be made, and the
    // commit says so (`PWI0006`), it does not pass the names silently.
    assert_eq!(notes.len(), 1, "{notes:#?}");
    assert_eq!(notes[0].code().as_str(), "PWI0006");
    assert_eq!(notes[0].severity(), Severity::Error);
}
