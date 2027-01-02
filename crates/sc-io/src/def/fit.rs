//! Whether a file fits the technology LEF of the library set: a file of another metal stack can
//! have the same layer names, and then only its sizes tell.
//!
//! The tracks of a layer are compared with its pitch, and the cuts of the `VIAS` section with those
//! that the LEF has on the same layer. The shapes of a whole via are compared by its name where the
//! section is read (`DEF0151`); its metal alone says nothing, as a flow makes vias with more metal
//! on purpose.

use std::collections::BTreeMap;

use craft_api::diag::{Code, Diagnostic};
use craft_core::geom::{Dbu, Point, Rect};
use craft_core::id::LayerId;
use craft_db::LibSet;
use craft_db::library::{Direction, LayerKind};

use crate::Span;
use crate::codes::{DEF0154, DEF0155};
use crate::def::load::Loader;
use crate::def::model::DefTrackDir;

/// The sizes of a cut, the shorter side first: a via may be turned.
pub(super) type Cut = (i64, i64);

/// The first track and the step of a track pattern.
type Pattern = (i64, i64);

/// The distance that most tracks of a layer have to the next one, for each step that its patterns
/// have; ascending.
///
/// The tracks of two masks are often two patterns with twice the distance as step, and a layer whose
/// tracks are not even has one pattern for each track of a cell row.
fn usual(patterns: &[Pattern]) -> Vec<i64> {
    let mut by_step: BTreeMap<i64, Vec<i64>> = BTreeMap::new();
    for (start, step) in patterns {
        by_step
            .entry(*step)
            .or_default()
            .push(start.rem_euclid(*step));
    }
    let mut out: Vec<i64> = Vec::new();
    for (step, mut starts) in by_step {
        starts.sort_unstable();
        starts.dedup();
        let next = starts.iter().skip(1).copied();
        let next = next.chain(starts.first().map(|s| s + step));
        let mut counts: BTreeMap<i64, usize> = BTreeMap::new();
        for (a, b) in starts.iter().zip(next) {
            *counts.entry(b - a).or_default() += 1;
        }
        // The smaller one of two that are as frequent.
        let most = counts.iter().rev().max_by_key(|c| *c.1);
        out.extend(most.map(|c| *c.0));
    }
    out.sort_unstable();
    out.dedup();
    out
}

/// The size of a cut of a generated via.
pub(super) fn cut(size: Point) -> Cut {
    let (a, b) = (i64::from(size.x), i64::from(size.y));
    (a.min(b), a.max(b))
}

/// The size of the cut `r`.
pub(super) fn size(r: Rect) -> Cut {
    let (a, b) = (
        i64::from(r.hi.x) - i64::from(r.lo.x),
        i64::from(r.hi.y) - i64::from(r.lo.y),
    );
    (a.min(b), a.max(b))
}

/// The cut sizes that the technology LEF has on the cut layer `layer`: those of its vias, of its
/// generate rules and of its cut classes; ascending.
fn known(libs: &LibSet, layer: LayerId) -> Vec<Cut> {
    let mut out: Vec<Cut> = Vec::new();
    for v in libs.vias().iter().filter(|v| v.cut == layer) {
        out.extend(v.generated.iter().map(|g| cut(g.cut_size)));
        let cuts = v.shapes.iter().filter(|s| s.layer == layer);
        out.extend(cuts.map(|s| size(s.rect)));
    }
    let rules = libs.via_rules().iter().flat_map(|r| &r.layers);
    out.extend(
        rules
            .filter(|l| l.layer == layer)
            .filter_map(|l| l.rect.map(size)),
    );
    if let Some(rules) = libs.layer_rules().get(layer.index()) {
        let classes = rules.cut_classes.iter();
        out.extend(classes.map(|c| {
            cut(Point {
                x: c.width,
                y: c.length.unwrap_or(c.width),
            })
        }));
    }
    out.sort_unstable();
    out.dedup();
    out
}

