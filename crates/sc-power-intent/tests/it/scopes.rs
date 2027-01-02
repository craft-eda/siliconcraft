//! Scopes whose names have several segments: a flattened design with the instance
//! `u_core/alu`, read from an escaped identifier, beside the leaf cell `u_core`, and the
//! instance `alu/sub` inside `u_mid`.

use std::sync::Arc;

use craft_api::diag::Diagnostic;
use craft_core::hier_name::{Form, HierPath};
use craft_core::id::InstId;
use craft_db::{Db, PortDir};
use sc_power_intent::{DesignViewOf, PowerIntent, check_change, read_upf};
use sc_upf::model::Direction;
use sc_upf::{DesignView, Intent, Name, ObjectKind, ScopeId, SupplyPin};

use crate::common::{cell, libset, module, sub, upf};

fn p(text: &str) -> HierPath {
    HierPath::parse(Form::Flat, text).unwrap()
}

/// ```text
/// top (clk, q)
///   <escaped> : alu_m (i, o)      cell g0
///   u_core    : nand2
///   u_mid     : mid_m (c, d)      cell k0
///     <alu/sub> : deep_m (a, b)   cell d0
/// ```
fn design(escaped: &str) -> Db {
    let mut db = Db::new();
    let mut t = db.begin();
    t.set_libs(libset()).unwrap();
    let alu = module(
        &mut t,
        "alu_m",
        &[("i", PortDir::Input), ("o", PortDir::Output)],
    );
    cell(
        &mut t,
        alu,
        "g0",
        "nand2",
        &[("A", "i"), ("B", "i"), ("Y", "o")],
    );
    let deep = module(
        &mut t,
        "deep_m",
        &[("a", PortDir::Input), ("b", PortDir::Output)],
    );
    cell(
        &mut t,
        deep,
        "d0",
        "nand2",
        &[("A", "a"), ("B", "a"), ("Y", "b")],
    );
    let mid = module(
        &mut t,
        "mid_m",
        &[("c", PortDir::Input), ("d", PortDir::Output)],
    );
    sub(&mut t, mid, "alu/sub", deep, &[("a", "c"), ("b", "w")]);
    cell(
        &mut t,
        mid,
        "k0",
        "nand2",
        &[("A", "w"), ("B", "w"), ("Y", "d")],
    );
    let top = module(
        &mut t,
        "top",
        &[("clk", PortDir::Input), ("q", PortDir::Output)],
    );
    sub(&mut t, top, escaped, alu, &[("i", "clk"), ("o", "t")]);
    sub(&mut t, top, "u_mid", mid, &[("c", "t"), ("d", "q")]);
    cell(
        &mut t,
        top,
        "u_core",
        "nand2",
        &[("A", "t"), ("B", "clk"), ("Y", "u")],
    );
    t.set_top(Some(top)).unwrap();
    let _ = t.commit("design");
    db
}

fn flat(escaped: &str) -> Db {
    let mut db = design(escaped);
    let mut t = db.begin();
    craft_db::flatten(&mut t).unwrap();
    let _ = t.commit("design.flatten");
    db
}

fn view(db: &Db) -> DesignViewOf {
    let snap = db.snapshot();
    let libs = snap.design.libs.clone().unwrap();
    DesignViewOf::new(&snap.design, &libs).unwrap()
}

/// The intent of `text` on the flattened design, or the first error.
fn try_read(text: &str) -> Result<Intent, Diagnostic> {
    let db = flat("u_core/alu");
    let (_dir, f) = upf(text);
    match read_upf(&db.snapshot().design, &[f]) {
        Ok((rec, _)) => Ok(rec.intent),
        Err(mut errs) => Err(errs.swap_remove(0)),
    }
}

fn read(text: &str) -> Intent {
    try_read(text).unwrap_or_else(|e| panic!("{e:#?}"))
}

/// A Tcl line that fails the read unless `command` gives `want`.
fn expect(command: &str, want: &str) -> String {
    format!(
        "set got [{command}]\nif {{$got ne {{{want}}}}} {{ error \"`{command}` gave $got\" }}\n"
    )
}

