//! Scenarios: the pairs of a corner and a mode that timing is done for, and the checks each
//! covers.

use crate::constraints::{Constraints, DEFAULT_MODE};
use crate::corners::Corner;
use crate::error::DbError;

/// One scenario: a corner (by name), a mode (by name) and the checks it covers.
///
/// A design with no declared scenario has one implicit scenario: corner 0, the mode
/// [`DEFAULT_MODE`] (or the only mode when the constraints have one other mode), setup and hold.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScenarioDef {
    /// The name of the scenario. Unique in a design, not empty.
    pub name: String,
    /// The name of a corner of the design.
    pub corner: String,
    /// The name of a mode of the constraints, or [`DEFAULT_MODE`] when there are no constraint
    /// files.
    pub mode: String,
    /// Whether the scenario covers setup checks (the late side).
    pub setup: bool,
    /// Whether the scenario covers hold checks (the early side).
    pub hold: bool,
}

/// The scenarios the timer analyses: `defs` as declared, or the one implicit scenario when
/// none are declared.
///
/// The implicit scenario has the name `default`, corner 0, the only mode of the constraints
/// (`default` when they have none or more than one), setup and hold.
#[must_use]
pub fn effective(
    defs: &[ScenarioDef],
    corners: &[Corner],
    constraints: &Constraints,
) -> Vec<ScenarioDef> {
    if !defs.is_empty() {
        return defs.to_vec();
    }
    let modes = constraints.modes();
    let mode = match modes.as_slice() {
        [only] => (*only).to_owned(),
        _ => DEFAULT_MODE.to_owned(),
    };
    vec![ScenarioDef {
        name: DEFAULT_MODE.to_owned(),
        corner: corners.first().map_or_else(String::new, |c| c.name.clone()),
        mode,
        setup: true,
        hold: true,
    }]
}

/// The constraints the timer of the design reads: the files of the mode of its scenarios (the
/// timer times one mode), or all files when the constraints have at most one mode. The mode is
/// that of the first scenario, declared or implicit.
#[must_use]
pub fn timed_constraints(d: &crate::design::Design) -> std::borrow::Cow<'_, Constraints> {
    if d.constraints.modes().len() <= 1 {
        return std::borrow::Cow::Borrowed(&*d.constraints);
    }
    match timed_mode(d) {
        Some(mode) => std::borrow::Cow::Owned(d.constraints.of_mode(&mode)),
        None => std::borrow::Cow::Borrowed(&*d.constraints),
    }
}

/// The mode of [`timed_constraints`]: that of the first scenario, declared or implicit.
#[must_use]
pub fn timed_mode(d: &crate::design::Design) -> Option<String> {
    effective(&d.scenarios, &d.corners, &d.constraints)
        .into_iter()
        .next()
        .map(|s| s.mode)
}

