//! The stage of an edit of the partial update (`stage_set`): the vertices a start reaches and
//! `beyond` hops past a stop. The design is the small sky130 chain of `stores_tests` (needs
//! `SC_SKY130_HD`): `g1 -> n1 -> (g2, g3)`, `g2 -> n2 -> f1/D`.

use super::stage_set;
use super::stores_tests::{knobs, stores_with};

/// A start that a path past a stop reaches first (`g2/X`, one hop behind the stop `g2/A`, with no
/// hop left) still expands without a limit: its sink `f1/D` is in the stage, whatever the order of
/// the starts. Taking the vertex as reached with a limit and dropping it as a start left its
/// fan-out out of the stage, and the vertices behind it pending with no slots.
#[test]
fn a_start_that_a_stop_reaches_first_still_expands_without_a_limit() {
    let (_db, _o, _p, t) = stores_with(&knobs(0.125, 1.0));
    let v = |n: &str| t.vertex(n).unwrap();
    let (g1y, g2a, g3a, g2x, d) = (v("g1/Y"), v("g2/A"), v("g3/A"), v("g2/X"), v("f1/D"));
    for starts in [[g2x, g1y], [g1y, g2x]] {
        let stage = stage_set(t.graph(), &starts, &[g2a, g3a], 1);
        assert!(stage.contains(&g2x.0), "{starts:?}");
        assert!(
            stage.contains(&d.0),
            "{starts:?}: the sink of the start is in the stage"
        );
    }
    // With the second start left out, the stage ends one hop past the stop: the sink is not in.
    let stage = stage_set(t.graph(), &[g1y], &[g2a, g3a], 1);
    assert!(stage.contains(&g2x.0) && !stage.contains(&d.0));
}
