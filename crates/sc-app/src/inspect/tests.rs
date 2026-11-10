use sc_core::geom::{Orient, Point};
use sc_db::{Db, Design, MasterRef, PlaceStatus};

use super::*;

/// top: nets n0, n1; instances u0, u1 (library cell, 460 x 2720), sub0 (module `sub`);
/// module `sub` holds the instance leaf0. Pins u0.a -> n0, u1.a -> n0, u1.b -> n1.
fn design() -> Design {
    let mut db = Db::new();
    let mut t = db.begin();
    let libs = {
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
    };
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

#[test]
fn search_finds_instances_then_nets_and_pages() {
    let d = design();
    let r = search(&d, "u", 0, 10, &limits()).unwrap();
    assert_eq!(
        r.items
            .iter()
            .map(|e| (e.kind, e.name.as_str()))
            .collect::<Vec<_>>(),
        [
            (Kind::Instance, "u0"),
            (Kind::Instance, "u1"),
            (Kind::Instance, "sub0")
        ]
    );
    let r = search(&d, "n", 0, 10, &limits()).unwrap();
    assert_eq!(
        r.items.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(),
        ["n0", "n1"]
    );
    // case sensitive
    assert_eq!(search(&d, "U", 0, 10, &limits()).unwrap().items, []);
    let first = search(&d, "0", 0, 1, &limits()).unwrap();
    assert_eq!(first.items[0].name, "u0");
    let second = search(&d, "0", first.next.unwrap(), 1, &limits()).unwrap();
    assert_eq!(second.items[0].name, "sub0");
    let third = search(&d, "0", second.next.unwrap(), 5, &limits()).unwrap();
    assert_eq!(
        third
            .items
            .iter()
            .map(|e| e.name.as_str())
            .collect::<Vec<_>>(),
        ["leaf0", "n0"]
    );
    assert!(third.next.is_none());
    for needle in ["", &"x".repeat(5000)] {
        assert_eq!(
            search(&d, needle, 0, 10, &limits()).unwrap_err().kind,
            ErrorKind::InvalidParams
        );
    }
    assert_eq!(
        search(&d, "u", u64::MAX, 10, &limits()).unwrap_err().kind,
        ErrorKind::InvalidParams
    );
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
