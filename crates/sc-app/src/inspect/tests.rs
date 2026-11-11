#![allow(
    clippy::assert_is_empty,
    clippy::many_single_char_names,
    reason = "test code"
)]

use sc_core::geom::{Orient, Point};
use sc_db::{Db, Design, MasterRef, PlaceStatus};

use super::*;

/// A library of one cell, `BUF`, 460 x 2720.
fn one_cell_libs() -> sc_db::LibSet {
    // a one-cell library through the public library model
    use sc_core::id::{FootprintId, LibCellId};
    use sc_db::library::*;
    let master = Master {
        name: "BUF".into(),
        class: MasterClass::Core,
        size: Point { x: 460, y: 2720 },
        site: None,
        symmetry: Symmetry::default(),
        area_um2: None,
        dont_use: false,
        special: Vec::new(),
        has_liberty: false,
        liberty_footprint: None,
        estimated: false,
        buses: Vec::new(),
        pins: Vec::new(),
        obstructions: Vec::new(),
        seq: None,
        arcs: Vec::new(),
        family: None,
        footprint: FootprintId::new(0),
    };
    let library = Library {
        route: RouteRules::default(),
        name: "t".into(),
        dbu_per_micron: 1000,
        manufacturing_grid: 5,
        delay: DelayKind::Unit { delay_ps: 1.0 },
        ref_slew: None,
        thresholds: Thresholds::default(),
        design_rules: DesignRules::default(),
        source_units: None,
        inputs: Vec::new(),
        layers: Vec::new(),
        sites: Vec::new(),
        masters: vec![master],
        families: Vec::new(),
        footprints: vec![Footprint {
            members: vec![LibCellId::new(0)],
        }],
    };
    sc_db::LibSet::from_libraries(
        "tt",
        vec![sc_db::LoadedLib {
            path: "t.sclib".into(),
            digest: [0; 32],
            library: std::sync::Arc::new(library),
        }],
    )
    .unwrap()
}

/// top: nets n0, n1; instances u0, u1 (library cell, 460 x 2720), sub0 (module `sub`);
/// module `sub` holds the instance leaf0. Pins u0.a -> n0, u1.a -> n0, u1.b -> n1.
fn design() -> Design {
    let mut db = Db::new();
    let mut t = db.begin();
    let libs = one_cell_libs();
    t.set_libs(libs).unwrap();
    let top = t.add_module("top");
    let sub = t.add_module("sub");
    t.set_top(Some(top)).unwrap();
    let n0 = t.add_net("n0", top).unwrap();
    let n1 = t.add_net("n1", top).unwrap();
    let cell = MasterRef::LibCell(sc_core::id::LibCellId::new(0));
    let u0 = t.add_inst("u0", top, cell).unwrap();
    let u1 = t.add_inst("u1", top, cell).unwrap();
    let _s = t.add_inst("sub0", top, MasterRef::Module(sub)).unwrap();
    let _leaf = t.add_inst("leaf0", sub, cell).unwrap();
    for (inst, pin, net) in [(u0, "a", n0), (u1, "a", n0), (u1, "b", n1)] {
        let p = t.add_pin(inst, pin).unwrap();
        t.connect(p, Some(net)).unwrap();
    }
    t.place(u0, Point { x: 100, y: 200 }, Orient::N, PlaceStatus::Placed)
        .unwrap();
    t.place(u1, Point { x: 1000, y: 0 }, Orient::E, PlaceStatus::Fixed)
        .unwrap();
    let _ = t.commit("d");
    db.snapshot().design
}

fn limits() -> Limits {
    Limits::default()
}

