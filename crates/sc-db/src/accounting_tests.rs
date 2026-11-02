use std::mem::size_of;
use std::sync::Arc;

use crate::accounting::{Accounting, AccountingError};
use crate::constraints::{
    Cmd, Constraint, Constraints, ObjSpec, PathSpec, RiseFall, SetupHold, SrcSpan,
};
use crate::libset::{LibSet, LoadedLib};
use crate::{Column, Design};

#[test]
fn fresh_layouts_cover_small_tiers_alignment_and_checked_limits() {
    use crate::accounting::{fresh_hash_map_layout, fresh_vec_layout};
    assert_eq!(fresh_vec_layout::<u64>(0).unwrap().size(), 0);
    assert_eq!(fresh_vec_layout::<u64>(17).unwrap().size(), 136);
    assert_eq!(
        fresh_vec_layout::<u64>(usize::MAX),
        Err(AccountingError::Overflow)
    );
    assert_eq!(fresh_hash_map_layout::<usize, u32>(0).unwrap().size(), 0);
    for (n, bytes) in [
        (1, 84),
        (3, 84),
        (4, 152),
        (7, 152),
        (8, 288),
        (14, 288),
        (15, 560),
        (16, 560),
        (28, 560),
        (29, 1104),
    ] {
        let layout = fresh_hash_map_layout::<usize, u32>(n).unwrap();
        assert_eq!(layout.size(), bytes);
        assert_eq!(layout.align(), 16);
    }
    assert_eq!(fresh_hash_map_layout::<(), u8>(1).unwrap().size(), 48);
    assert_eq!(fresh_hash_map_layout::<(), u16>(1).unwrap().size(), 40);
    assert_eq!(
        fresh_hash_map_layout::<usize, u32>(usize::MAX),
        Err(AccountingError::Overflow)
    );
    assert_eq!(
        fresh_hash_map_layout::<usize, [u8; 1024]>(isize::MAX as usize / 1024),
        Err(AccountingError::Overflow)
    );
}

#[test]
fn column_charges_reserved_capacity_and_shared_chunks() {
    let mut values = Vec::with_capacity(128);
    values.push(7u32);
    let column = Column::<u32>::from_chunks(vec![values]).unwrap();
    let clone = column.clone();
    assert!(column.shares_chunk_with(&clone, 0));
    let size = |c: &Column<u32>| {
        let mut a = Accounting::new(100);
        c.account_retained(&mut a).unwrap();
        a.bytes()
    };
    assert!(size(&column) >= 128 * size_of::<u32>());
    assert_eq!(size(&column), size(&clone));
}

#[test]
fn nested_constraint_capacities_are_charged() {
    let mut d = Design::new();
    let mut text = String::with_capacity(128);
    text.push('x');
    let mut through = Vec::with_capacity(9);
    through.push(vec![ObjSpec::Name {
        text,
        at: SrcSpan { start: 0, end: 1 },
    }]);
    d.constraints = Arc::new(Constraints {
        files: vec![],
        cmds: vec![Constraint {
            file: 0,
            at: SrcSpan { start: 0, end: 1 },
            cmd: Cmd::SetFalsePath {
                sh: SetupHold::Both,
                rf: RiseFall::Both,
                path: PathSpec {
                    from: vec![],
                    to: vec![],
                    through,
                },
            },
        }],
    });
    let with = d.retained_size(10_000).unwrap().core;
    let mut other = d.clone();
    let Cmd::SetFalsePath { path, .. } = &mut Arc::make_mut(&mut other.constraints).cmds[0].cmd
    else {
        unreachable!()
    };
    path.through = vec![];
    let without = other.retained_size(10_000).unwrap().core;
    assert!(with >= without + 128 + 9 * size_of::<Vec<ObjSpec>>());
}

#[test]
fn library_capacity_is_separate_and_fully_charged() {
    let mut lib = crate::libset::testlib::tiny("lib", &["cell"], &[]);
    lib.masters[0].name.reserve(200);
    let reserved = lib.masters[0].name.capacity();
    let mut d = Design::new();
    d.libs = Some(Arc::new(LibSet {
        corner: "tt".into(),
        libs: vec![LoadedLib {
            path: "lib".into(),
            digest: [0; 32],
            library: Arc::new(lib),
        }],
    }));
    let size = d.retained_size(10_000).unwrap();
    assert!(size.library >= reserved + size_of::<crate::library::Library>());
    assert_eq!(size, d.clone().retained_size(10_000).unwrap());
    assert_eq!(Design::new().retained_size(10_000).unwrap().library, 0);
}

