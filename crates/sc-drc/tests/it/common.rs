//! Hand-made technologies and layouts.

use craft_core::geom::{Point, Rect};
use craft_db::library::{Direction, Layer, LayerKind, LayerRules};
use sc_drc::shape::rect;
use sc_drc::{Class, Engine, Measure, Owner, Partition, Rule, Scope, Shape, Tech};

/// `m1` (horizontal), `v1` (cut) and `m2` (vertical), all 100 wide, 1000 DBU per micron.
pub fn layers() -> Vec<Layer> {
    let l = |name: &str, kind, direction| Layer {
        masks: None,
        name: name.to_owned(),
        kind,
        direction,
        pitch: Point { x: 200, y: 200 },
        offset: Point { x: 0, y: 0 },
        width: 100,
        r_kohm_per_um: None,
        c_ff_per_um: None,
        via_r_kohm: None,
    };
    vec![
        l("m1", LayerKind::Routing, Some(Direction::Horizontal)),
        l("v1", LayerKind::Cut, None),
        l("m2", LayerKind::Routing, Some(Direction::Vertical)),
    ]
}

/// The technology with the rules `f` sets and manufacturing grid `grid`.
pub fn tech(grid: i32, f: impl FnOnce(&mut [LayerRules])) -> Tech {
    let mut rules = vec![LayerRules::default(); 3];
    f(&mut rules);
    Tech::new(&layers(), &rules, 1000, grid).0
}

/// A routed shape of net `net` on `layer`.
pub fn wire(layer: u16, net: u32, x0: i32, y0: i32, x1: i32, y1: i32) -> Shape {
    Shape {
        layer,
        owner: Owner::Net(net),
        rect: rect(x0, y0, x1, y1),
        class: Class::Routed,
        mask: None,
    }
}

/// The violations of a full check: rule, layer and rectangle.
pub fn check(t: &Tech, shapes: &[Shape]) -> Vec<(Rule, u16, Rect)> {
    check_in(t, shapes, Scope::Routed)
}

/// The violations of a full check: rule and measure.
pub fn measures(t: &Tech, shapes: &[Shape]) -> Vec<(Rule, Option<Measure>)> {
    let (e, _) = Engine::build(t.clone(), shapes.to_vec(), Scope::Routed).unwrap();
    sc_drc::check_full(&e, Partition::Adaptive)
        .unwrap()
        .into_iter()
        .map(|v| (v.rule, v.measure))
        .collect()
}

/// [`check`] in a scope.
pub fn check_in(t: &Tech, shapes: &[Shape], scope: Scope) -> Vec<(Rule, u16, Rect)> {
    let (e, _) = Engine::build(t.clone(), shapes.to_vec(), scope).unwrap();
    sc_drc::check_full(&e, Partition::Adaptive)
        .unwrap()
        .into_iter()
        .map(|v| (v.rule, v.layer, v.rect))
        .collect()
}
