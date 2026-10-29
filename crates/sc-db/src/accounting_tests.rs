use std::mem::size_of;
use std::sync::Arc;

use crate::accounting::{Accounting, AccountingError};
use crate::constraints::{
    Cmd, Constraint, Constraints, ObjSpec, PathSpec, RiseFall, SetupHold, SrcSpan,
};
use crate::libset::{LibSet, LoadedLib};
use crate::{Column, Design};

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