#[test]
fn accounting_refuses_overflow_and_work_exhaustion() {
    let mut a = Accounting::new(2);
    a.add(usize::MAX).unwrap();
    assert_eq!(a.add(1), Err(AccountingError::Overflow));
    assert_eq!(
        Design::new().retained_size(0),
        Err(AccountingError::WorkLimit)
    );
}

#[test]
fn timing_tables_charge_shared_backing_for_each_arc() {
    use crate::library::{ArcKind, Nldm, Sense, Table, TimingArc};
    let mut lib = crate::libset::testlib::tiny("lib", &["cell"], &[]);
    let table = Table {
        var_1: None,
        index_1: Vec::with_capacity(17),
        var_2: None,
        index_2: Vec::with_capacity(19),
        values: Vec::with_capacity(23),
    };
    let tables = Arc::new(Nldm {
        cell_rise: Some(table),
        ..Nldm::default()
    });
    let arc = TimingArc {
        from: 0,
        to: 0,
        kind: ArcKind::Combinational,
        sense: Sense::Positive,
        when: None,
        tables,
        fit: None,
    };
    lib.masters[0].arcs.push(arc.clone());
    let mut d = Design::new();
    d.libs = Some(Arc::new(LibSet {
        corner: "tt".into(),
        libs: vec![LoadedLib {
            path: "lib".into(),
            digest: [0; 32],
            library: Arc::new(lib),
        }],
    }));
    let before = d.retained_size(10_000).unwrap().library;
    let set = Arc::make_mut(d.libs.as_mut().unwrap());
    Arc::make_mut(&mut set.libs[0].library).masters[0]
        .arcs
        .push(arc);
    let after = d.retained_size(10_000).unwrap().library;
    assert!(after >= before + (17 + 19 + 23) * size_of::<f64>());
}

#[test]
fn unsupported_compiler_layout_is_refused() {
    let design = Design::new();
    assert_eq!(
        design.retained_size_with_layout(10_000, false),
        Err(AccountingError::UnsupportedLayout)
    );
    assert!(design.retained_size_with_layout(10_000, true).is_ok());
    let version = "rustc 1.99.0\ncommit-hash: b940084d7eb6a299eb4bfeb8e34901bc051e7ac4\n";
    assert!(crate::layout_identity::supported_compiler(
        version,
        "aarch64-apple-darwin"
    ));
    assert!(!crate::layout_identity::supported_compiler(
        "commit-hash: different",
        "aarch64-apple-darwin"
    ));
    assert!(!crate::layout_identity::supported_compiler(
        version,
        "unknown-target"
    ));
}

// A missed capacity update after COW, replacement or truncation must undercharge.
#[test]
fn cached_column_bound_covers_each_mutation() {
    let mut first = Vec::with_capacity(30);
    first.extend([1u32, 2, 3, 4]);
    let mut c = Column::<u32, 4, 2>::from_chunks(vec![first, vec![5, 6, 7, 8], vec![9]]).unwrap();
    let check = |c: &Column<u32, 4, 2>| {
        let mut reference = Accounting::new(100);
        c.account_retained(&mut reference).unwrap();
        assert!(c.cached_retained_size().unwrap() >= reference.bytes());
    };
    check(&c);
    let old = c.clone();
    c.set(0, 42);
    check(&c);
    check(&old);
    let mut replacement = Vec::with_capacity(80);
    replacement.extend([10, 11, 12, 13]);
    c.replace_chunk(1, Arc::new(replacement)).unwrap();
    check(&c);
    c.push(14);
    check(&c);
    c.truncate(3);
    check(&c);
    c.truncate(0);
    check(&c);
}

// A stale bound after undo or redo must not cover a different snapshot.
#[test]
fn current_handle_bound_tracks_commit_undo_and_redo() {
    let mut db = crate::Db::new();
    db.configure_view_accounting(100_000);
    let check = |db: &crate::Db| {
        let bound = db.view_bound().unwrap();
        let snapshot = db.capture_view();
        let reference = snapshot.retained_size(100_000).unwrap();
        assert!(bound.core >= reference.core);
        assert!(bound.library >= reference.library);
    };
    check(&db);
    let old = db.capture_view();
    let mut txn = db.begin();
    txn.add_module("a name that requires retained storage");
    let _ = txn.commit("module");
    check(&db);
    assert!(!Arc::ptr_eq(&old, &db.capture_view()));
    db.undo().unwrap();
    check(&db);
    db.redo().unwrap();
    check(&db);
}

