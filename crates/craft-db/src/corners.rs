//! Corners: the library sets of the analysis views of a design, matched to corner 0 by cell name.

use std::sync::Arc;

use craft_api::diag::Diagnostic;
use craft_core::id::LibCellId;

use crate::error::{DB0208, DB0209, DB0210, DB0211};
use crate::library::{Master, TimingArc};
use crate::libset::LibSet;

/// One corner of a design: a library set at one PVT point and the name of its RC corner.
///
/// Corner 0 is the set of `lib.load` (`Design::libs`). `map[id0]` is the cell of this corner
/// for the cell `id0` of corner 0, matched by name; `None` when this corner lacks the cell.
/// Corner 0 maps every cell to itself. A cell that is `None` in any corner is not usable.
#[derive(Debug, Clone)]
pub struct Corner {
    /// The name of the corner. Unique in a design.
    pub name: String,
    /// The name of the RC corner whose parasitics go with this corner. It is the corner name
    /// when the declaration gives none.
    pub rc: String,
    /// The libraries of the corner.
    pub libs: Arc<LibSet>,
    /// The cell of this corner for each cell of corner 0.
    pub map: Arc<[Option<LibCellId>]>,
}

impl PartialEq for Corner {
    fn eq(&self, other: &Self) -> bool {
        self.name == other.name
            && self.rc == other.rc
            && self.libs == other.libs
            && self.map == other.map
    }
}

impl Eq for Corner {}

impl Corner {
    /// Corner 0: the set `libs`, mapping every cell to itself, RC corner named as the corner.
    #[must_use]
    pub fn base(libs: &Arc<LibSet>) -> Corner {
        let map: Arc<[Option<LibCellId>]> = (0..libs.cell_count())
            .map(|i| Some(LibCellId::new(i)))
            .collect();
        Corner {
            name: libs.corner.clone(),
            rc: libs.corner.clone(),
            libs: Arc::clone(libs),
            map,
        }
    }
}

/// The most cell names one `DB0210` message lists.
const MISSING_SHOWN: usize = 10;

/// Whether two sets have the same layers, but for the values that the model of each gives them.
fn same_layers(a: &LibSet, b: &LibSet) -> bool {
    if a.rc_model().is_none() || b.rc_model().is_none() {
        return a.layers() == b.layers();
    }
    let drawn = |l: &crate::library::Layer| crate::library::Layer {
        r_kohm_per_um: None,
        c_ff_per_um: None,
        via_r_kohm: None,
        ..l.clone()
    };
    a.layers()
        .iter()
        .map(drawn)
        .eq(b.layers().iter().map(drawn))
}

/// Matches the cells of `other` to those of `base` by name, for the corner `corner`.
///
/// Returns the map (see [`Corner::map`]) and the diagnostics, in cell order of `base`:
/// `DB0210` (note) for a cell of `base` that `other` lacks, `DB0208` for a shared cell with
/// other pins, `DB0209` for a shared cell with other timing arcs (from, to, sense, timing
/// type), `DB0211` once when the database unit, layers or sites differ. The resistance and the capacitance of the
/// layers can differ when both sets have a model of the wires: they are those of its corner and temperature.
#[must_use]
pub fn match_cells(
    base: &LibSet,
    other: &LibSet,
    corner: &str,
) -> (Arc<[Option<LibCellId>]>, Vec<Diagnostic>) {
    let mut diags = Vec::new();
    let dbu = |s: &LibSet| s.libs.first().map(|l| l.library.dbu_per_micron);
    if dbu(base) != dbu(other) || !same_layers(base, other) || base.sites() != other.sites() {
        diags.push(Diagnostic::new(
            DB0211,
            format!(
                "corner {corner}: the database unit, layers or sites differ from corner {}",
                base.corner
            ),
        ));
    }
    let mut missing: Vec<&str> = Vec::new();
    let map: Arc<[Option<LibCellId>]> = (0..base.cell_count())
        .map(|i| {
            let a = base.master(LibCellId::new(i));
            // One name lookup per cell: a binary search in each library of the other set.
            let Some(id) = other.cell(&a.name) else {
                missing.push(&a.name);
                return None;
            };
            let b = other.master(id);
            if let Some(d) = pins_differ(a, b, corner).or_else(|| arcs_differ(a, b, base, corner)) {
                diags.push(d);
                return None;
            }
            Some(id)
        })
        .collect();
    if !missing.is_empty() {
        let one = missing.len() == 1;
        let shown = missing.len().min(MISSING_SHOWN);
        let mut names = missing[..shown].join(", ");
        if missing.len() > shown {
            names = format!("{names} and {} more", missing.len() - shown);
        }
        diags.push(Diagnostic::new(
            DB0210,
            format!(
                "corner {corner} lacks {} cell{} of corner {}, which {} not usable: {}",
                missing.len(),
                if one { "" } else { "s" },
                base.corner,
                if one { "is" } else { "are" },
                names
            ),
        ));
    }
    (map, diags)
}

