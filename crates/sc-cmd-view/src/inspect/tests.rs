#![allow(
    clippy::assert_is_empty,
    clippy::many_single_char_names,
    reason = "test code"
)]

use craft_core::geom::{Orient, Point};
use craft_db::{Db, Design, MasterRef, PlaceStatus};

use super::*;

/// A library of one cell, `BUF`, 460 x 2720.
fn one_cell_libs() -> craft_db::LibSet {
    // a one-cell library through the public library model
    use craft_core::id::{FootprintId, LibCellId};
    use craft_db::library::*;
    let master = Master {
        fixed_mask: false,
        mask_shift: Vec::new(),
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
        vt_class: None,
        estimated: false,
        buses: Vec::new(),
        pins: Vec::new(),
        obstructions: Vec::new(),
        seq: None,
        arcs: Vec::new(),
        family: None,
        footprint: FootprintId::new(0),
        io: None,
        frame: craft_db::library::MasterFrame::default(),
        leakage_nw: None,
        leakage_states: Vec::new(),
        low_power: craft_db::library::MasterLowPower::default(),
    };
    let library = Library {
        fixed_mask: false,
        mask_shift: Vec::new(),
        rcx_rules: None,
        rc_model: None,
        extra: craft_db::library::LibraryExtra::default(),
        route: RouteRules::default(),
        name: "t".into(),
        dbu_per_micron: 1000,
        manufacturing_grid: 5,
        delay: DelayKind::Unit { delay_ps: 1.0 },
        ref_slew: None,
        thresholds: Thresholds::default(),
        design_rules: DesignRules::default(),
        wire_loads: craft_db::library::WireLoads::default(),
        nom_voltage_v: None,
        operating_conditions: Vec::new(),
        default_operating_conditions: None,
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
    craft_db::LibSet::from_libraries(
        "tt",
        vec![craft_db::LoadedLib {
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
    let n0 = t.add_net(craft_db::ROOT_SCOPE, "n0", top).unwrap();
    let n1 = t.add_net(craft_db::ROOT_SCOPE, "n1", top).unwrap();
    let cell = MasterRef::LibCell(craft_core::id::LibCellId::new(0));
    let u0 = t.add_inst(craft_db::ROOT_SCOPE, "u0", top, cell).unwrap();
    let u1 = t.add_inst(craft_db::ROOT_SCOPE, "u1", top, cell).unwrap();
    let _s = t
        .add_inst(craft_db::ROOT_SCOPE, "sub0", top, MasterRef::Module(sub))
        .unwrap();
    let _leaf = t
        .add_inst(craft_db::ROOT_SCOPE, "leaf0", sub, cell)
        .unwrap();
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

/// `hierarchy` with the list of children of a freshly built index.
fn hier(
    d: &Design,
    parent: Option<(Kind, u32)>,
    after: u64,
    limit: usize,
    limits: &Limits,
) -> Result<Page<Entry>, Error> {
    let built = names::build(d).unwrap();
    hierarchy(d, parent, after, limit, limits, built.children())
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
    let top = hier(&d, None, 0, 10, &limits()).unwrap();
    assert_eq!(top.items.len(), 1);
    assert_eq!(top.items[0].name, "top");
    assert_eq!(top.items[0].kind, Kind::Module);
    let all = hier(&d, Some((Kind::Module, top.items[0].id)), 0, 10, &limits()).unwrap();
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
    let first = hier(&d, Some((Kind::Module, 0)), 0, 2, &limits()).unwrap();
    assert_eq!(first.items.len(), 2);
    let next = first.next.expect("more rows");
    let second = hier(&d, Some((Kind::Module, 0)), next, 2, &limits()).unwrap();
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
    let sub = hier(&d, Some((Kind::Instance, 2)), 0, 10, &limits()).unwrap();
    assert_eq!(
        sub.items
            .iter()
            .map(|e| e.name.as_str())
            .collect::<Vec<_>>(),
        ["leaf0"]
    );
    // a library cell has no children
    assert_eq!(
        hier(&d, Some((Kind::Instance, 0)), 0, 10, &limits())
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
        let e = hier(&d, parent, after, limit, &limits()).unwrap_err();
        assert_eq!(
            e.kind,
            ErrorKind::InvalidParams,
            "{parent:?} {after} {limit}"
        );
        assert!(
            [
                "live module or instance",
                "past the last row",
                "page size",
                "cursor does not belong"
            ]
            .iter()
            .any(|m| e.message.contains(m)),
            "{}",
            e.message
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
    let cell = MasterRef::LibCell(craft_core::id::LibCellId::new(0));
    t.add_inst(craft_db::ROOT_SCOPE, "instA", top, MasterRef::Module(sub_a))
        .unwrap();
    t.add_inst(craft_db::ROOT_SCOPE, "instB", top, MasterRef::Module(sub_b))
        .unwrap();
    for m in [sub_a, sub_b] {
        t.add_inst(craft_db::ROOT_SCOPE, "leaf", m, cell).unwrap();
        t.add_net(craft_db::ROOT_SCOPE, "w", m).unwrap();
    }
    if conflict {
        t.add_inst(craft_db::ROOT_SCOPE, "instA/leaf", top, cell)
            .unwrap();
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
        under: None,
        mode: Mode::Glob,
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

/// Instances named like the places a fuzzy search is typed for.
fn named(names: &[&str]) -> Design {
    let mut db = Db::new();
    let mut t = db.begin();
    t.set_libs(one_cell_libs()).unwrap();
    let top = t.add_module("top");
    t.set_top(Some(top)).unwrap();
    let cell = MasterRef::LibCell(craft_core::id::LibCellId::new(0));
    for n in names {
        t.add_inst(craft_db::ROOT_SCOPE, n, top, cell).unwrap();
    }
    let _ = t.commit("n");
    db.snapshot().design
}

fn fuzzy(text: &str, limit: usize) -> FindQuery<'_> {
    FindQuery {
        under: None,
        mode: Mode::Fuzzy,
        kinds: &[Kind::Instance],
        name: Some(text),
        after: None,
        limit,
        count: false,
        budget: 1_000_000,
    }
}

#[test]
fn fuzzy_ranks_matches_best_first_with_smart_case_and_positions() {
    let d = named(&["lsu_misc/x/web", "u_lsu/wb_q", "alu/x", "xlsuy", "xLSUy"]);
    // The characters in order anywhere; the match at the start of a word and after a `/` wins.
    let r = run(&d, &fuzzy("lsuwb", 5)).unwrap();
    let names: Vec<&str> = r.page.items.iter().map(|f| f.name.as_str()).collect();
    assert_eq!(names, ["u_lsu/wb_q", "lsu_misc/x/web"]);
    assert!(r.page.items[0].score > r.page.items[1].score);
    assert!(!r.cut);
}

#[test]
fn fuzzy_positions_and_cases() {
    let d = named(&["abc", "xlsuy", "xLSUy"]);
    let r = run(&d, &fuzzy("ac", 5)).unwrap();
    assert_eq!(r.page.items[0].name, "abc");
    assert_eq!(r.page.items[0].positions, [0, 2]);
    // A query without an upper-case letter ignores case; one with it does not.
    let low = run(&d, &fuzzy("lsu", 5)).unwrap();
    assert_eq!(low.page.items.len(), 2);
    let up = run(&d, &fuzzy("LSU", 5)).unwrap();
    assert_eq!(
        up.page
            .items
            .iter()
            .map(|f| f.name.as_str())
            .collect::<Vec<_>>(),
        ["xLSUy"]
    );
    // The bounded heap keeps the best `limit`.
    assert_eq!(run(&d, &fuzzy("l", 1)).unwrap().page.items.len(), 1);
    // A cursor is refused; a budget that cuts the walk is flagged, not an error.
    let mut q = fuzzy("a", 5);
    q.after = Some("inst:abc");
    let Err(FindError::Invalid(e)) = run(&d, &q) else {
        panic!("a fuzzy search with a cursor is refused");
    };
    assert_eq!(e.kind, ErrorKind::InvalidParams);
    assert!(e.message.contains("no cursor"), "{}", e.message);
    // `count` has no meaning for the best matches: refused, not ignored.
    let mut q = fuzzy("a", 5);
    q.count = true;
    let Err(FindError::Invalid(e)) = run(&d, &q) else {
        panic!("a fuzzy search with count is refused");
    };
    assert!(e.message.contains("no count"), "{}", e.message);
    let mut q = fuzzy("lsu", 5);
    q.budget = 4;
    let cut = run(&d, &q).unwrap();
    assert!(cut.cut);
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
                && e.message.contains("empty or too long")
        ));
    }
    let Err(FindError::Invalid(e)) = run(&d, &query(&[], None, Some("bogus"), 10)) else {
        panic!("a cursor that is not a reference is refused");
    };
    assert_eq!(e.kind, ErrorKind::InvalidParams);
    assert!(e.message.contains("reference"), "{}", e.message);
    let Err(FindError::Invalid(e)) = run(&d, &query(&[], None, None, 0)) else {
        panic!("a page of zero is refused");
    };
    assert!(e.message.contains("page size"), "{}", e.message);
    let mut tight = query(&[], Some("*0*"), None, 10);
    tight.budget = 3;
    let Err(FindError::Budget(m)) = run(&d, &tight) else {
        panic!("the budget refuses a walk");
    };
    assert!(m.contains("more than 3 keys"), "{m}");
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

/// top holds `instA` (module `subA`); `subA` holds `c` (module `C`); `C` holds `x` (module `D`);
/// `D` holds `y`. The module `U` is not instantiated and also holds an instance `c2` of `C`, and
/// `top` holds `i1` and `i2`, two instances of module `M` with one instance `l`.
fn shared() -> Design {
    let mut db = Db::new();
    let mut t = db.begin();
    t.set_libs(one_cell_libs()).unwrap();
    let top = t.add_module("top");
    let sub_a = t.add_module("subA");
    let c = t.add_module("C");
    let dm = t.add_module("D");
    let u = t.add_module("U");
    let m = t.add_module("M");
    t.set_top(Some(top)).unwrap();
    let cell = MasterRef::LibCell(craft_core::id::LibCellId::new(0));
    t.add_inst(craft_db::ROOT_SCOPE, "instA", top, MasterRef::Module(sub_a))
        .unwrap();
    t.add_inst(craft_db::ROOT_SCOPE, "c", sub_a, MasterRef::Module(c))
        .unwrap();
    t.add_inst(craft_db::ROOT_SCOPE, "x", c, MasterRef::Module(dm))
        .unwrap();
    t.add_inst(craft_db::ROOT_SCOPE, "y", dm, cell).unwrap();
    t.add_inst(craft_db::ROOT_SCOPE, "c2", u, MasterRef::Module(c))
        .unwrap();
    t.add_inst(craft_db::ROOT_SCOPE, "i1", top, MasterRef::Module(m))
        .unwrap();
    t.add_inst(craft_db::ROOT_SCOPE, "i2", top, MasterRef::Module(m))
        .unwrap();
    t.add_inst(craft_db::ROOT_SCOPE, "l", m, cell).unwrap();
    let _ = t.commit("s");
    db.snapshot().design
}

#[test]
fn a_module_with_a_parent_that_nothing_reaches_still_has_paths_below_it() {
    let d = shared();
    let idx = ObjectIndex::default();
    let b = idx.get(&d).unwrap();
    // `C` has a second parent, `U`, that the top module does not reach.
    let y = b.get(Kind::Instance, "instA/c/x/y").unwrap();
    assert_eq!(&*d.inst_name(y), "y");
    assert_eq!(b.path_of(3), Some("instA/c/x/"));
    assert_eq!(b.path_of(4), None, "U has no path");
    // A module instantiated twice has two keys with the same row.
    let l1 = b.get(Kind::Instance, "i1/l").unwrap();
    assert_eq!(l1, b.get(Kind::Instance, "i2/l").unwrap());
    // The canonical name of the row is the first path in byte order.
    assert_eq!(b.full_name(&d, Kind::Instance, l1), "i1/l");
    assert_eq!(b.full_name(&d, Kind::Instance, y), "instA/c/x/y");
}

#[test]
fn a_full_name_has_the_path_and_a_pin_is_instance_slash_pin() {
    let d = design();
    let idx = ObjectIndex::default();
    let b = idx.get(&d).unwrap();
    let leaf = b.get(Kind::Instance, "sub0/leaf0").unwrap();
    assert_eq!(b.full_name(&d, Kind::Instance, leaf), "sub0/leaf0");
    assert_eq!(b.full_name(&d, Kind::Pin, 0), "u0/a");
    assert_eq!(b.get(Kind::Pin, "u0/a").unwrap(), 0);
    assert_eq!(b.full_name(&d, Kind::Net, 1), "n1");
    assert_eq!(b.full_name(&d, Kind::Module, 1), "sub");
    // The children of the top module are the rows of the list, in row order.
    assert_eq!(b.children().of(0), &[0, 1, 2]);
    assert_eq!(b.children().of(1), &[3]);
    assert!(b.children().of(99).is_empty());
}

#[test]
fn a_name_two_objects_have_is_listed_for_a_pattern_and_never_split_by_a_page() {
    let c = hierarchical(true);
    let all = run(&c, &query(&[Kind::Instance], Some("*leaf*"), None, 10)).unwrap();
    assert_eq!(
        refs(&all),
        ["inst:instA/leaf", "inst:instA/leaf", "inst:instB/leaf"]
    );
    assert_ne!(all.page.items[0].id, all.page.items[1].id);
    let mut q = query(&[Kind::Instance], Some("*leaf*"), None, 10);
    q.count = true;
    assert_eq!(run(&c, &q).unwrap().count, Some(3));
    // A page of one holds both objects of the first key, and the cursor goes past them.
    let one = run(&c, &query(&[Kind::Instance], Some("*leaf*"), None, 1)).unwrap();
    assert_eq!(refs(&one), ["inst:instA/leaf", "inst:instA/leaf"]);
    let rest = run(
        &c,
        &query(&[Kind::Instance], Some("*leaf*"), one.next.as_deref(), 1),
    )
    .unwrap();
    assert_eq!(refs(&rest), ["inst:instB/leaf"]);
    // The whole name alone is still an error: a lookup needs one object.
    let Err(FindError::Invalid(e)) = run(&c, &query(&[], Some("instA/leaf"), None, 10)) else {
        panic!("ambiguous");
    };
    assert_eq!(e.kind, ErrorKind::Ambiguous);
    assert!(e.message.contains("instA/leaf"), "{}", e.message);
    // A fuzzy search finds both too.
    let f = run(&c, &fuzzy("leaf", 10)).unwrap();
    assert_eq!(f.page.items.len(), 3);
}

#[test]
fn a_pattern_that_needs_a_huge_automaton_is_refused_not_built() {
    let d = design();
    let mut name = String::from("*a");
    name.push_str(&"?".repeat(40));
    let Err(FindError::Invalid(e)) = run(&d, &query(&[], Some(&name), None, 10)) else {
        panic!("the pattern is refused");
    };
    assert_eq!(e.kind, ErrorKind::InvalidParams);
    assert!(e.message.contains("too complex"), "{}", e.message);
}

/// A database whose instance tree expands to 2^21 paths for one module, above the bound of 2^20.
/// Module `m0` holds two instances of `m1`, which holds two of `m2`, and so on.
fn deep_db() -> Db {
    let mut db = Db::new();
    let mut t = db.begin();
    t.set_libs(one_cell_libs()).unwrap();
    let mods: Vec<_> = (0..22).map(|i| t.add_module(&format!("m{i}"))).collect();
    t.set_top(Some(mods[0])).unwrap();
    for i in 0..21 {
        for k in 0..2 {
            t.add_inst(
                craft_db::ROOT_SCOPE,
                &format!("i{k}"),
                mods[i],
                MasterRef::Module(mods[i + 1]),
            )
            .unwrap();
        }
    }
    let _ = t.commit("deep");
    db
}

#[test]
fn an_instance_tree_that_expands_beyond_the_bound_is_an_index_error() {
    let d = deep_db().snapshot().design;
    let e = names::build(&d).unwrap_err();
    assert_eq!(e.kind, ErrorKind::Index);
    assert!(e.message.contains("paths"), "{}", e.message);
}

#[test]
fn the_commands_answer_an_index_that_cannot_be_built_with_its_code_and_cause() {
    use commands::{FindCmd, ObjectCmd};
    use craft_api::command::Command as _;
    let mut ctx = craft_kernel::Ctx::new(deep_db());
    for params in [
        serde_json::json!({}),
        serde_json::json!({"kind": "module", "id": 0, "include": "children"}),
        serde_json::json!({"ref": "inst:i0"}),
    ] {
        let e = ObjectCmd::default()
            .run(&mut ctx, serde_json::from_value(params).unwrap())
            .unwrap_err();
        assert_eq!(e.code().as_str(), "APP1419");
        assert!(e.message.contains("paths"), "{}", e.message);
    }
    let e = FindCmd::default()
        .run(
            &mut ctx,
            serde_json::from_value(serde_json::json!({"name": "i0"})).unwrap(),
        )
        .unwrap_err();
    assert_eq!(e.code().as_str(), "APP1419");
}

#[test]
fn fuzzy_positions_count_characters_not_graphemes() {
    // `e` and a combining accent are two characters (one grapheme): the viewer counts characters.
    let d = named(&["e\u{301}lsu_x", "\u{e9}lsu_y"]);
    let r = run(&d, &fuzzy("lsu", 5)).unwrap();
    let by_name = |n: &str| r.page.items.iter().find(|f| f.name == n).unwrap();
    assert_eq!(by_name("e\u{301}lsu_x").positions, [2, 3, 4]);
    assert_eq!(by_name("\u{e9}lsu_y").positions, [1, 2, 3]);
}

#[test]
fn a_session_keeps_the_indexes_of_its_snapshot() {
    let mut db = Db::new();
    let mut t = db.begin();
    t.set_libs(one_cell_libs()).unwrap();
    let top = t.add_module("top");
    t.set_top(Some(top)).unwrap();
    t.add_inst(
        craft_db::ROOT_SCOPE,
        "u0",
        top,
        MasterRef::LibCell(craft_core::id::LibCellId::new(0)),
    )
    .unwrap();
    let _ = t.commit("a");
    let snap = db.snapshot();
    let a = session::names(&db, &snap);
    let b = session::names(&db, &snap);
    assert!(
        std::sync::Arc::ptr_eq(&a, &b),
        "built once for one snapshot"
    );
    let (n1, n2) = (session::nets(&db, &snap), session::nets(&db, &snap));
    assert!(std::sync::Arc::ptr_eq(&n1, &n2));
    // A change of the design is a new epoch: a new index, which sees the change.
    let mut t = db.begin();
    t.add_inst(
        craft_db::ROOT_SCOPE,
        "u1",
        top,
        MasterRef::LibCell(craft_core::id::LibCellId::new(0)),
    )
    .unwrap();
    let _ = t.commit("b");
    let snap2 = db.snapshot();
    let c = session::names(&db, &snap2);
    assert!(!std::sync::Arc::ptr_eq(&a, &c));
    assert!(
        c.as_ref()
            .as_ref()
            .unwrap()
            .get(Kind::Instance, "u1")
            .is_ok()
    );
    // Another database does not take the slot's index.
    let other = Db::new();
    let osnap = other.snapshot();
    assert!(!std::sync::Arc::ptr_eq(&c, &session::names(&other, &osnap)));
}

/// 40000 instances `n0` ... `n39999`: more keys than two ranges.
fn big() -> Design {
    let names: Vec<String> = (0..40_000).map(|i| format!("n{i}")).collect();
    let refs: Vec<&str> = names.iter().map(String::as_str).collect();
    named(&refs)
}

#[test]
fn the_answers_are_the_same_at_one_thread_and_at_many() {
    let d = big();
    let built = names::build(&d).unwrap();
    assert!(built.splits() >= 2, "the index has several key ranges");
    let lim = limits();
    let asks: Vec<FindQuery<'_>> = vec![
        query(&[Kind::Instance], Some("*7*"), None, 50),
        query(&[Kind::Instance], Some("n1*9"), None, 1000),
        FindQuery {
            count: true,
            ..query(&[Kind::Instance], Some("*99*"), None, 10)
        },
        fuzzy("n12", 20),
        fuzzy("n3", 1000),
        FindQuery {
            budget: 20_000,
            ..fuzzy("n3", 20)
        },
        FindQuery {
            budget: 20_000,
            count: true,
            ..query(&[Kind::Instance], Some("*7*"), None, 50)
        },
    ];
    for q in &asks {
        let mut answers = Vec::new();
        for threads in [1, 2, 7] {
            let pool = rayon::ThreadPoolBuilder::new()
                .num_threads(threads)
                .build()
                .unwrap();
            answers.push(pool.install(|| find(&d, &built, q, &lim)));
        }
        assert!(
            answers.windows(2).all(|w| w[0] == w[1]),
            "{:?} differs by thread count",
            q.name
        );
    }
    // The answers are right: the first page of `*7*` in key order, and the count of `*99*`.
    let mut want: Vec<String> = (0..40_000).map(|i| format!("n{i}")).collect();
    want.sort();
    let sevens: Vec<&String> = want.iter().filter(|n| n.contains('7')).take(50).collect();
    let r = find(&d, &built, &asks[0], &lim).unwrap();
    assert_eq!(
        r.page.items.iter().map(|f| &f.name).collect::<Vec<_>>(),
        sevens
    );
    let counted = find(&d, &built, &asks[2], &lim).unwrap();
    assert_eq!(
        counted.count,
        Some(want.iter().filter(|n| n.contains("99")).count() as u64)
    );
    // The budget cuts the fuzzy search and refuses the glob, at any thread count.
    assert!(find(&d, &built, &asks[5], &lim).unwrap().cut);
    assert!(matches!(
        find(&d, &built, &asks[6], &lim),
        Err(FindError::Budget(_))
    ));
}