// Certificates must follow nested values across history, including their capacity.
#[test]
fn nested_certificates_follow_history_versions() {
    let mut db = crate::Db::new();
    db.configure_view_accounting(100_000);
    let check = |db: &crate::Db| {
        let bound = db.view_bound().unwrap();
        let actual = db.capture_view().retained_size(100_000).unwrap();
        assert!(bound.core >= actual.core, "{bound:?} < {actual:?}");
        assert!(bound.library >= actual.library, "{bound:?} < {actual:?}");
    };
    let mut lib = crate::libset::testlib::tiny("lib", &["cell"], &[]);
    lib.masters[0].name.reserve(300);
    let mut txn = db.begin();
    txn.set_libs(LibSet {
        corner: "tt".into(),
        libs: vec![LoadedLib {
            path: "lib".into(),
            digest: [0; 32],
            library: Arc::new(lib),
        }],
    })
    .unwrap();
    let _ = txn.commit("library");
    check(&db);
    let mut txn = db.begin();
    txn.add_constraints(&"x".repeat(400), vec![]).unwrap();
    let _ = txn.commit("constraints");
    check(&db);
    db.undo().unwrap();
    check(&db);
    db.undo().unwrap();
    check(&db);
    db.redo().unwrap();
    check(&db);
    db.redo().unwrap();
    check(&db);
}

#[test]
fn certification_limit_refuses_views_without_rejecting_mutation() {
    let mut db = crate::Db::new();
    assert_eq!(db.view_bound(), Err(AccountingError::Unconfigured));
    db.configure_view_accounting(1);
    assert_eq!(db.view_bound(), Err(AccountingError::WorkLimit));
    let mut txn = db.begin();
    txn.add_constraints("valid.sdc", vec![]).unwrap();
    let _ = txn.commit("constraints");
    assert_eq!(db.view_bound(), Err(AccountingError::WorkLimit));
    db.configure_view_accounting(100_000);
    assert!(db.view_bound().is_ok());
    db.undo().unwrap();
    assert!(db.view_bound().is_ok());
    db.redo().unwrap();
    assert!(db.view_bound().is_ok());
}

#[test]
fn btree_bound_includes_padding_before_internal_edges() {
    #[repr(align(256))]
    #[derive(Eq, PartialEq, Ord, PartialOrd)]
    struct Aligned(u8);
    #[repr(C)]
    struct Leaf {
        parent: usize,
        parent_index: u16,
        len: u16,
        keys: [std::mem::MaybeUninit<Aligned>; 11],
        values: [std::mem::MaybeUninit<u8>; 11],
    }
    #[repr(C)]
    struct Internal {
        leaf: Leaf,
        edges: [usize; 12],
    }
    let map = std::collections::BTreeMap::<Aligned, u8>::new();
    let mut a = Accounting::new(10);
    a.btree_map(&map).unwrap();
    assert!(a.bytes() >= size_of::<Internal>());
}

#[test]
fn route_columns_charge_their_actual_backing_in_both_walkers() {
    let mut seed = Design::new();
    seed.segs.push_tombstone();
    seed.vias.push_tombstone();
    seed.via_defs.push_tombstone();
    seed.gcell_grid.push_tombstone();
    let sizes = |d: &Design| {
        let full = d.retained_size(100_000).unwrap().core;
        let nested = crate::accounting::NestedCertificate::new(d, Some(100_000));
        let cached = d.cached_snapshot_bound(Ok(0), &nested).unwrap().core;
        [full, cached]
    };
    let before = sizes(&seed);
    macro_rules! column {
        ($table:ident, $field:ident) => {{
            let mut d = seed.clone();
            let mut old = Accounting::new(100);
            d.$table.$field.account_retained(&mut old).unwrap();
            let mut values = Vec::with_capacity(32_768);
            values.push(d.$table.$field.get(0).clone());
            d.$table.$field = Column::from_chunks(vec![values]).unwrap();
            let mut new = Accounting::new(100);
            d.$table.$field.account_retained(&mut new).unwrap();
            let delta = new.bytes() - old.bytes();
            assert!(delta > 0);
            for (after, before) in sizes(&d).into_iter().zip(before) {
                assert!(
                    after >= before + delta,
                    "{}.{}: {after} < {before} + {delta}",
                    stringify!($table),
                    stringify!($field)
                );
            }
        }};
    }
    column!(segs, ext_a);
    column!(segs, ext_b);
    column!(segs, kind);
    column!(segs, status);
    column!(segs, shape);
    column!(segs, form);
    column!(vias, net);
    column!(vias, via);
    column!(vias, at);
    column!(vias, orient);
    column!(vias, kind);
    column!(vias, status);
    column!(vias, shape);
    column!(vias, alive);
    column!(via_defs, name);
    column!(via_defs, bottom);
    column!(via_defs, cut);
    column!(via_defs, top);
    column!(via_defs, rects);
    column!(via_defs, generated);
    column!(via_defs, params);
    column!(via_defs, alive);
    column!(gcell_grid, axis);
    column!(gcell_grid, start);
    column!(gcell_grid, count);
    column!(gcell_grid, step);
    column!(gcell_grid, alive);
}