impl Loader<'_> {
    /// A length in um, without the digits past a millionth.
    fn um(&self, v: i64) -> f64 {
        #[allow(clippy::cast_precision_loss, reason = "a length of a layout")]
        let v = v as f64;
        (v / f64::from(self.libs.dbu_per_micron()) * 1e6).round() / 1e6
    }

    fn warn(&mut self, code: Code, span: Span, text: String) {
        let d = Diagnostic::new(code, text).at(span.loc(self.file));
        self.diags.push(d);
    }

    /// Warns of each routing layer whose tracks along its direction have another distance than its
    /// pitch (`DEF0154`). The patterns of a layer count together ([`usual`]).
    pub(super) fn tracks_fit(&mut self) {
        let libs = self.libs.clone();
        let layers = libs.layers();
        // The place in the file and the patterns of each layer, as start and step.
        let mut seen: Vec<Option<(Span, Vec<Pattern>)>> = layers.iter().map(|_| None).collect();
        let pitch = |i: usize| -> Option<(DefTrackDir, Dbu)> {
            let l = layers.get(i).filter(|l| l.kind == LayerKind::Routing)?;
            let (dir, pitch) = match l.direction? {
                Direction::Horizontal => (DefTrackDir::Y, l.pitch.y),
                Direction::Vertical => (DefTrackDir::X, l.pitch.x),
                _ => return None,
            };
            (pitch > 0).then_some((dir, pitch))
        };
        for t in &self.def.tracks {
            let of = |v: i32| i64::from(v) * i64::from(self.factor);
            // A lone track has no distance.
            if t.step <= 0 || t.count < 2 {
                continue;
            }
            for l in &t.layers {
                let Some(id) = libs.layer(&l.value) else {
                    continue;
                };
                if pitch(id.index()).is_some_and(|p| p.0 == t.dir) {
                    let s = seen[id.index()].get_or_insert((l.span, Vec::new()));
                    s.1.push((of(t.start), of(t.step)));
                }
            }
        }
        for (i, s) in seen.into_iter().enumerate() {
            let (Some((span, patterns)), Some((_, want))) = (s, pitch(i)) else {
                continue;
            };
            let found = usual(&patterns);
            let want = i64::from(want);
            if found.contains(&want) {
                continue;
            }
            let found: Vec<String> = found.iter().map(|d| self.um(*d).to_string()).collect();
            let text = format!(
                "layer `{}`: the tracks of the file are {} um apart, and the technology LEF has a pitch of {} um",
                layers[i].name,
                found.join(" or "),
                self.um(want),
            );
            self.warn(DEF0154, span, text);
        }
    }

    /// Warns of each cut layer on which vias of the file have cuts of a size that the technology LEF
    /// does not have there (`DEF0155`). `cuts` has each via of the file with its cut layer and the
    /// sizes of its cuts. A layer without any size in the LEF is not compared.
    pub(super) fn cuts_fit(&mut self, cuts: &[(&str, Span, LayerId, Vec<Cut>)]) {
        let libs = self.libs.clone();
        let mut sizes: Vec<Option<Vec<Cut>>> = vec![None; libs.layers().len()];
        // Per layer the first via with such a cut, the cut, and the number of vias.
        let mut odd: Vec<Option<(usize, Cut, usize)>> = vec![None; libs.layers().len()];
        for (i, (_, _, layer, of)) in cuts.iter().enumerate() {
            let have = sizes[layer.index()].get_or_insert_with(|| known(&libs, *layer));
            if have.is_empty() {
                continue;
            }
            if let Some(&c) = of.iter().find(|c| have.binary_search(c).is_err()) {
                odd[layer.index()].get_or_insert((i, c, 0)).2 += 1;
            }
        }
        for (layer, o) in odd.into_iter().enumerate() {
            let Some((i, c, n)) = o else { continue };
            let (name, span, ..) = &cuts[i];
            let um = |c: Cut| format!("{} by {}", self.um(c.0), self.um(c.1));
            let have = sizes[layer].iter().flatten();
            let have: Vec<String> = have.map(|c| um(*c)).collect();
            let text = format!(
                "layer `{}`: {n} vias of the file have a cut of a size that the technology LEF does not have; `{name}` has {} um, and the LEF {} um",
                libs.layers()[layer].name,
                um(c),
                have.join(", "),
            );
            self.warn(DEF0155, *span, text);
        }
    }
}

#[cfg(test)]
mod tests {
    use craft_api::diag::{Diagnostic, Severity};
    use craft_core::geom::{Point, Rect};
    use craft_core::id::LayerId;
    use craft_db::LibSet;
    use craft_db::library::{Direction, Shape};

    use crate::def::load;
    use crate::def::load::tests::{body, libs, opts, parse};

    /// M1 is horizontal and M2 vertical, both with a pitch of 0.17 um.
    fn stack() -> LibSet {
        let mut libs = libs();
        let lib = std::sync::Arc::make_mut(&mut libs.libs[0].library);
        lib.layers[1].direction = Some(Direction::Vertical);
        libs
    }

    fn warnings(libs: &LibSet, rest: &str, code: &str) -> Vec<Diagnostic> {
        let src = body(rest);
        let mut db = craft_db::Db::new();
        let mut txn = db.begin();
        txn.set_libs(libs.clone()).unwrap();
        let (_, mut diags) =
            load(&mut parse(&src), opts(), &mut txn).unwrap_or_else(|d| panic!("{d:#?}\n{src}"));
        diags.retain(|d| d.code().as_str() == code);
        assert!(diags.iter().all(|d| d.severity() == Severity::Warning));
        diags
    }