#[test]
fn instance_properties_carry_master_status_and_the_oriented_box() {
    let d = design();
    let p = properties(&d, Kind::Instance, 0, &limits()).unwrap();
    assert_eq!(p.name, "u0");
    assert_eq!(p.rect, Some([100, 200, 560, 2920]));
    assert!(p.fields.contains(&("master", "BUF".to_owned())));
    assert!(
        p.fields
            .contains(&("master_kind", "library_cell".to_owned()))
    );
    assert!(p.fields.contains(&("status", "placed".to_owned())));
    // sideways orientation swaps width and height
    let p = properties(&d, Kind::Instance, 1, &limits()).unwrap();
    assert_eq!(p.rect, Some([1000, 0, 3720, 460]));
    assert!(p.fields.contains(&("status", "fixed".to_owned())));
    // unplaced: no box
    let p = properties(&d, Kind::Instance, 3, &limits()).unwrap();
    assert_eq!(p.rect, None);
    let p = properties(&d, Kind::Instance, 2, &limits()).unwrap();
    assert!(p.fields.contains(&("master_kind", "module".to_owned())));
    assert!(p.fields.contains(&("master", "sub".to_owned())));
}

#[test]
fn missing_and_dead_objects_are_not_found() {
    let d = design();
    for kind in [
        Kind::Instance,
        Kind::Net,
        Kind::Pin,
        Kind::Port,
        Kind::Module,
    ] {
        let e = properties(&d, kind, 999, &limits()).unwrap_err();
        assert_eq!(e.kind, ErrorKind::NotFound, "{kind:?}");
    }
}

#[test]
fn hierarchy_lists_the_top_then_children_with_a_cursor() {
    let d = design();
    let top = hierarchy(&d, None, 0, 10, &limits()).unwrap();
    assert_eq!(top.items.len(), 1);
    assert_eq!(top.items[0].name, "top");
    assert_eq!(top.items[0].kind, Kind::Module);
    let all = hierarchy(&d, Some((Kind::Module, top.items[0].id)), 0, 10, &limits()).unwrap();
    assert_eq!(
        all.items
            .iter()
            .map(|e| e.name.as_str())
            .collect::<Vec<_>>(),
        ["u0", "u1", "sub0"]
    );
    assert!(all.next.is_none());
    assert!(all.items[2].has_children && !all.items[0].has_children);
    // pages of two: the cursor resumes exactly
    let first = hierarchy(&d, Some((Kind::Module, 0)), 0, 2, &limits()).unwrap();
    assert_eq!(first.items.len(), 2);
    let next = first.next.expect("more rows");
    let second = hierarchy(&d, Some((Kind::Module, 0)), next, 2, &limits()).unwrap();
    assert_eq!(
        second
            .items
            .iter()
            .map(|e| e.name.as_str())
            .collect::<Vec<_>>(),
        ["sub0"]
    );
    assert!(second.next.is_none());
    // children of a module instance are the instances of its module
    let sub = hierarchy(&d, Some((Kind::Instance, 2)), 0, 10, &limits()).unwrap();
    assert_eq!(
        sub.items
            .iter()
            .map(|e| e.name.as_str())
            .collect::<Vec<_>>(),
        ["leaf0"]
    );
    // a library cell has no children
    assert_eq!(
        hierarchy(&d, Some((Kind::Instance, 0)), 0, 10, &limits())
            .unwrap()
            .items,
        []
    );
}

#[test]
fn hierarchy_rejects_bad_parents_cursors_and_page_sizes() {
    let d = design();
    for (parent, after, limit) in [
        (Some((Kind::Net, 0)), 0, 10),
        (Some((Kind::Module, 99)), 0, 10),
        (Some((Kind::Module, 0)), u64::MAX, 10),
        (Some((Kind::Module, 0)), 0, 0),
        (Some((Kind::Module, 0)), 0, 1_000_000_000_000),
        (None, 5, 10),
    ] {
        let e = hierarchy(&d, parent, after, limit, &limits()).unwrap_err();
        assert_eq!(
            e.kind,
            ErrorKind::InvalidParams,
            "{parent:?} {after} {limit}"
        );
    }
}