#[test]
fn via_definition_nested_shape_storage_is_charged() {
    let mut d = Design::new();
    d.via_defs.push_tombstone();
    let before = d.retained_size(100_000).unwrap().core;
    let shapes = vec![
        (
            sc_core::id::LayerId::new(0),
            sc_core::geom::Rect::new(
                sc_core::geom::Point::default(),
                sc_core::geom::Point::default()
            )
        );
        32_768
    ];
    let minimum = shapes.len() * size_of::<(sc_core::id::LayerId, sc_core::geom::Rect)>();
    d.via_defs.rects.set(0, shapes.into());
    let after = d.retained_size(100_000).unwrap().core;
    assert!(after >= before + minimum, "{after} < {before} + {minimum}");
}

#[test]
#[allow(
    clippy::too_many_lines,
    reason = "exercise each nested routing and master owner"
)]
fn routing_library_and_master_nested_capacity_is_charged() {
    use crate::library::route::{
        LayerRules, SpacingTable, TwoWidthsRow, ViaDef, ViaParams, ViaRule,
    };
    use sc_core::geom::Point;
    use sc_core::id::LayerId;
    fn retained(lib: crate::library::Library) -> usize {
        let d = Design {
            libs: Some(Arc::new(LibSet {
                corner: "tt".into(),
                libs: vec![LoadedLib {
                    path: "lib".into(),
                    digest: [0; 32],
                    library: Arc::new(lib),
                }],
            })),
            ..Design::new()
        };
        let measured = d.retained_size(100_000).unwrap().library;
        let certificate =
            crate::accounting::certify_library(d.libs.as_deref(), Some(100_000)).unwrap();
        assert_eq!(measured, certificate);
        measured
    }
    fn capacity<T>(v: &Vec<T>) -> usize {
        v.capacity() * size_of::<T>()
    }
    let layer = LayerId::new(0);
    let mut seed = crate::libset::testlib::tiny("lib", &["cell"], &[]);
    seed.route.vias.push(ViaDef {
        name: "via".into(),
        default: false,
        bottom: layer,
        cut: layer,
        top: layer,
        shapes: vec![],
        r_kohm: None,
        generated: Some(ViaParams {
            rule: "rule".into(),
            cut_size: Point::default(),
            cut_spacing: Point::default(),
            enc_bottom: Point::default(),
            enc_top: Point::default(),
            rows: 1,
            cols: 1,
            origin: Point::default(),
            offset_bottom: Point::default(),
            offset_top: Point::default(),
            pattern: Some("pattern".into()),
        }),
    });
    seed.route.via_rules.push(ViaRule {
        name: "rule".into(),
        generate: false,
        default: false,
        layers: vec![],
        vias: vec![],
    });
    seed.route.layers.push(LayerRules::default());
    seed.masters[0].buses.push(crate::library::MasterBus {
        name: "bus".into(),
        pins: vec![],
    });
    macro_rules! vector {
        ($($path:tt)+) => {{
            let mut lib = seed.clone();
            let before = retained(lib.clone());
            let old = capacity(&lib.$($path)+);
            lib.$($path)+.reserve(32_768);
            let added = capacity(&lib.$($path)+) - old;
            assert!(retained(lib) >= before + added, stringify!($($path)+));
        }};
    }
    macro_rules! string {
        ($($path:tt)+) => {{
            let mut lib = seed.clone();
            let before = retained(lib.clone());
            let old = lib.$($path)+.capacity();
            lib.$($path)+.reserve(32_768);
            let added = lib.$($path)+.capacity() - old;
            assert!(retained(lib) >= before + added, stringify!($($path)+));
        }};
    }
    vector!(route.vias);
    vector!(route.via_rules);
    vector!(route.layers);
    vector!(route.vias[0].shapes);
    vector!(route.via_rules[0].layers);
    vector!(route.via_rules[0].vias);
    vector!(route.layers[0].spacing);
    vector!(route.layers[0].spacing_tables);
    vector!(route.layers[0].min_step);
    vector!(route.layers[0].min_enclosed_area);
    vector!(route.layers[0].enclosure);
    vector!(masters[0].special);
    vector!(masters[0].buses);
    vector!(masters[0].buses[0].pins);
    string!(route.vias[0].name);
    string!(route.via_rules[0].name);
    string!(masters[0].buses[0].name);
    {
        let mut lib = seed.clone();
        let before = retained(lib.clone());
        let p = lib.route.vias[0].generated.as_mut().unwrap();
        let old = p.rule.capacity() + p.pattern.as_ref().unwrap().capacity();
        p.rule.reserve(32_768);
        p.pattern.as_mut().unwrap().reserve(32_768);
        let added = p.rule.capacity() + p.pattern.as_ref().unwrap().capacity() - old;
        assert!(retained(lib) >= before + added);
    }
    for mut table in [
        SpacingTable::ParallelRunLength {
            lengths: vec![],
            widths: vec![],
            spacing: vec![],
        },
        SpacingTable::TwoWidths {
            rows: vec![TwoWidthsRow {
                width: 1,
                prl: None,
                spacing: vec![],
            }],
        },
        SpacingTable::Influence { rows: vec![] },
        SpacingTable::Orthogonal { rows: vec![] },
    ] {
        let mut lib = seed.clone();
        lib.route.layers[0].spacing_tables.push(table.clone());
        let before = retained(lib);
        let added = match &mut table {
            SpacingTable::ParallelRunLength {
                lengths,
                widths,
                spacing,
            } => {
                lengths.reserve(32_768);
                widths.reserve(32_768);
                spacing.reserve(32_768);
                capacity(lengths) + capacity(widths) + capacity(spacing)
            }
            SpacingTable::TwoWidths { rows } => {
                let old = capacity(rows);
                rows.reserve(32_768);
                rows[0].spacing.reserve(32_768);
                capacity(rows) - old + capacity(&rows[0].spacing)
            }
            SpacingTable::Influence { rows } => {
                rows.reserve(32_768);
                capacity(rows)
            }
            SpacingTable::Orthogonal { rows } => {
                rows.reserve(32_768);
                capacity(rows)
            }
        };
        let mut lib = seed.clone();
        lib.route.layers[0].spacing_tables.push(table);
        assert!(retained(lib) >= before + added);
    }
}