fn pins_differ(a: &Master, b: &Master, corner: &str) -> Option<Diagnostic> {
    // Pins match by name, in any order. Positional equality is the cheap common case; else the
    // sorted pins must be equal, so a repeated name cannot hide a missing one.
    let eq = |x: &crate::library::MasterPin, y: &crate::library::MasterPin| {
        x.name == y.name && x.direction == y.direction && x.use_ == y.use_
    };
    let same = a.pins.len() == b.pins.len()
        && (a.pins.iter().zip(&b.pins).all(|(x, y)| eq(x, y)) || {
            fn names(m: &Master) -> Vec<&str> {
                let mut v: Vec<&str> = m.pins.iter().map(|p| p.name.as_str()).collect();
                v.sort_unstable();
                v
            }
            names(a) == names(b)
                && a.pins.iter().all(|x| b.pins.iter().any(|y| eq(x, y)))
                && b.pins.iter().all(|x| a.pins.iter().any(|y| eq(x, y)))
        });
    if same {
        return None;
    }
    let list = |m: &Master| {
        m.pins
            .iter()
            .map(|p| p.name.as_str())
            .collect::<Vec<_>>()
            .join(" ")
    };
    Some(Diagnostic::new(
        DB0208,
        format!(
            "cell {} in corner {corner}: pins differ from the cell of the first corner ({} against {})",
            a.name,
            list(b),
            list(a)
        ),
    ))
}

/// The arc as text: from and to pin names, then timing type and sense.
fn arc_key(m: &Master, a: &TimingArc) -> String {
    let pin = |i: u16| m.pins.get(usize::from(i)).map_or("?", |p| p.name.as_str());
    format!(
        "{} -> {} ({:?}, {:?})",
        pin(a.from),
        pin(a.to),
        a.kind,
        a.sense
    )
}