#[test]
fn a_scope_name_of_several_segments_is_one_scope() {
    let db = flat("u_core/alu");
    let v = view(&db);
    let long = v.scope(&p("u_core/alu")).unwrap();
    assert_eq!(v.module_of(long), "alu_m");
    assert_eq!(v.scope_name(long), "u_core/alu");
    assert_eq!(
        v.split_name(&p("u_core/alu")),
        Some((HierPath::root(), "u_core/alu"))
    );
    assert_eq!(v.split_name(&p("u_mid/k0")), Some((p("u_mid"), "k0")));
    // The same below a scope that is not the top.
    let deep = v.scope(&p("u_mid/alu/sub")).unwrap();
    assert_eq!(v.module_of(deep), "deep_m");
    assert_eq!(
        v.split_name(&p("u_mid/alu/sub")),
        Some((p("u_mid"), "alu/sub"))
    );
    assert_eq!(
        v.split_name(&p("u_mid/alu/sub/d0")),
        Some((p("u_mid/alu/sub"), "d0"))
    );
    assert!(v.at_or_below(&p("u_core/alu"), &HierPath::root()));
    assert!(v.at_or_below(&p("u_core/alu/g0"), &p("u_core/alu")));
    assert!(!v.at_or_below(&p("u_core/alu"), &p("u_core")));
    assert!(v.at_or_below(&p("u_mid/alu/sub"), &p("u_mid")));
    assert!(!v.at_or_below(&p("u_mid/alu/sub"), &p("u_mid/alu")));
    assert!(v.scope(&p("u_core/nope")).is_none());
    assert!(v.scope(&p("u_core/alu/nope")).is_none());
}

#[test]
fn before_flatten_the_name_is_refused() {
    let db = design("u_core/alu");
    let snap = db.snapshot();
    let libs = snap.design.libs.clone().unwrap();
    let e = DesignViewOf::new(&snap.design, &libs).unwrap_err();
    assert_eq!(e.len(), 1);
    assert_eq!(e[0].code().as_str(), "PWI0006");
    assert_eq!(
        e[0].message,
        "the instance `alu/sub` of `deep_m` cannot be a part of a path"
    );
}

#[test]
fn a_domain_names_the_scope_and_the_objects_in_it() {
    let i = read(
        "create_power_domain PD_T -elements {.}\n\
         create_power_domain PD_A -elements {u_core/alu}\n\
         create_power_domain PD_G -elements {u_core/alu/g0}\n\
         create_power_domain PD_D -elements {u_mid/alu/sub/d0}\n\
         set_design_attributes -elements {u_core/alu} -attribute {tag 1}\n\
         create_supply_net VDD\n\
         connect_supply_net VDD -ports {u_core/alu/g0/VPWR u_mid/alu/sub/d0/VPWR}\n\
         connect_supply_net VDD -elements {u_core/alu} -pg_type primary_power\n",
    );
    let roots: Vec<(&str, bool)> = i
        .domains
        .iter()
        .flat_map(|d| d.roots.iter().map(|(p, s)| (p.as_flat(), *s)))
        .filter(|(p, _)| !p.is_empty())
        .collect();
    assert_eq!(
        roots,
        [
            ("u_core/alu", true),
            ("u_mid/alu/sub/d0", false),
            ("u_core/alu/g0", false),
        ]
    );
}

#[test]
fn the_parent_of_the_scope_is_not_a_prefix_of_its_name() {
    // `u_core/alu` is not in the extent of the atomic domain of `u_core`.
    let i = read(
        "create_power_domain PD_C -elements {u_core} -atomic\n\
         create_power_domain PD_A -elements {u_core/alu}\n",
    );
    assert_eq!(i.domains.len(), 2);
    // `..` out of it is the top.
    let mut text = String::new();
    text += &expect("set_scope u_core/alu", "/");
    text += &expect("set_scope ..", "/u_core/alu");
    text += &expect("set_scope u_core/alu", "/");
    text += "create_logic_net inside\n";
    let i = read(&text);
    assert_eq!(i.logic_nets.len(), 1);
    assert_eq!(i.logic_nets[0].scope, p("u_core/alu"));
}

