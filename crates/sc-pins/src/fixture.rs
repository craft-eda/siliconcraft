//! Test data shared by the tests of the port rules and the check.
//!
//! The layers are `met1` (vertical), `met2` (horizontal), `met3` (vertical) and `met4`
//! (horizontal), pitch 10 from 0, width 4. The geometry puts `met1` and `met3` on the bottom and
//! top edges and `met2` on the left and right edges, one track of spacing and no keep-out, so a
//! die of 0 to 100 has the slots 10, 20, ..., 90 on every edge (and on both vertical layers).
//! The ports are `p0` to `p9`, `d[0]` to `d[3]`, `tx_p` and `tx_n`.

#![allow(clippy::unwrap_used, reason = "test code")]

use craft_api::diag::Diagnostic;
use craft_core::geom::{Point, Rect};
use craft_core::id::LayerId;
use craft_db::TrackDir;
use craft_db::library::{Direction, Layer, LayerKind};
use craft_db::tracks::TrackPattern;

use crate::rules::{PinBoundary, PinRequest, PinRules, PinTech, resolve};

pub(crate) fn pt(x: i32, y: i32) -> Point {
    Point { x, y }
}

pub(crate) fn die() -> Rect {
    Rect {
        lo: pt(0, 0),
        hi: pt(100, 100),
    }
}

fn layer(name: &str, direction: Direction) -> Layer {
    Layer {
        masks: None,
        name: name.into(),
        kind: LayerKind::Routing,
        direction: Some(direction),
        pitch: pt(10, 10),
        offset: pt(0, 0),
        width: 4,
        r_kohm_per_um: None,
        c_ff_per_um: None,
        via_r_kohm: None,
    }
}

pub(crate) fn layers() -> Vec<Layer> {
    vec![
        layer("met1", Direction::Vertical),
        layer("met2", Direction::Horizontal),
        layer("met3", Direction::Vertical),
        layer("met4", Direction::Horizontal),
    ]
}

/// The layers `l`, no layer rules, 1000 DBU per micron, no manufacturing grid.
pub(crate) fn tech(l: &[Layer]) -> PinTech<'_> {
    PinTech {
        layers: l,
        rules: &[],
        dbu_per_micron: 1000,
        grid: 0,
    }
}

pub(crate) const MET1: LayerId = LayerId::new(0);
pub(crate) const MET2: LayerId = LayerId::new(1);
pub(crate) const MET3: LayerId = LayerId::new(2);

pub(crate) fn request() -> PinRequest {
    PinRequest {
        horizontal: vec!["met2".into()],
        vertical: vec!["met1".into(), "met3".into()],
        boundary: Some(PinBoundary::Die),
        min_spacing_tracks: Some(1),
        corner_keepout_um: Some(0.0),
    }
}

/// The geometry of [`request`] on tracks 0, 10, ..., 100 of every layer.
pub(crate) fn geometry() -> PinRules {
    let tracks = |_: LayerId, _: TrackDir| {
        vec![TrackPattern {
            start: 0,
            count: 11,
            step: 10,
            mask: None,
        }]
    };
    resolve(&tech(&layers()), &request(), &tracks).unwrap()
}

pub(crate) fn ports() -> Vec<String> {
    let mut v: Vec<String> = (0..10).map(|i| format!("p{i}")).collect();
    v.extend((0..4).map(|i| format!("d[{i}]")));
    v.push("tx_p".into());
    v.push("tx_n".into());
    v
}

/// The index of port `name` in [`ports`].
pub(crate) fn port(name: &str) -> usize {
    ports().iter().position(|p| p == name).unwrap()
}

/// The code and message of an error.
pub(crate) fn err<T: std::fmt::Debug>(r: Result<T, Diagnostic>) -> (String, String) {
    let e = r.unwrap_err();
    (e.code().as_str().to_owned(), e.message)
}
