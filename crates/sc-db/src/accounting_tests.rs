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