/// A leaf cell holds its pins, also when its name starts the name of a scope.
#[test]
fn a_leaf_cell_holds_its_pins_and_not_the_scope_that_starts_with_its_name() {
    let v = view(&flat("u_core/alu"));
    let below = |path: &str, root: &str| v.at_or_below(&p(path), &p(root));
    assert!(below("u_core", "u_core"));
    assert!(below("u_core/VPWR", "u_core"));
    assert!(!below("u_core/alu", "u_core"));
    assert!(!below("u_core/alu/g0", "u_core"));
    assert!(below("u_core/alu/g0", "u_core/alu"));
    assert!(below("u_core/alu/g0/VPWR", "u_core/alu/g0"));
    assert!(below("u_core/alu/g0/VPWR", "u_core/alu"));
    assert!(below("u_core/alu", ""));
    assert!(!below("u_core", "u_core/alu"));
    assert!(!below("u_core2", "u_core"));
}

#[test]
fn find_objects_reaches_the_scope() {
    let mut text = String::new();
    text += &expect(
        "find_objects . -pattern u_core* -object_type inst",
        "u_core u_core/alu",
    );
    text += &expect(
        "find_objects u_core/alu -pattern * -object_type inst",
        "u_core/alu/g0",
    );
    text += &expect(
        "find_objects . -pattern u_core/alu/* -object_type inst",
        "u_core/alu/g0",
    );
    text += &expect(
        "find_objects . -pattern u_mid/alu/sub/* -object_type inst",
        "u_mid/alu/sub/d0",
    );
    text += &expect(
        "find_objects . -pattern g0 -object_type inst -transitive",
        "u_core/alu/g0",
    );
    text += &expect(
        "find_objects . -pattern u_core/alu/g0/VPWR -object_type supply_port",
        "u_core/alu/g0/VPWR",
    );
    read(&text);
}

#[test]
fn a_power_model_finds_the_instances_of_the_scope() {
    let i = read(
        "define_power_model M -for {alu_m} { create_logic_net inside }\n\
         apply_power_model M\n",
    );
    let scopes: Vec<&str> = i.logic_nets.iter().map(|n| n.scope.as_flat()).collect();
    assert_eq!(scopes, ["u_core/alu"]);
}

#[test]
fn the_handle_of_the_scope_has_the_whole_name() {
    let mut text = String::new();
    text += &expect(
        "upf_query_object_properties /top/u_core/alu -property upf_name",
        "u_core/alu",
    );
    text += &expect(
        "upf_query_object_properties /top/u_core/alu -property upf_parent",
        "/top",
    );
    read(&text);
}

#[test]
fn a_name_that_is_not_there_is_named() {
    for (text, code, message) in [
        (
            "set_scope u_mid/nope\n",
            "UPF0018",
            "`/u_mid/nope` is not a scope of the design",
        ),
        (
            "set_scope u_core/alu/nope\n",
            "UPF0018",
            "`/u_core/alu/nope` is not a scope of the design",
        ),
        (
            "set_scope u_core/alu/g0\n",
            "UPF0019",
            "`/u_core/alu/g0` is a leaf cell instance, not a scope",
        ),
        (
            "set_scope u_mid/alu/sub/d0\n",
            "UPF0019",
            "`/u_mid/alu/sub/d0` is a leaf cell instance, not a scope",
        ),
        (
            "create_power_domain PD -elements {u_core/alu/nope}\n",
            "UPF0044",
            "`create_power_domain`: `u_core/alu/nope` (`/u_core/alu/nope`) is not an instance of the design",
        ),
    ] {
        let e = try_read(text).unwrap_err();
        assert_eq!(e.code().as_str(), code, "{text}: {}", e.message);
        assert!(e.message.ends_with(message), "{text}: {}", e.message);
    }
}

/// The flattened design with a record that names the scope and the cells below both ways
/// that start with `u_core/alu`.
fn recorded() -> Db {
    let mut db = flat("u_core/alu");
    let (_dir, f) = upf("create_power_domain PD_A -elements {u_core/alu}\n\
         create_power_domain PD_G -elements {u_core/alu/g0}\n\
         create_power_domain PD_D -elements {u_mid/alu/sub/d0}\n");
    let (rec, _) = read_upf(&db.snapshot().design, &[f]).unwrap();
    let mut t = db.begin();
    t.set_extension(Arc::new(rec)).unwrap();
    let _ = t.commit("io.read_upf");
    db
}