fn arcs_differ(a: &Master, b: &Master, base: &LibSet, corner: &str) -> Option<Diagnostic> {
    // Same order: compare in place first, by pin names (the pin order may differ between
    // corners), and build text only on a difference.
    fn name(m: &Master, i: u16) -> Option<&str> {
        m.pins.get(usize::from(i)).map(|p| p.name.as_str())
    }
    let same = |x: &TimingArc, y: &TimingArc| {
        name(a, x.from) == name(b, y.from)
            && name(a, x.to) == name(b, y.to)
            && x.kind == y.kind
            && x.sense == y.sense
    };
    if a.arcs.len() == b.arcs.len() && a.arcs.iter().zip(&b.arcs).all(|(x, y)| same(x, y)) {
        return None;
    }
    let mut ka: Vec<String> = a.arcs.iter().map(|x| arc_key(a, x)).collect();
    let mut kb: Vec<String> = b.arcs.iter().map(|x| arc_key(b, x)).collect();
    ka.sort_unstable();
    kb.sort_unstable();
    if ka == kb {
        return None;
    }
    // The first arc of `x` that `y` lacks, counting repeats. Both lists are sorted.
    let first = |x: &[String], y: &[String]| {
        let mut rest = y.to_vec();
        x.iter()
            .find(|k| match rest.binary_search(k) {
                Ok(i) => {
                    rest.remove(i);
                    false
                }
                Err(_) => true,
            })
            .cloned()
    };
    let what = match (first(&kb, &ka), first(&ka, &kb)) {
        (Some(k), _) => format!(
            "arc {k} is in corner {corner} and not in corner {}",
            base.corner
        ),
        (None, Some(k)) => format!(
            "arc {k} is in corner {} and not in corner {corner}",
            base.corner
        ),
        (None, None) => return None,
    };
    Some(Diagnostic::new(
        DB0209,
        format!("cell {} in corner {corner}: {what}", a.name),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::DbError;
    use crate::libset::LoadedLib;
    use crate::libset::testlib::tiny;

    fn set(corner: &str, libs: Vec<crate::library::Library>) -> LibSet {
        LibSet::from_libraries(
            corner,
            libs.into_iter()
                .enumerate()
                .map(|(i, l)| LoadedLib {
                    path: format!("{corner}{i}.sclib"),
                    digest: [u8::try_from(i).unwrap(); 32],
                    library: Arc::new(l),
                })
                .collect(),
        )
        .unwrap()
    }

    #[test]
    fn same_cells_map_to_themselves() {
        let a = set("tt", vec![tiny("l", &["AND", "INV", "OR"], &["met1"])]);
        let b = set("ss", vec![tiny("l", &["AND", "INV", "OR"], &["met1"])]);
        let (map, diags) = match_cells(&a, &b, "ss");
        assert!(diags.is_empty(), "{diags:?}");
        let want: Vec<_> = (0..3).map(|i| Some(LibCellId::new(i))).collect();
        assert_eq!(&*map, &want[..]);
    }

    #[test]
    fn missing_cell_is_a_note_naming_cell_and_corner() {
        let a = set("tt", vec![tiny("l", &["AND", "INV", "OR"], &["met1"])]);
        let b = set("ff", vec![tiny("l", &["AND", "OR"], &["met1"])]);
        let (map, diags) = match_cells(&a, &b, "ff");
        assert_eq!(
            &*map,
            &[Some(LibCellId::new(0)), None, Some(LibCellId::new(1))]
        );
        assert_eq!(diags.len(), 1);
        assert_eq!(diags[0].code().as_str(), "DB0210");
        assert!(diags[0].message.contains("INV"), "{}", diags[0].message);
        assert!(diags[0].message.contains("ff"), "{}", diags[0].message);
    }

    #[test]
    fn other_library_order_maps_by_name() {
        // Corner 0 has one library (A, C), the other corner two (C) then (A, B): the IDs differ.
        let a = set("tt", vec![tiny("l", &["A", "C"], &["met1"])]);
        let b = set(
            "ss",
            vec![
                tiny("l1", &["C"], &["met1"]),
                tiny("l2", &["A", "B"], &["met1"]),
            ],
        );
        let (map, diags) = match_cells(&a, &b, "ss");
        assert!(diags.is_empty(), "{diags:?}");
        // A is cell 1 of the other set (after C), C is cell 0.
        assert_eq!(&*map, &[Some(LibCellId::new(1)), Some(LibCellId::new(0))]);
    }

    #[test]
    fn arc_difference_is_an_error_naming_cell_arc_corner() {
        use crate::library::model::{ArcKind, Sense, TimingArc};
        let arc = |sense| TimingArc {
            from: 0,
            to: 1,
            kind: ArcKind::Combinational,
            sense,
            when: None,
            tables: Arc::default(),
            fit: None,
            sdf: None,
        };
        let pin = |name: &str, direction| crate::library::MasterPin {
            must_join_ports: Vec::new(),
            via_in_pin_only: false,
            name: name.to_owned(),
            direction,
            use_: crate::library::PinUse::Signal,
            cap_ff: 0.0,
            rise_cap_ff: None,
            fall_cap_ff: None,
            max_transition_ps: None,
            max_cap_ff: None,
            function: None,
            three_state: None,
            shapes: Vec::new(),
            thresholds: crate::library::PinThresholds::default(),
            max_fanout: None,
            fanout_load: None,
            pad: None,
            antenna: crate::library::PinAntenna::default(),
            internal: Vec::new(),
            supply: None,
            related: crate::library::RelatedPins::default(),
            power_down: None,
            low_power: crate::library::PinLowPower::default(),
            pulse: crate::library::PinPulse::default(),
        };
        let build = |sense| {
            let mut l = tiny("l", &["AND"], &["met1"]);
            l.masters[0].pins = vec![
                pin("A", crate::library::PinDirection::Input),
                pin("Y", crate::library::PinDirection::Output),
            ];
            l.masters[0].arcs = vec![arc(sense)];
            set("x", vec![l])
        };
        let a = build(Sense::Positive);
        let same = build(Sense::Positive);
        assert_eq!(match_cells(&a, &same, "ss").1.len(), 0);
        let b = build(Sense::Negative);
        let (_, diags) = match_cells(&a, &b, "ss");
        assert_eq!(diags.len(), 1, "{diags:?}");
        assert_eq!(diags[0].code().as_str(), "DB0209");
        for part in ["AND", "A -> Y", "ss"] {
            assert!(diags[0].message.contains(part), "{}", diags[0].message);
        }
    }

    fn mpin(name: &str, direction: crate::library::PinDirection) -> crate::library::MasterPin {
        crate::library::MasterPin {
            must_join_ports: Vec::new(),
            via_in_pin_only: false,
            name: name.to_owned(),
            direction,
            use_: crate::library::PinUse::Signal,
            cap_ff: 0.0,
            rise_cap_ff: None,
            fall_cap_ff: None,
            max_transition_ps: None,
            max_cap_ff: None,
            function: None,
            three_state: None,
            shapes: Vec::new(),
            thresholds: crate::library::PinThresholds::default(),
            max_fanout: None,
            fanout_load: None,
            pad: None,
            antenna: crate::library::PinAntenna::default(),
            internal: Vec::new(),
            supply: None,
            related: crate::library::RelatedPins::default(),
            power_down: None,
            low_power: crate::library::PinLowPower::default(),
            pulse: crate::library::PinPulse::default(),
        }
    }

    fn marc(from: u16, to: u16, kind: crate::library::model::ArcKind) -> TimingArc {
        TimingArc {
            from,
            to,
            kind,
            sense: crate::library::model::Sense::Positive,
            when: None,
            tables: Arc::default(),
            fit: None,
            sdf: None,
        }
    }

    /// One cell `AND` with the given pins and arcs.
    fn one_cell(pins: Vec<crate::library::MasterPin>, arcs: Vec<TimingArc>) -> LibSet {
        let mut l = tiny("l", &["AND"], &["met1"]);
        l.masters[0].pins = pins;
        l.masters[0].arcs = arcs;
        set("x", vec![l])
    }

    #[test]
    fn same_pins_in_another_order_match_without_a_diagnostic() {
        use crate::library::PinDirection::{Input, Output};
        use crate::library::model::ArcKind::Combinational;
        // A library keeps its pins sorted by name, so the order is tested on the masters.
        let cell = |pins, arcs| {
            let mut l = tiny("l", &["AND"], &["met1"]);
            l.masters[0].pins = pins;
            l.masters[0].arcs = arcs;
            l.masters.remove(0)
        };
        let a = cell(
            vec![mpin("A", Input), mpin("Y", Output)],
            vec![marc(0, 1, Combinational)],
        );
        // Pins swapped: the arc A -> Y is now 1 -> 0.
        let b = cell(
            vec![mpin("Y", Output), mpin("A", Input)],
            vec![marc(1, 0, Combinational)],
        );
        let base = set("tt", vec![tiny("l", &["AND"], &["met1"])]);
        assert!(pins_differ(&a, &b, "ss").is_none());
        assert!(arcs_differ(&a, &b, &base, "ss").is_none());
        // The same pins with another direction still differ.
        let c = cell(
            vec![mpin("Y", Output), mpin("A", Output)],
            vec![marc(1, 0, Combinational)],
        );
        assert!(pins_differ(&a, &c, "ss").is_some());
    }

    #[test]
    fn repeated_pin_name_does_not_hide_a_missing_one() {
        use crate::library::PinDirection::{Input, Output};
        let cell = |pins| {
            let mut l = tiny("l", &["AND"], &["met1"]);
            l.masters[0].pins = pins;
            l.masters.remove(0)
        };
        // Same length, every pin of the first is in the second, but not the other way.
        let a = cell(vec![mpin("A", Input), mpin("A", Input), mpin("Y", Output)]);
        let b = cell(vec![mpin("A", Input), mpin("B", Input), mpin("Y", Output)]);
        assert!(pins_differ(&a, &b, "ss").is_some());
        assert!(pins_differ(&b, &a, "ss").is_some());
        // Pins of one name with two directions match in any order.
        let c = cell(vec![mpin("A", Input), mpin("A", Output), mpin("Y", Output)]);
        let d = cell(vec![mpin("Y", Output), mpin("A", Output), mpin("A", Input)]);
        assert!(pins_differ(&c, &d, "ss").is_none());
    }

    #[test]
    fn pin_difference_is_an_error_naming_cell_pin_corner() {
        use crate::library::PinDirection::{Input, Output};
        let a = one_cell(vec![mpin("A", Input), mpin("Y", Output)], vec![]);
        let renamed = one_cell(vec![mpin("B", Input), mpin("Y", Output)], vec![]);
        let flipped = one_cell(vec![mpin("A", Output), mpin("Y", Output)], vec![]);
        for (b, pins) in [(renamed, "B Y"), (flipped, "A Y")] {
            let (map, diags) = match_cells(&a, &b, "ss");
            assert_eq!(&*map, &[None]);
            assert_eq!(diags.len(), 1, "{diags:?}");
            assert_eq!(diags[0].code().as_str(), "DB0208");
            for part in ["AND", pins, "ss"] {
                assert!(diags[0].message.contains(part), "{}", diags[0].message);
            }
        }
    }

    #[test]
    fn arc_difference_in_from_to_or_kind_is_an_error() {
        use crate::library::PinDirection::{Input, Output};
        use crate::library::model::ArcKind::{Combinational, RisingEdge};
        let pins = || vec![mpin("A", Input), mpin("B", Input), mpin("Y", Output)];
        let a = one_cell(pins(), vec![marc(0, 2, Combinational)]);
        let cases = [
            (marc(1, 2, Combinational), "B -> Y"),
            (marc(0, 1, Combinational), "A -> B"),
            (marc(0, 2, RisingEdge), "RisingEdge"),
        ];
        for (arc, want) in cases {
            let b = one_cell(pins(), vec![arc]);
            let (map, diags) = match_cells(&a, &b, "ss");
            assert_eq!(&*map, &[None], "{want}");
            assert_eq!(diags.len(), 1, "{want}: {diags:?}");
            assert_eq!(diags[0].code().as_str(), "DB0209");
            for part in ["AND", want, "ss"] {
                assert!(diags[0].message.contains(part), "{}", diags[0].message);
            }
        }
    }

    #[test]
    fn many_missing_cells_are_listed_in_part() {
        let names: Vec<String> = (0..25).map(|i| format!("C{i:02}")).collect();
        let refs: Vec<&str> = names.iter().map(String::as_str).collect();
        let a = set("tt", vec![tiny("l", &refs, &["met1"])]);
        let b = set("ff", vec![tiny("l", &["C00"], &["met1"])]);
        let (_, diags) = match_cells(&a, &b, "ff");
        assert_eq!(diags.len(), 1);
        let m = &diags[0].message;
        assert_eq!(diags[0].code().as_str(), "DB0210");
        assert!(m.contains("24 cells"), "{m}");
        assert!(m.contains("C01") && m.contains("C10"), "{m}");
        assert!(!m.contains("C11") && !m.contains("C24"), "{m}");
        assert!(m.contains("and 14 more"), "{m}");
        // Exactly the limit lists them all, with no "more".
        let d = set("tt", vec![tiny("l", &refs[..11], &["met1"])]);
        let (_, diags) = match_cells(&d, &b, "ff");
        assert!(!diags[0].message.contains("more"), "{}", diags[0].message);
        assert!(diags[0].message.contains("C10"), "{}", diags[0].message);
    }

    fn db_with_tt(dir: &std::path::Path) -> crate::Db {
        use crate::libset::testlib::write_lib;
        let a = write_lib(dir, "tt.sclib", &tiny("l", &["AND", "INV"], &["met1"]));
        let mut db = crate::Db::new();
        let mut t = db.begin();
        t.set_libs(LibSet::load("tt", &[a]).unwrap()).unwrap();
        let _ = t.commit("libs");
        db
    }

    fn lib_file(dir: &std::path::Path, name: &str, cells: &[&str]) -> LibSet {
        use crate::libset::testlib::write_lib;
        let p = write_lib(dir, &format!("{name}.sclib"), &tiny("l", cells, &["met1"]));
        LibSet::load(name, &[p]).unwrap()
    }

    #[test]
    fn add_corner_is_journaled_and_undoable() {
        let tmp = tempfile::tempdir().unwrap();
        let mut db = db_with_tt(tmp.path());
        let one = db.snapshot().design.clone();
        assert_eq!(one.corners.len(), 1);
        assert_eq!(one.corners[0].name, "tt");
        let mut t = db.begin();
        t.add_corner("ss", "rc_slow", lib_file(tmp.path(), "ss", &["AND"]))
            .unwrap();
        let _ = t.commit("corner");
        let two = db.snapshot().design.clone();
        assert_eq!(two.corners.len(), 2);
        assert_eq!(two.corners[1].rc, "rc_slow");
        assert_eq!(&*two.corners[1].map, &[Some(LibCellId::new(0)), None]);
        // `Design::libs` is still corner 0.
        assert_eq!(two.libs.as_ref().unwrap().corner, "tt");
        let group = db.history().last().unwrap();
        assert!(
            matches!(group.ops.as_slice(), [crate::journal::Op::AddCorner { corner }] if corner.name == "ss")
        );
        assert!(!one.content_eq(&two));
        db.undo().unwrap();
        assert!(db.snapshot().design.content_eq(&one));
        db.redo().unwrap();
        assert!(db.snapshot().design.content_eq(&two));
    }

    #[test]
    fn add_corner_rejects_a_repeated_name_and_changes_nothing() {
        let tmp = tempfile::tempdir().unwrap();
        let mut db = db_with_tt(tmp.path());
        let epoch = db.snapshot().epoch;
        for name in ["tt", "ss"] {
            let mut t = db.begin();
            t.add_corner("ss", "ss", lib_file(tmp.path(), "ss", &["AND", "INV"]))
                .unwrap_or_else(|e| assert_eq!(name, "tt", "{e}"));
            let again = t.add_corner(name, "x", lib_file(tmp.path(), "x", &["AND", "INV"]));
            let e = again.unwrap_err();
            assert_eq!(e, DbError::DuplicateCorner(name.to_owned()));
            let d = Diagnostic::from(e);
            assert_eq!(d.code().as_str(), "DB0207");
            assert!(d.message.contains(name), "{}", d.message);
            drop(t);
        }
        assert_eq!(db.snapshot().epoch, epoch);
        assert_eq!(db.snapshot().design.corners.len(), 1);
    }

    #[test]
    fn add_corner_needs_the_first_corner() {
        let tmp = tempfile::tempdir().unwrap();
        let mut db = crate::Db::new();
        let mut t = db.begin();
        let e = t
            .add_corner("ss", "ss", lib_file(tmp.path(), "ss", &["AND"]))
            .unwrap_err();
        assert_eq!(Diagnostic::from(e).code().as_str(), "DB0212");
    }

    /// Breaks when the libraries of two temperatures cannot be two corners, or when the values of layers can
    /// differ without a model that gives them, or their shapes with one.
    #[test]
    fn layers_differ_in_the_values_of_their_models_alone() {
        use crate::libset::testlib::model;
        let set = |temp_c: Option<f64>, r: f64, width: i32| {
            let mut l = tiny("l", &["AND"], &["met1"]);
            l.layers[0].r_kohm_per_um = Some(r);
            l.layers[0].width = width;
            l.rc_model = temp_c.map(|t| model(&["met1"], t));
            let lib = crate::libset::LoadedLib {
                path: "l".to_owned(),
                digest: [0; 32],
                library: std::sync::Arc::new(l),
            };
            LibSet::from_libraries("c", vec![lib]).unwrap()
        };
        let refused = |a: &LibSet, b: &LibSet| {
            let (_, diags) = match_cells(a, b, "ss");
            diags.iter().any(|d| d.code().as_str() == "DB0211")
        };
        let base = set(Some(25.0), 0.001, 140);
        assert!(!refused(&base, &set(Some(85.0), 0.002, 140)));
        assert!(refused(&base, &set(Some(85.0), 0.002, 200)));
        assert!(refused(&base, &set(None, 0.002, 140)));
        assert!(refused(&set(None, 0.001, 140), &set(None, 0.002, 140)));
    }

    #[test]
    fn add_corner_with_other_layers_is_an_error() {
        use crate::libset::testlib::write_lib;
        let tmp = tempfile::tempdir().unwrap();
        let mut db = db_with_tt(tmp.path());
        let p = write_lib(
            tmp.path(),
            "o.sclib",
            &tiny("l", &["AND", "INV"], &["met1", "met2"]),
        );
        let mut t = db.begin();
        let e = t
            .add_corner("o", "o", LibSet::load("o", &[p]).unwrap())
            .unwrap_err();
        let d = Diagnostic::from(e);
        assert_eq!(d.code().as_str(), "DB0211");
        assert!(d.message.contains("corner o"), "{}", d.message);
    }
}