/// top holds `instA` (module `subA`) and `instB` (module `subB`); each module has an instance
/// `leaf` and a net `w`. With `conflict` the top module also stores an instance named `instA/leaf`
/// whole, the way a flat design does.
fn hierarchical(conflict: bool) -> Design {
    let mut db = Db::new();
    let mut t = db.begin();
    t.set_libs(one_cell_libs()).unwrap();
    let top = t.add_module("top");
    let sub_a = t.add_module("subA");
    let sub_b = t.add_module("subB");
    t.set_top(Some(top)).unwrap();
    let cell = MasterRef::LibCell(sc_core::id::LibCellId::new(0));
    t.add_inst("instA", top, MasterRef::Module(sub_a)).unwrap();
    t.add_inst("instB", top, MasterRef::Module(sub_b)).unwrap();
    for m in [sub_a, sub_b] {
        t.add_inst("leaf", m, cell).unwrap();
        t.add_net("w", m).unwrap();
    }
    if conflict {
        t.add_inst("instA/leaf", top, cell).unwrap();
    }
    let _ = t.commit("h");
    db.snapshot().design
}

fn query<'a>(
    kinds: &'a [Kind],
    name: Option<&'a str>,
    after: Option<&'a str>,
    limit: usize,
) -> FindQuery<'a> {
    FindQuery {
        kinds,
        name,
        after,
        limit,
        count: false,
        budget: 1_000_000,
    }
}

fn run(d: &Design, q: &FindQuery<'_>) -> Result<FindOut, FindError> {
    let idx = ObjectIndex::default();
    find(d, idx.get(d).unwrap(), q, &limits())
}

fn refs(r: &FindOut) -> Vec<&str> {
    r.page.items.iter().map(|e| e.reference.as_str()).collect()
}

#[test]
fn find_lists_in_key_order_by_pattern_and_pages_by_the_last_reference() {
    let d = design();
    let both = [Kind::Instance, Kind::Net];
    // The full name of the instance in `sub` is the path from the top module.
    let r = run(&d, &query(&both, Some("*0*"), None, 10)).unwrap();
    assert_eq!(
        refs(&r),
        ["inst:sub0", "inst:sub0/leaf0", "inst:u0", "net:n0"]
    );
    assert_eq!(r.page.items[0].module.as_deref(), Some("top"));
    // A page of one, then the page after its reference.
    let first = run(&d, &query(&both, Some("*0*"), None, 1)).unwrap();
    assert_eq!(
        (refs(&first), first.next.as_deref()),
        (vec!["inst:sub0"], Some("inst:sub0"))
    );
    let second = run(&d, &query(&both, Some("*0*"), first.next.as_deref(), 2)).unwrap();
    assert_eq!(refs(&second), ["inst:sub0/leaf0", "inst:u0"]);
    let last = run(&d, &query(&both, Some("*0*"), second.next.as_deref(), 5)).unwrap();
    assert_eq!(refs(&last), ["net:n0"]);
    assert_eq!(last.next, None);
    // A literal prefix prunes; the match is case sensitive; `?` is one character.
    assert_eq!(
        refs(&run(&d, &query(&both, Some("sub0*"), None, 10)).unwrap()),
        ["inst:sub0", "inst:sub0/leaf0"]
    );
    assert!(
        run(&d, &query(&both, Some("*U*"), None, 10))
            .unwrap()
            .page
            .items
            .is_empty()
    );
    assert_eq!(
        refs(&run(&d, &query(&both, Some("u?"), None, 10)).unwrap()),
        ["inst:u0", "inst:u1"]
    );
    // A name without a wildcard is one lookup, hierarchical names included.
    assert_eq!(
        refs(&run(&d, &query(&[], Some("u0"), None, 10)).unwrap()),
        ["inst:u0"]
    );
    assert_eq!(
        refs(&run(&d, &query(&[], Some("sub0/leaf0"), None, 10)).unwrap()),
        ["inst:sub0/leaf0"]
    );
    assert!(
        run(&d, &query(&[], Some("leaf0"), None, 10))
            .unwrap()
            .page
            .items
            .is_empty()
    );
    // The pins of an instance: `instance/pin`.
    assert_eq!(
        refs(&run(&d, &query(&[Kind::Pin], Some("u1/*"), None, 10)).unwrap()),
        ["pin:u1/a", "pin:u1/b"]
    );
}