/// Checks `defs` against the corners and the constraints: every name is not empty and unique,
/// every corner is a corner of the design, every mode is a mode of the constraints (or
/// [`DEFAULT_MODE`] when the constraints have no file) and every scenario covers a check.
///
/// # Errors
/// The first problem, in declaration order: [`DbError::EmptyScenarioName`],
/// [`DbError::DuplicateScenario`], [`DbError::UnknownScenarioCorner`],
/// [`DbError::UnknownScenarioMode`] or [`DbError::ScenarioWithoutChecks`].
pub fn check(
    defs: &[ScenarioDef],
    corners: &[Corner],
    constraints: &Constraints,
) -> Result<(), DbError> {
    let modes = constraints.modes();
    for (i, s) in defs.iter().enumerate() {
        if s.name.is_empty() {
            return Err(DbError::EmptyScenarioName);
        }
        if defs[..i].iter().any(|p| p.name == s.name) {
            return Err(DbError::DuplicateScenario(s.name.clone()));
        }
        if !corners.iter().any(|c| c.name == s.corner) {
            return Err(DbError::UnknownScenarioCorner {
                scenario: s.name.clone(),
                corner: s.corner.clone(),
            });
        }
        let known = if modes.is_empty() {
            s.mode == DEFAULT_MODE
        } else {
            modes.contains(&s.mode.as_str())
        };
        if !known {
            return Err(DbError::UnknownScenarioMode {
                scenario: s.name.clone(),
                mode: s.mode.clone(),
                known: modes.iter().map(|m| (*m).to_owned()).collect(),
            });
        }
        if !s.setup && !s.hold {
            return Err(DbError::ScenarioWithoutChecks(s.name.clone()));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::journal::Op;
    use crate::libset::LibSet;
    use crate::libset::testlib::{tiny, write_lib};
    use crate::{Db, DbError};
    use craft_api::diag::Diagnostic;

    fn def(name: &str, corner: &str, mode: &str, setup: bool, hold: bool) -> ScenarioDef {
        ScenarioDef {
            name: name.into(),
            corner: corner.into(),
            mode: mode.into(),
            setup,
            hold,
        }
    }

    /// Corners `tt` and `ss`; constraint files `a.sdc` in `func` and `b.sdc` in `scan`.
    fn db(dir: &std::path::Path) -> Db {
        let lib = |name: &str| {
            let p = write_lib(
                dir,
                &format!("{name}.sclib"),
                &tiny("l", &["AND"], &["met1"]),
            );
            LibSet::load(name, &[p]).unwrap()
        };
        let mut db = Db::new();
        let mut t = db.begin();
        t.set_libs(lib("tt")).unwrap();
        t.add_corner("ss", "ss", lib("ss")).unwrap();
        for (file, mode) in [("a.sdc", "func"), ("b.sdc", "scan")] {
            t.add_constraints(file, mode, vec![]).unwrap();
        }
        let _ = t.commit("setup");
        db
    }

    fn code(e: DbError) -> (String, String) {
        let d = Diagnostic::from(e);
        (d.code().as_str().to_owned(), d.message)
    }

    #[test]
    fn unknown_corner_is_an_error_at_declaration() {
        let tmp = tempfile::tempdir().unwrap();
        let mut db = db(tmp.path());
        let epoch = db.snapshot().epoch;
        let mut t = db.begin();
        let e = t
            .set_scenarios(vec![
                def("ok", "tt", "func", true, true),
                def("bad", "ff", "func", true, true),
            ])
            .unwrap_err();
        let (c, m) = code(e);
        assert_eq!(c, "DB0215");
        assert!(m.contains("bad") && m.contains("ff"), "{m}");
        drop(t);
        assert_eq!(db.snapshot().epoch, epoch);
        assert_eq!(db.snapshot().design.scenarios, Vec::new());
    }

    #[test]
    fn unknown_mode_is_an_error_at_declaration() {
        let tmp = tempfile::tempdir().unwrap();
        let mut db = db(tmp.path());
        let mut t = db.begin();
        // `default` has no file here, so it is unknown too.
        for mode in ["test", "default"] {
            let e = t
                .set_scenarios(vec![def("s", "tt", mode, true, true)])
                .unwrap_err();
            let (c, m) = code(e);
            assert_eq!(c, "DB0216");
            assert!(m.contains(mode) && m.contains("func, scan"), "{m}");
        }
    }

    #[test]
    fn repeated_name() {
        let tmp = tempfile::tempdir().unwrap();
        let mut db = db(tmp.path());
        let mut t = db.begin();
        let e = t
            .set_scenarios(vec![
                def("s", "tt", "func", true, false),
                def("s", "ss", "scan", false, true),
            ])
            .unwrap_err();
        let (c, m) = code(e);
        assert_eq!(c, "DB0217");
        assert!(m.contains("scenario s"), "{m}");
    }

    #[test]
    fn empty_name_and_no_checks() {
        let tmp = tempfile::tempdir().unwrap();
        let mut db = db(tmp.path());
        let mut t = db.begin();
        let e = t
            .set_scenarios(vec![def("", "tt", "func", true, true)])
            .unwrap_err();
        assert_eq!(code(e).0, "DB0218");
        let e = t
            .set_scenarios(vec![def("s", "tt", "func", false, false)])
            .unwrap_err();
        let (c, m) = code(e);
        assert_eq!(c, "DB0219");
        assert!(m.contains('s'), "{m}");
    }

    #[test]
    fn replacing_the_constraints_keeps_every_scenario_in_a_mode_of_the_new_set() {
        let tmp = tempfile::tempdir().unwrap();
        let mut db = db(tmp.path());
        let mut txn = db.begin();
        txn.set_scenarios(vec![def("a", "ss", "scan", true, true)])
            .unwrap();
        let _ = txn.commit("scenarios");
        let mut txn = db.begin();
        let e = txn.set_constraints("n.sdc", "func", vec![]).unwrap_err();
        let (num, text) = code(e);
        assert_eq!(num, "DB0233");
        assert!(text.contains("scan") && text.contains("n.sdc"), "{text}");
        txn.set_constraints("n.sdc", "scan", vec![]).unwrap();
        let _ = txn.commit("replace");
        let design = db.snapshot().design.clone();
        assert_eq!(design.constraints.files, ["n.sdc"]);
        assert_eq!(design.constraints.file_modes, ["scan"]);
        let group = db.history().last().unwrap();
        assert!(matches!(
            group.ops.as_slice(),
            [Op::SetConstraints { count: 0 }]
        ));
        assert!(group.dirty().constraints);
    }

    #[test]
    fn none_declared_is_one_implicit_scenario() {
        let tmp = tempfile::tempdir().unwrap();
        let mut db = db(tmp.path());
        let d = db.snapshot().design.clone();
        assert_eq!(d.scenarios, Vec::new());
        // Two modes: the implicit scenario is in `default`.
        let one = effective(&d.scenarios, &d.corners, &d.constraints);
        assert_eq!(one, [def("default", "tt", "default", true, true)]);
        // One other mode: that one.
        let mut only = (*d.constraints).clone();
        only.files.truncate(1);
        only.file_modes.truncate(1);
        let one = effective(&[], &d.corners, &only);
        assert_eq!(one, [def("default", "tt", "func", true, true)]);
        // Declared scenarios are kept as they are.
        let mut t = db.begin();
        let list = vec![def("a", "ss", "scan", false, true)];
        t.set_scenarios(list.clone()).unwrap();
        let _ = t.commit("scenarios");
        let d = db.snapshot().design.clone();
        assert_eq!(effective(&d.scenarios, &d.corners, &d.constraints), list);
    }

    #[test]
    fn timed_constraints_are_the_files_of_the_mode_of_the_first_scenario() {
        let tmp = tempfile::tempdir().unwrap();
        let mut db = db(tmp.path());
        // Modes func and scan with no scenario: the implicit scenario is in `default`, which
        // has no file, so nothing is timed.
        let d = db.snapshot().design.clone();
        assert_eq!(timed_constraints(&d).files, Vec::<String>::new());
        // A declared first scenario in `scan`: its file only.
        let mut t = db.begin();
        t.set_scenarios(vec![def("a", "ss", "scan", true, true)])
            .unwrap();
        let _ = t.commit("scenarios");
        let d = db.snapshot().design.clone();
        assert_eq!(timed_constraints(&d).files, ["b.sdc"]);
        // One mode in all: every file, whatever the mode.
        let mut only = (*d.constraints).clone();
        only.files.truncate(1);
        only.file_modes.truncate(1);
        let mut one = d.clone();
        one.constraints = std::sync::Arc::new(only);
        assert_eq!(timed_constraints(&one).files, ["a.sdc"]);
    }

    #[test]
    fn declaring_is_journaled_undoable_and_replaces() {
        let tmp = tempfile::tempdir().unwrap();
        let mut db = db(tmp.path());
        let before = db.snapshot().design.clone();
        let first = vec![
            def("slow", "ss", "func", true, false),
            def("typ", "tt", "scan", true, true),
        ];
        let mut t = db.begin();
        t.set_scenarios(first.clone()).unwrap();
        let _ = t.commit("one");
        let group = db.history().last().unwrap();
        assert!(
            matches!(group.ops.as_slice(), [Op::SetScenarios { scenarios }] if **scenarios == first)
        );
        assert!(group.dirty().constraints);
        assert_eq!(db.snapshot().design.scenarios, first, "declaration order");
        assert!(!before.content_eq(&db.snapshot().design));
        // A second declaration replaces the first; an empty one clears.
        let second = vec![def("only", "tt", "func", false, true)];
        let mut t = db.begin();
        t.set_scenarios(second.clone()).unwrap();
        let _ = t.commit("two");
        assert_eq!(db.snapshot().design.scenarios, second);
        db.undo().unwrap();
        assert_eq!(db.snapshot().design.scenarios, first);
        db.redo().unwrap();
        assert_eq!(db.snapshot().design.scenarios, second);
        let mut t = db.begin();
        t.set_scenarios(Vec::new()).unwrap();
        let _ = t.commit("none");
        assert_eq!(db.snapshot().design.scenarios, Vec::new());
        db.undo().unwrap();
        db.undo().unwrap();
        db.undo().unwrap();
        assert!(db.snapshot().design.content_eq(&before));
    }
}