    /// Breaks when tracks with another distance than the pitch are read without a word, or those of
    /// two masks, of the other direction or of a lone track are reported.
    #[test]
    fn tracks_that_are_not_on_the_pitch_are_a_warning() {
        let tracks = |list: &[&str]| -> Vec<String> {
            let text: Vec<String> = list.iter().map(|t| format!("TRACKS {t} ;\n")).collect();
            let found = warnings(&stack(), &text.concat(), "DEF0154");
            found.into_iter().map(|d| d.message).collect()
        };
        for fits in [
            &[
                "Y 85 DO 50 STEP 170 LAYER M1",
                "X 85 DO 50 STEP 170 LAYER M2",
            ][..],
            // Across the direction of the layer, and a lone track.
            &[
                "X 85 DO 50 STEP 200 LAYER M1",
                "Y 85 DO 1 STEP 200 LAYER M1",
            ],
            // Two masks.
            &[
                "Y 85 DO 25 STEP 340 LAYER M1",
                "Y 255 DO 25 STEP 340 LAYER M1",
            ],
            // Three tracks in a row of 0.6 um with a wider gap after them.
            &[
                "Y 85 DO 10 STEP 600 LAYER M1",
                "Y 255 DO 10 STEP 600 LAYER M1",
                "Y 425 DO 10 STEP 600 LAYER M1",
            ],
            // One pattern on the pitch and a few more tracks.
            &[
                "Y 85 DO 50 STEP 170 LAYER M1",
                "Y 0 DO 2 STEP 9000 LAYER M1",
            ],
        ] {
            assert!(tracks(fits).is_empty(), "{fits:?}");
        }
        let odd = tracks(&[
            "Y 85 DO 50 STEP 200 LAYER M1",
            "X 85 DO 50 STEP 170 LAYER M2",
        ]);
        assert_eq!(
            odd,
            [
                "layer `M1`: the tracks of the file are 0.2 um apart, and the technology LEF has a pitch of 0.17 um"
            ]
        );
        let odd = tracks(&[
            "X 0 DO 20 STEP 400 LAYER M2",
            "X 200 DO 20 STEP 400 LAYER M2 M1",
        ]);
        assert_eq!(
            odd,
            [
                "layer `M2`: the tracks of the file are 0.2 um apart, and the technology LEF has a pitch of 0.17 um"
            ]
        );
    }

    /// Breaks when a cut of a size that the LEF does not have is read without a word, when a turned
    /// cut, more metal or an unknown LEF is reported, or when there is more than one warning per
    /// layer.
    #[test]
    fn cuts_that_the_lef_does_not_have_are_a_warning() {
        let fixed = |n: &str, x: i32, y: i32| {
            format!(
                " - {n} + RECT M1 ( -99 -99 ) ( 99 99 ) + RECT V12 ( -{x} -{y} ) ( {x} {y} ) + RECT M2 ( -99 -99 ) ( 99 99 ) ;\n"
            )
        };
        let generated = |n: &str, x: i32, y: i32| {
            format!(
                " - {n} + VIARULE G + CUTSIZE {x} {y} + LAYERS M1 V12 M2 + CUTSPACING 90 90 + ENCLOSURE 7 7 7 7 + ROWCOL 2 2 + ORIGIN 0 0 + OFFSET 0 0 0 0 ;\n"
            )
        };
        let read = |libs: &LibSet, vias: &[String]| -> Vec<String> {
            let text = format!("VIAS {} ;\n{}END VIAS\n", vias.len(), vias.concat());
            let found = warnings(libs, &text, "DEF0155");
            found.into_iter().map(|d| d.message).collect()
        };
        let odd = [
            fixed("a", 40, 20),
            fixed("b", 30, 30),
            generated("c", 60, 50),
        ];
        // Nothing in the LEF says what a cut is.
        assert_eq!(read(&stack(), &odd), [""; 0]);
        let mut libs = stack();
        let lib = std::sync::Arc::make_mut(&mut libs.libs[0].library);
        // 0.04 by 0.08 um, in the units of the library.
        lib.route.vias[0].shapes = vec![Shape {
            layer: LayerId::new(2),
            rect: Rect::new(Point { x: -40, y: -80 }, Point { x: 40, y: 80 }),
            mask: None,
        }];
        let fits = [
            fixed("a", 40, 20),
            generated("b", 40, 80),
            generated("c", 80, 40),
        ];
        assert_eq!(read(&libs, &fits), [""; 0]);
        assert_eq!(
            read(&libs, &odd),
            [
                "layer `V12`: 2 vias of the file have a cut of a size that the technology LEF does not have; `b` has 0.06 by 0.06 um, and the LEF 0.04 by 0.08 um"
            ]
        );
    }
}
