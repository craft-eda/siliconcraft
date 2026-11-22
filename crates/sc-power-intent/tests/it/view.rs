//! `DesignViewOf`: scopes, sorted objects, supply pins and library attributes, and the same
//! `find_objects` answers as a view written out by hand.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use sc_core::hier_name::{Form, HierPath};
use sc_db::PortDir;
use sc_power_intent::DesignViewOf;
use sc_upf::model::Direction;
use sc_upf::{
    DesignView, FileError, Files, LibAttr, Name, ObjectKind, ReadOpts, ScopeId, SupplyPin,
};

use crate::common::{cell, libset, module, sub, world};

fn p(text: &str) -> HierPath {
    HierPath::parse(Form::Flat, text).unwrap()
}

fn names(v: &[Name]) -> Vec<&str> {
    v.iter().map(AsRef::as_ref).collect()
}

fn view() -> DesignViewOf {
    let db = world();
    let snap = db.snapshot();
    let libs = snap.design.libs.clone().unwrap();
    DesignViewOf::new(&snap.design, &libs).unwrap()
}

#[test]
fn the_view_has_scopes_and_sorted_objects() {
    let v = view();
    assert_eq!(v.top_module(), "top");
    // top, m0, m0/l0, m0/l1, b0: the leaf cells are no scopes.
    assert_eq!(v.scope_count(), 5);
    let top = v.scope(&HierPath::root()).unwrap();
    assert_eq!(v.module_of(top), "top");
    assert_eq!(
        names(v.objects(top, ObjectKind::Instance)),
        ["b0", "m0", "mac", "x"]
    );
    assert_eq!(
        names(v.instance_modules(top)),
        ["blk", "mid", "macro1", "nand2"]
    );
    assert_eq!(names(v.objects(top, ObjectKind::Port)), ["clk", "q"]);
    assert_eq!(
        v.port_directions(top),
        [Some(Direction::In), Some(Direction::Out)]
    );
    assert_eq!(
        names(v.objects(top, ObjectKind::Net)),
        ["clk", "q", "t", "u", "v"]
    );
    assert_eq!(v.objects(top, ObjectKind::Process), []);
    let kids: Vec<&str> = v.children(top).iter().map(|c| v.scope_name(*c)).collect();
    assert_eq!(kids, ["b0", "m0"]);
    let l1 = v.scope(&p("m0/l1")).unwrap();
    assert_eq!(v.module_of(l1), "leaf_m");
    assert_eq!(names(v.objects(l1, ObjectKind::Instance)), ["c0", "c1"]);
    assert_eq!(names(v.objects(l1, ObjectKind::Net)), ["i", "n", "o"]);
    // A leaf cell is no scope, and neither is a name that is not there.
    assert!(v.scope(&p("x")).is_none());
    assert!(v.scope(&p("m0/zz")).is_none());
}

#[test]
fn the_view_gives_supply_pins_and_library_attributes() {
    let v = view();
    let nand: Name = "nand2".into();
    let pins: Vec<(&str, &str)> = v
        .supply_pins(&nand)
        .iter()
        .map(|s| (s.name.as_ref(), s.pg_type.as_ref()))
        .collect();
    assert_eq!(
        pins,
        [("VGND", "primary_ground"), ("VPWR", "primary_power")]
    );
    let attrs: Vec<(Option<&str>, &str, &str)> = v
        .cell_attributes(&nand)
        .iter()
        .map(|a| (a.port.as_deref(), a.name.as_str(), a.value.as_str()))
        .collect();
    assert_eq!(
        attrs,
        [
            (Some("Y"), "UPF_related_ground_port", "VGND"),
            (Some("Y"), "UPF_related_power_port", "VPWR"),
        ]
    );
    let mac: Name = "macro1".into();
    let attrs: Vec<(Option<&str>, &str, &str)> = v
        .cell_attributes(&mac)
        .iter()
        .map(|a| (a.port.as_deref(), a.name.as_str(), a.value.as_str()))
        .collect();
    assert_eq!(attrs[0], (None, "UPF_is_hard_macro", "TRUE"));
    // A module has no supply pins, and no attributes of the library.
    let module: Name = "mid".into();
    assert_eq!(v.supply_pins(&module), []);
    assert_eq!(v.cell_attributes(&module), []);
}