#[test]
fn find_counts_and_refuses_what_it_cannot_do() {
    let d = design();
    let mut q = query(&[], Some("*0*"), None, 10);
    q.count = true;
    let r = run(&d, &q).unwrap();
    assert_eq!((r.count, r.page.items.len()), (Some(5), 0));
    for name in ["", &"x".repeat(5000)] {
        assert!(matches!(
            run(&d, &query(&[], Some(name), None, 10)),
            Err(FindError::Invalid(e)) if e.kind == ErrorKind::InvalidParams
        ));
    }
    assert!(matches!(
        run(&d, &query(&[], None, Some("bogus"), 10)),
        Err(FindError::Invalid(_))
    ));
    assert!(matches!(
        run(&d, &query(&[], None, None, 0)),
        Err(FindError::Invalid(_))
    ));
    // A pattern that starts with `*` walks the index: the work budget stops it.
    let mut q = query(&[], Some("*0*"), None, 10);
    q.budget = 3;
    assert!(matches!(run(&d, &q), Err(FindError::Budget(_))));
    q.count = true;
    assert!(matches!(run(&d, &q), Err(FindError::Budget(_))));
}

#[test]
fn a_reference_is_one_lookup_and_a_hierarchical_name_tells_modules_apart() {
    use super::model::{has_field, name_of, parse_ref, ref_text, resolve};
    let d = design();
    let idx = ObjectIndex::default();
    let (kind, name) = parse_ref("inst:sub0").unwrap();
    let id = resolve(&d, &idx, kind, name).unwrap();
    assert_eq!(ref_text(kind, &name_of(&d, kind, id)), "inst:sub0");
    assert_eq!(resolve(&d, &idx, Kind::Net, "n1").unwrap(), 1);
    assert_eq!(
        resolve(&d, &idx, Kind::Instance, "nothing")
            .unwrap_err()
            .kind,
        ErrorKind::NotFound
    );
    assert_eq!(idx.builds(), 1);
    // Two modules with an instance of the same local name: the path says which.
    let h = hierarchical(false);
    let idx = ObjectIndex::default();
    let a = resolve(&h, &idx, Kind::Instance, "instA/leaf").unwrap();
    let b = resolve(&h, &idx, Kind::Instance, "instB/leaf").unwrap();
    assert_ne!(a, b);
    assert_eq!(h.insts.parent.get(a).raw(), h.insts.parent.get(b).raw() - 1);
    assert_eq!(
        resolve(&h, &idx, Kind::Instance, "leaf").unwrap_err().kind,
        ErrorKind::NotFound
    );
    assert_ne!(
        resolve(&h, &idx, Kind::Net, "instA/w").unwrap(),
        resolve(&h, &idx, Kind::Net, "instB/w").unwrap()
    );
    // A name stored whole that equals a path to another object is ambiguous, in a lookup and in a find.
    let c = hierarchical(true);
    let idx = ObjectIndex::default();
    assert_eq!(
        resolve(&c, &idx, Kind::Instance, "instA/leaf")
            .unwrap_err()
            .kind,
        ErrorKind::Ambiguous
    );
    assert!(resolve(&c, &idx, Kind::Instance, "instB/leaf").is_ok());
    assert!(matches!(
        run(&c, &query(&[], Some("instA/leaf"), None, 10)),
        Err(FindError::Invalid(e)) if e.kind == ErrorKind::Ambiguous
    ));
    // Every field `properties` gives is documented in the model, for every kind.
    for (kind, id) in [
        (Kind::Module, 0),
        (Kind::Instance, 0),
        (Kind::Instance, 2),
        (Kind::Net, 0),
    ] {
        let p = properties(&d, kind, id, &limits()).unwrap();
        for (name, _) in &p.fields {
            assert!(
                has_field(kind, name),
                "{} has no field {name} in the model",
                kind.name()
            );
        }
    }
}