#[test]
fn appending_a_via_definition_accounts_only_new_payload_owners() {
    use sc_core::geom::{Point, Rect};
    use sc_core::id::LayerId;
    let shapes = || {
        vec![(
            LayerId::new(1),
            Rect::new(Point::default(), Point { x: 2, y: 2 }),
        )]
    };
    for existing in [32, 128] {
        let mut db = crate::Db::new();
        db.configure_view_accounting(100_000);
        let mut txn = db.begin();
        for i in 0..existing {
            txn.add_via_def(
                &format!("v{i}"),
                LayerId::new(0),
                LayerId::new(1),
                LayerId::new(2),
                shapes(),
                None,
            )
            .unwrap();
        }
        let _ = txn.commit("existing definitions");
        crate::accounting::take_via_rect_visits();
        let mut txn = db.begin();
        txn.add_via_def(
            "last",
            LayerId::new(0),
            LayerId::new(1),
            LayerId::new(2),
            shapes(),
            None,
        )
        .unwrap();
        let _ = txn.commit("one definition");
        assert_eq!(
            crate::accounting::take_via_rect_visits(),
            1,
            "existing={existing}"
        );
        let check = |db: &crate::Db| {
            let bound = db.view_bound().unwrap();
            let actual = db.capture_view().retained_size(100_000).unwrap();
            assert!(bound.core >= actual.core, "{bound:?} < {actual:?}");
        };
        check(&db);
        crate::accounting::take_via_rect_visits();
        db.undo().unwrap();
        db.redo().unwrap();
        assert_eq!(crate::accounting::take_via_rect_visits(), 0);
        check(&db);
    }
}