/// The same design as [`world`], written out for `sc-upf` like its own tests do.
struct Stub {
    scopes: Vec<StubScope>,
    pins: BTreeMap<Name, Vec<SupplyPin>>,
    attrs: BTreeMap<Name, Vec<LibAttr>>,
}

struct StubScope {
    path: HierPath,
    name: String,
    module: String,
    instances: Vec<Name>,
    modules: Vec<Name>,
    ports: Vec<Name>,
    dirs: Vec<Option<Direction>>,
    nets: Vec<Name>,
    children: Vec<ScopeId>,
}

fn scope(
    path: &str,
    module: &str,
    inst: &[(&str, &str)],
    ports: &[(&str, Direction)],
    nets: &[&str],
    kids: &[u32],
) -> StubScope {
    let path = p(path);
    StubScope {
        name: path
            .split_leaf()
            .map_or(String::new(), |(_, l)| l.to_owned()),
        path,
        module: module.to_owned(),
        instances: inst.iter().map(|i| i.0.into()).collect(),
        modules: inst.iter().map(|i| i.1.into()).collect(),
        ports: ports.iter().map(|i| i.0.into()).collect(),
        dirs: ports.iter().map(|i| Some(i.1)).collect(),
        nets: nets.iter().map(|n| (*n).into()).collect(),
        children: kids.iter().map(|k| ScopeId(*k)).collect(),
    }
}

fn stub(from: &DesignViewOf) -> Stub {
    use Direction::{In, Out};
    let leaf = |path: &str| {
        scope(
            path,
            "leaf_m",
            &[("c0", "nand2"), ("c1", "nand2")],
            &[("i", In), ("o", Out)],
            &["i", "n", "o"],
            &[],
        )
    };
    let nand: Name = "nand2".into();
    let mac: Name = "macro1".into();
    let mut pins = BTreeMap::new();
    let mut attrs = BTreeMap::new();
    for c in [&nand, &mac] {
        pins.insert(c.clone(), from.supply_pins(c).to_vec());
        attrs.insert(c.clone(), from.cell_attributes(c).to_vec());
    }
    Stub {
        scopes: vec![
            scope(
                "",
                "top",
                &[
                    ("b0", "blk"),
                    ("m0", "mid"),
                    ("mac", "macro1"),
                    ("x", "nand2"),
                ],
                &[("clk", In), ("q", Out)],
                &["clk", "q", "t", "u", "v"],
                &[1, 2],
            ),
            scope(
                "b0",
                "blk",
                &[("g", "nand2")],
                &[("p", In), ("r", Out)],
                &["p", "r"],
                &[],
            ),
            scope(
                "m0",
                "mid",
                &[("l0", "leaf_m"), ("l1", "leaf_m")],
                &[("a", In), ("y", Out)],
                &["a", "w", "y"],
                &[3, 4],
            ),
            leaf("m0/l0"),
            leaf("m0/l1"),
        ],
        pins,
        attrs,
    }
}

impl DesignView for Stub {
    fn top_module(&self) -> &'static str {
        "top"
    }
    fn scope_count(&self) -> usize {
        self.scopes.len()
    }
    fn scope_name(&self, s: ScopeId) -> &str {
        &self.scopes[s.0 as usize].name
    }
    fn scope(&self, path: &HierPath) -> Option<ScopeId> {
        self.scopes
            .iter()
            .position(|s| s.path == *path)
            .map(|i| ScopeId(u32::try_from(i).unwrap()))
    }
    fn module_of(&self, s: ScopeId) -> &str {
        &self.scopes[s.0 as usize].module
    }
    fn children(&self, s: ScopeId) -> &[ScopeId] {
        &self.scopes[s.0 as usize].children
    }
    fn objects(&self, s: ScopeId, kind: ObjectKind) -> &[Name] {
        let s = &self.scopes[s.0 as usize];
        match kind {
            ObjectKind::Instance => &s.instances,
            ObjectKind::Port => &s.ports,
            ObjectKind::Net => &s.nets,
            ObjectKind::Process => &[],
        }
    }
    fn instance_modules(&self, s: ScopeId) -> &[Name] {
        &self.scopes[s.0 as usize].modules
    }
    fn port_directions(&self, s: ScopeId) -> &[Option<Direction>] {
        &self.scopes[s.0 as usize].dirs
    }
    fn supply_pins(&self, cell: &Name) -> &[SupplyPin] {
        self.pins.get(cell).map_or(&[], Vec::as_slice)
    }
    fn cell_attributes(&self, cell: &Name) -> &[LibAttr] {
        self.attrs.get(cell).map_or(&[], Vec::as_slice)
    }
    fn attributes(&self, _: ScopeId, _: &Name) -> &[(String, String)] {
        &[]
    }
}