/// The hierarchy record without its nets and ports, so a change of the hierarchy.
fn scopes_only(db: &Db) -> craft_db::HierRecord {
    let full = db
        .snapshot()
        .design
        .ext::<craft_db::HierRecord>(&craft_db::HIER)
        .unwrap()
        .clone();
    full.with_tree(
        craft_db::hierarchy::TreeBuilder {
            rooted: true,
            ..Default::default()
        }
        .finish(),
    )
}

#[test]
fn the_hook_reaches_the_names_below_the_scope() {
    let mut db = recorded();
    let rec = scopes_only(&db);
    let mut t = db.begin();
    t.set_extension(Arc::new(rec)).unwrap();
    assert_eq!(t.commit("map").notes, [] as [Diagnostic; 0]);
    assert!(PowerIntent::of(&db.snapshot().design).is_some());

    for (leaf, path) in [("g0", "u_core/alu/g0"), ("d0", "u_mid/alu/sub/d0")] {
        let mut db = recorded();
        let rec = scopes_only(&db);
        let mut t = db.begin();
        let d = t.design();
        let inst = (0..d.insts.len())
            .map(InstId::new)
            .find(|&i| d.insts.is_alive(i) && d.inst_local(i) == leaf)
            .unwrap();
        t.delete_inst(inst).unwrap();
        t.set_extension(Arc::new(rec)).unwrap();
        let notes = t.commit("map").notes;
        let got: Vec<(&str, &str)> = notes
            .iter()
            .map(|n| (n.code().as_str(), n.message.as_str()))
            .collect();
        let message =
            format!("the power intent names `/{path}`, which is not in the design any more");
        assert_eq!(got, [("PWI0004", message.as_str())]);
    }
}

#[test]
fn a_lost_scope_is_named_with_its_whole_name() {
    let before = recorded();
    let after = flat("u_other");
    let e = check_change(&before.snapshot().design, &after.snapshot().design).unwrap_err();
    assert_eq!(e.code().as_str(), "PWI0013");
    assert!(
        e.message.contains(
            "the power intent names `/u_core/alu/g0`, and its scope `/u_core/alu` is not in the design any more"
        ),
        "{}",
        e.message
    );
}

/// A view by hand, for what no design of `design.flatten` has: the instance `a/b` beside an
/// instance `a` that holds `b/c`.
struct Hand {
    children: [Vec<ScopeId>; 4],
}

const NAMES: [&str; 4] = ["", "a", "a/b", "b/c"];

impl DesignView for Hand {
    fn top_module(&self) -> &'static str {
        "top"
    }
    fn scope_count(&self) -> usize {
        NAMES.len()
    }
    fn scope_name(&self, s: ScopeId) -> &str {
        NAMES[s.0 as usize]
    }
    fn module_of(&self, _: ScopeId) -> &'static str {
        "m"
    }
    fn children(&self, s: ScopeId) -> &[ScopeId] {
        &self.children[s.0 as usize]
    }
    fn objects(&self, _: ScopeId, _: ObjectKind) -> &[Name] {
        &[]
    }
    fn instance_modules(&self, _: ScopeId) -> &[Name] {
        &[]
    }
    fn port_directions(&self, _: ScopeId) -> &[Option<Direction>] {
        &[]
    }
    fn supply_pins(&self, _: &Name) -> &[SupplyPin] {
        &[]
    }
    fn attributes(&self, _: ScopeId, _: &Name) -> &[(String, String)] {
        &[]
    }
}

#[test]
fn a_shorter_name_is_taken_when_the_longest_does_not_lead_to_the_path() {
    let v = Hand {
        children: [
            vec![ScopeId(1), ScopeId(2)],
            vec![ScopeId(3)],
            vec![],
            vec![],
        ],
    };
    assert_eq!(v.scope(&p("a/b")), Some(ScopeId(2)));
    assert_eq!(v.scope(&p("a")), Some(ScopeId(1)));
    assert_eq!(v.scope(&p("a/b/c")), Some(ScopeId(3)));
    assert_eq!(v.split_name(&p("a/b/c")), Some((p("a"), "b/c")));
    assert_eq!(v.scope(&p("a/b/d")), None);
}