#[test]
fn appended_via_certificates_keep_tombstone_owners_and_refusal_semantics() {
    use crate::accounting::{certify_appended_via_rects, certify_via_rects, take_via_rect_visits};
    use sc_core::geom::{Point, Rect};
    use sc_core::id::LayerId;
    let mut db = crate::Db::new();
    db.configure_view_accounting(100_000);
    let add = |txn: &mut crate::Txn<'_>, name: &str| {
        txn.add_via_def(
            name,
            LayerId::new(0),
            LayerId::new(1),
            LayerId::new(2),
            vec![(
                LayerId::new(1),
                Rect::new(Point::default(), Point { x: 2, y: 2 }),
            )],
            None,
        )
        .unwrap()
    };
    let reserved = add(&mut db.begin(), "dropped");
    take_via_rect_visits();
    let mut txn = db.begin();
    let added = add(&mut txn, "accepted");
    let _ = txn.commit("definition after dropped reservation");
    assert!(added.raw() > reserved.raw());
    assert_eq!(take_via_rect_visits(), 2);
    let snapshot = db.capture_view();
    let vias = &snapshot.design.via_defs;
    let full = certify_via_rects(vias, Some(2)).unwrap();
    let mut first = crate::ViaDefTable::default();
    first.push_tombstone();
    let prefix = certify_via_rects(&first, Some(2));
    assert_eq!(
        certify_appended_via_rects(prefix.clone(), vias, 1, Some(2)),
        Ok(full)
    );
    assert_eq!(
        certify_appended_via_rects(prefix.clone(), vias, 1, Some(1)),
        Err(AccountingError::WorkLimit)
    );
    assert_eq!(
        certify_appended_via_rects(prefix, vias, 1, None),
        Err(AccountingError::Unconfigured)
    );
    assert_eq!(
        certify_appended_via_rects(Ok(usize::MAX), vias, 1, Some(2)),
        Err(AccountingError::Overflow)
    );
    let bound = db.view_bound().unwrap();
    let actual = snapshot.retained_size(100_000).unwrap();
    assert!(bound.core >= actual.core, "{bound:?} < {actual:?}");
}

fn assert_second_clock_function_backing_is_charged(clock: crate::library::Function) {
    use crate::library::{Function, SeqKind, Sequential};
    fn bytes(lib: &Arc<crate::library::Library>) -> usize {
        let design = Design {
            libs: Some(Arc::new(LibSet {
                corner: "tt".into(),
                libs: vec![LoadedLib {
                    path: "lib".into(),
                    digest: [0; 32],
                    library: Arc::clone(lib),
                }],
            })),
            ..Design::new()
        };
        let full = design.retained_size(100_000).unwrap().library;
        let cached =
            crate::accounting::certify_library(design.libs.as_deref(), Some(100_000)).unwrap();
        assert_eq!(full, cached);
        full
    }
    let constant = || Function::TruthTable {
        vars: Vec::new(),
        bits: 0,
    };
    let mut library = crate::libset::testlib::tiny("lib", &["cell"], &[]);
    library.masters[0].seq = Some(Sequential {
        kind: SeqKind::Flop,
        clocked_on: Some(constant()),
        next_state: Some(constant()),
        clear: None,
        preset: None,
        clocked_on_also: Some(clock),
        clock_gate: None,
    });
    let mut library = Arc::new(library);
    let before = bytes(&library);
    let clock = Arc::get_mut(&mut library).unwrap().masters[0]
        .seq
        .as_mut()
        .unwrap()
        .clocked_on_also
        .as_mut()
        .unwrap();
    let added = match clock {
        Function::TruthTable { vars, .. } => {
            vars.reserve(32_768);
            vars.capacity() * size_of::<crate::library::FnVar>()
        }
        Function::Aig(graph) => {
            graph.vars.reserve(32_768);
            graph.ands.reserve(32_768);
            graph.vars.capacity() * size_of::<crate::library::FnVar>()
                + graph.ands.capacity() * size_of::<[u32; 2]>()
        }
    };
    let after = bytes(&library);
    assert!(
        after >= before + added,
        "{before} -> {after}, missing {added} second-clock bytes"
    );
}

#[test]
fn second_clock_truth_table_storage_is_charged() {
    assert_second_clock_function_backing_is_charged(crate::library::Function::TruthTable {
        vars: Vec::new(),
        bits: 0,
    });
}

#[test]
fn second_clock_aig_storage_is_charged() {
    assert_second_clock_function_backing_is_charged(crate::library::Function::Aig(
        crate::library::Aig {
            vars: Vec::new(),
            ands: Vec::new(),
            output: 0,
        },
    ));
}