struct Mem(String);

impl Files for Mem {
    fn open(&mut self, _: Option<&Path>, _: &str) -> Result<(PathBuf, Arc<str>), FileError> {
        Ok((PathBuf::from("/upf/main.upf"), Arc::from(self.0.as_str())))
    }
}

/// A file that asks `find_objects` for every kind of object in several scopes, and keeps the
/// answers as domains, attributes and a check that fails the read when an answer is wrong.
const FIND: &str = r#"
upf_version 3.1
create_power_domain PD_I -elements [find_objects . -pattern {m0/*} -object_type inst]
create_power_domain PD_T -elements {.} -exclude_elements {m0 b0}
create_power_domain PD_B -elements [find_objects b0 -pattern g -object_type inst]
set_port_attributes -ports [find_objects . -pattern {*} -object_type port] -attribute {top_port 1}
set_port_attributes -ports [find_objects m0 -pattern {?} -object_type port] -attribute {m0_port 1}
set n [find_objects m0 -pattern {*} -object_type net]
if {[llength $n] != 3} { error "m0 has the wrong nets" }
set m [find_objects . -pattern {*} -object_type inst -transitive TRUE -leaf_only]
if {[llength $m] != 7} { error "the design has the wrong leaf cells" }
"#;

#[test]
fn the_view_answers_find_objects_like_the_stub() {
    let real = Arc::new(view());
    let stub = Arc::new(stub(&real));
    let run = |v: Arc<dyn DesignView>| {
        let (model, notes) = sc_upf::read(
            &[PathBuf::from("/upf/main.upf")],
            Box::new(Mem(FIND.to_owned())),
            v.clone(),
            &ReadOpts::default(),
        )
        .unwrap_or_else(|e| panic!("{e:#?}"));
        let (intent, more) = sc_upf::resolve(&model, v.as_ref(), 1).unwrap();
        (model, intent, notes.len() + more.len())
    };
    let (m1, i1, n1) = run(real);
    let (m2, i2, n2) = run(stub);
    assert_eq!(m1, m2);
    assert_eq!(i1, i2);
    assert_eq!(n1, n2);
    // The answers are not empty: the domains hold the cells found.
    let roots: Vec<(String, usize)> = i1
        .domains
        .iter()
        .map(|d| (d.domain.name.as_flat().to_owned(), d.roots.len()))
        .collect();
    assert_eq!(
        roots,
        [
            ("PD_B".to_owned(), 1),
            ("PD_I".to_owned(), 2),
            ("PD_T".to_owned(), 1)
        ]
    );
}

#[test]
fn a_module_that_contains_itself_is_an_error() {
    let mut db = sc_db::Db::new();
    let mut t = db.begin();
    t.set_libs(libset()).unwrap();
    let a = module(&mut t, "a", &[("i", PortDir::Input)]);
    sub(&mut t, a, "inner", a, &[("i", "i")]);
    cell(
        &mut t,
        a,
        "c",
        "nand2",
        &[("A", "i"), ("B", "i"), ("Y", "z")],
    );
    t.set_top(Some(a)).unwrap();
    let _ = t.commit("loop");
    let snap = db.snapshot();
    let libs = snap.design.libs.clone().unwrap();
    let e = DesignViewOf::new(&snap.design, &libs).unwrap_err();
    assert_eq!(e.len(), 1);
    assert_eq!(e[0].code().as_str(), "PWI0005");
    assert_eq!(
        e[0].message,
        "the instance `/inner` of `a` is the module of one of its parents"
    );
}

#[test]
fn an_instance_name_with_a_separator_is_an_error() {
    let mut db = sc_db::Db::new();
    let mut t = db.begin();
    t.set_libs(libset()).unwrap();
    let a = module(&mut t, "a", &[("i", PortDir::Input)]);
    cell(
        &mut t,
        a,
        "u/c",
        "nand2",
        &[("A", "i"), ("B", "i"), ("Y", "z")],
    );
    t.set_top(Some(a)).unwrap();
    let _ = t.commit("bad");
    let snap = db.snapshot();
    let libs = snap.design.libs.clone().unwrap();
    let e = DesignViewOf::new(&snap.design, &libs).unwrap_err();
    assert_eq!(e[0].code().as_str(), "PWI0006");
    assert_eq!(
        e[0].message,
        "the instance `u/c` of `nand2` cannot be a part of a path"
    );
}

#[test]
fn a_hierarchy_past_the_limit_is_an_error() {
    let mut db = sc_db::Db::new();
    let mut t = db.begin();
    t.set_libs(libset()).unwrap();
    let n = sc_power_intent::MAX_DEPTH + 3;
    let mods: Vec<_> = (0..n)
        .map(|i| module(&mut t, &format!("m{i}"), &[("i", PortDir::Input)]))
        .collect();
    for i in 0..n - 1 {
        sub(&mut t, mods[i], "u", mods[i + 1], &[("i", "i")]);
    }
    t.set_top(Some(mods[0])).unwrap();
    let _ = t.commit("deep");
    let snap = db.snapshot();
    let libs = snap.design.libs.clone().unwrap();
    let e = DesignViewOf::new(&snap.design, &libs).unwrap_err();
    assert_eq!(e[0].code().as_str(), "PWI0008");
    assert!(
        e[0].message.ends_with("is deeper than the limit"),
        "{}",
        e[0].message
    );
}

/// The nets of a scope of the view, as text.
fn nets_of(v: &DesignViewOf, scope: &str) -> Vec<String> {
    let s = v.scope(&p(scope)).unwrap();
    v.objects(s, ObjectKind::Net)
        .iter()
        .map(std::string::ToString::to_string)
        .collect()
}

/// The flat `world()` with `blk` kept.
fn flat_world() -> sc_db::Db {
    let mut db = world();
    let mut t = db.begin();
    sc_db::set_keep(&mut t, "blk", Some(sc_db::Keep::Block)).unwrap();
    sc_db::flatten(&mut t).unwrap();
    let _ = t.commit("design.flatten");
    db
}

/// Deletes the flat net `name` of the top module, after its pins and ports are taken off.
fn delete_flat_net(db: &mut sc_db::Db, name: &str) {
    use sc_core::id::{NetId, PinId, PortId};
    use sc_core::names::NameLookup;
    let mut t = db.begin();
    let d = t.design().clone();
    let net = (0..d.nets.len())
        .map(NetId::new)
        .find(|&n| d.nets.is_alive(n) && d.name(*d.nets.name.get(n.raw())) == name)
        .unwrap_or_else(|| panic!("no flat net {name}"));
    for k in 0..d.pins.len() {
        if *d.pins.alive.get(k) && *d.pins.net.get(k) == Some(net) {
            t.connect(PinId::new(k), None).unwrap();
        }
    }
    for k in 0..d.ports.len() {
        if *d.ports.alive.get(k) && d.ports.net_of(PortId::new(k)) == Some(net) {
            t.connect_port(PortId::new(k), None).unwrap();
        }
    }
    t.delete_nets(&[net]).unwrap();
    let _ = t.commit("edit");
}

#[test]
fn a_net_deleted_after_a_flatten_does_not_resolve() {
    let mut db = flat_world();
    {
        let snap = db.snapshot();
        let libs = snap.design.libs.clone().unwrap();
        let v = DesignViewOf::new(&snap.design, &libs).unwrap();
        assert_eq!(nets_of(&v, "m0"), ["a", "w", "y"]);
    }
    delete_flat_net(&mut db, "m0/w");
    let snap = db.snapshot();
    let libs = snap.design.libs.clone().unwrap();
    let v = DesignViewOf::new(&snap.design, &libs).unwrap();
    // The record's row `w` of the scope `m0` joined the deleted flat net.
    assert_eq!(nets_of(&v, "m0"), ["a", "y"]);
}

#[test]
fn a_port_deleted_after_a_flatten_does_not_resolve() {
    use sc_core::id::PortId;
    use sc_core::names::NameLookup;
    let mut db = flat_world();
    let mut t = db.begin();
    let d = t.design().clone();
    let q = (0..d.ports.len())
        .map(PortId::new)
        .find(|&k| d.ports.is_alive(k) && d.name(*d.ports.name.get(k.raw())) == "q")
        .unwrap();
    t.delete_port(q).unwrap();
    let _ = t.commit("edit");
    let snap = db.snapshot();
    let libs = snap.design.libs.clone().unwrap();
    let v = DesignViewOf::new(&snap.design, &libs).unwrap();
    let top = v.scope(&HierPath::root()).unwrap();
    assert_eq!(names(v.objects(top, ObjectKind::Port)), ["clk"]);
}

#[test]
fn the_view_does_not_depend_on_the_thread_count() {
    let db = flat_world();
    let snap = db.snapshot();
    let libs = snap.design.libs.clone().unwrap();
    let on = |threads: usize| {
        rayon::ThreadPoolBuilder::new()
            .num_threads(threads)
            .build()
            .unwrap()
            .install(|| format!("{:?}", DesignViewOf::new(&snap.design, &libs).unwrap()))
    };
    let one = on(1);
    assert_eq!(one, on(8));
    // The same for a design with modules.
    let db = world();
    let snap = db.snapshot();
    let libs = snap.design.libs.clone().unwrap();
    let on = |threads: usize| {
        rayon::ThreadPoolBuilder::new()
            .num_threads(threads)
            .build()
            .unwrap()
            .install(|| format!("{:?}", DesignViewOf::new(&snap.design, &libs).unwrap()))
    };
    assert_eq!(on(1), on(8));
}

#[test]
fn a_kept_instance_of_the_flat_top_module_is_a_module_that_contains_itself() {
    use sc_db::MasterRef;
    let mut db = flat_world();
    let mut t = db.begin();
    let d = t.design().clone();
    let top = d.top.unwrap();
    // `blk` is kept: the instance `b0` stays, and its module gets an instance of the top.
    let blk = (0..d.modules.len())
        .map(sc_core::id::ModuleId::new)
        .find(|&m| sc_core::names::NameLookup::name(&d, *d.modules.name.get(m.raw())) == "blk")
        .unwrap();
    t.add_inst("again", blk, MasterRef::Module(top)).unwrap();
    let _ = t.commit("edit");
    let snap = db.snapshot();
    let libs = snap.design.libs.clone().unwrap();
    let e = DesignViewOf::new(&snap.design, &libs).unwrap_err();
    assert_eq!(e.len(), 1);
    assert_eq!(e[0].code().as_str(), "PWI0005");
    assert_eq!(
        e[0].message,
        "the instance `/b0/again` of `top` is the module of one of its parents"
    );
}

#[test]
fn two_instances_of_one_name_in_a_module_are_an_error() {
    let mut db = sc_db::Db::new();
    let mut t = db.begin();
    t.set_libs(libset()).unwrap();
    let a = module(&mut t, "a", &[("i", PortDir::Input)]);
    for _ in 0..2 {
        cell(
            &mut t,
            a,
            "c",
            "nand2",
            &[("A", "i"), ("B", "i"), ("Y", "z")],
        );
    }
    t.set_top(Some(a)).unwrap();
    let _ = t.commit("twice");
    let snap = db.snapshot();
    let libs = snap.design.libs.clone().unwrap();
    let e = DesignViewOf::new(&snap.design, &libs).unwrap_err();
    assert_eq!(e.len(), 1);
    assert_eq!(e[0].code().as_str(), "PWI0009");
    assert_eq!(
        e[0].message,
        "the instance name `c` is used twice in one module"
    );
}