#[test]
fn net_endpoints_list_the_pins_of_one_net_with_a_cursor() {
    let d = design();
    let all = net_endpoints(&d, 0, 0, 10, &limits()).unwrap();
    assert_eq!(
        all.items
            .iter()
            .map(|e| (e.owner_name.as_str(), e.name.as_str()))
            .collect::<Vec<_>>(),
        [("u0", "a"), ("u1", "a")]
    );
    assert!(
        all.items
            .iter()
            .all(|e| e.kind == Kind::Pin && e.owner_kind == Kind::Instance)
    );
    let one = net_endpoints(&d, 0, 0, 1, &limits()).unwrap();
    assert_eq!(one.items.len(), 1);
    let rest = net_endpoints(&d, 0, one.next.unwrap(), 1, &limits()).unwrap();
    assert_eq!(rest.items[0].owner_name, "u1");
    assert!(rest.next.is_none());
    let n1 = net_endpoints(&d, 1, 0, 10, &limits()).unwrap();
    assert_eq!(n1.items.len(), 1);
    assert_eq!(
        net_endpoints(&d, 77, 0, 10, &limits()).unwrap_err().kind,
        ErrorKind::NotFound
    );
    assert_eq!(
        net_endpoints(&d, 0, u64::MAX, 10, &limits())
            .unwrap_err()
            .kind,
        ErrorKind::InvalidParams
    );
}

#[test]
fn text_is_cut_on_a_character_boundary() {
    assert_eq!(cut("aé", 2), "a");
    assert_eq!(cut("abc", 10), "abc");
}

#[test]
fn the_index_is_built_once_and_shared_by_concurrent_first_users() {
    let d = design();
    let lazy = LazyNetIndex::default();
    assert_eq!(lazy.builds(), 0);
    // Many callers ask at once, from plain threads as the server's query threads are (a waiter
    // on a pool thread of the build itself could not be served).
    let lazy = std::sync::Arc::new(lazy);
    let users: Vec<_> = (0..16)
        .map(|_| {
            let (lazy, d) = (std::sync::Arc::clone(&lazy), d.clone());
            std::thread::Builder::new()
                .spawn(move || std::ptr::from_ref(lazy.get(&d)) as usize)
                .unwrap()
        })
        .collect();
    let seen: Vec<usize> = users.into_iter().map(|u| u.join().unwrap()).collect();
    assert_eq!(lazy.builds(), 1);
    assert!(seen.iter().all(|&at| at == seen[0]));
    lazy.get(&d);
    assert_eq!(lazy.builds(), 1);
    // Pins 0 and 1 are on n0 and pin 2 on n1; there are no ports, segments or vias.
    let index = lazy.get(&d);
    assert_eq!(index.pins_of(0), &[0, 1]);
    assert_eq!(index.pins_of(1), &[2]);
    assert!(index.ports_of(0).is_empty() && index.segs_of(0).is_empty());
    assert!(index.vias_of(1).is_empty() && index.pins_of(99).is_empty());
    // Four tables with one offset per net plus one, one table with one offset per port plus one
    // (the I/O pins of each port), and 3 pin entries: 4 bytes each.
    let (nets, ports) = (d.nets.len() as usize, d.ports.len() as usize);
    assert_eq!(index.bytes(), 4 * (4 * (nets + 1) + (ports + 1) + 3));
    assert_eq!((nets, ports), (2, 0));
}
