//! A made-up interconnect model for tests, whose answers can be worked out by hand.
//!
//! The patterns have the charges of short formulas, and the reference rule gives the formulas back: a
//! neighbour has [`SIDE`] over its gap, a plane its value in [`BELOW`] or [`ABOVE`], and a crossing wire
//! acts [`REACH`] wider than it is.

use craft_rcmodel::Kit;
use craft_rcmodel::content::{
    Axis, CapacitanceSet, Content, Corner, Dielectric, Direction, Edge, Frame, GeometrySet, Layer,
    Metal, Record, Repeat, ResistanceSet, Role, Shape, Source, Sum, Table, ViaKind, ViaResistance,
    ViaValue, Wall, What, WireResistance,
};

/// The smallest drawn width and spacing of every layer in um.
pub const LEAST: f64 = 0.1;
/// The largest width of the patterns in um.
pub const WIDEST: f64 = 100.0;
/// The coupling to a neighbour in fF/um times the gap in um.
pub const SIDE: f64 = 0.01;
/// fF/um to a plane on the next layer below, on the second and on the third one. The substrate has
/// [`GROUND`], whatever its place.
pub const BELOW: [f64; 3] = [0.04, 0.02, 0.01];
/// fF/um to the substrate.
pub const GROUND: f64 = 0.005;
/// fF/um to a plane on the next layer above, on the second and on the third one.
pub const ABOVE: [f64; 3] = [0.03, 0.015, 0.0075];
/// How much wider than itself a crossing wire acts, in um.
pub const REACH: f64 = 0.05;
/// How much wider than itself a wire on the second layer acts, in um.
pub const FAR_REACH: f64 = 0.2;
/// The resistivity of the wires in ohm um at 25 degrees; it grows by a hundredth per degree.
pub const BULK: f64 = 2.0;
/// The thickness of the wires in um.
pub const THICKNESS: f64 = 0.2;
/// The charge of the end of a wire in fF.
pub const END: f64 = 0.004;
/// How far a neighbour acts past its end in um.
pub const END_REACH: f64 = 0.06;
/// The resistance of a via in ohm um2.
pub const VIA: f64 = 10.0;
/// The capacitance between two neighbouring layers in fF/um2: 0.8 um of a dielectric of permittivity 4.
pub const PLATES: f64 = 0.008_854_187_812_8 * 4.0 / 0.8;
/// The capacitance of the cuts of a via in fF, for cuts of [`CUTS`]: with neighbours at the smallest gap on all four sides,
/// and without any.
pub const CUT: f64 = 0.002;
pub const CUT_ALONE: f64 = 0.0016;
/// The same with a pin below or above.
pub const CUT_ON_PIN: f64 = 0.003;
pub const CUT_ON_PIN_ALONE: f64 = 0.0024;
/// The drawn sizes of the cuts with a capacitance in um.
pub const CUTS: [[f64; 2]; 2] = [[0.1, 0.1], [0.1, 0.2]];
/// Half the length of the patterns for ends in um.
const HALF: f64 = 1.0;
/// The largest gap of the patterns in um.
const FAR: f64 = 10.0;

/// What the patterns of a file are for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Second {
    /// The second layers are planes only.
    Plates,
    /// The file knows how the wires there act.
    Wires,
}

fn um(v: f64) -> Edge {
    Edge::At(vec![("um".to_owned(), v)])
}

fn sum(parts: &[(&str, f64)]) -> Sum {
    parts.iter().map(|(n, v)| ((*n).to_owned(), *v)).collect()
}

const ENDLESS: [Edge; 2] = [Edge::Endless, Edge::Endless];

fn shape(group: &str, layer: &str, x: [Edge; 2], y: [Edge; 2]) -> Shape {
    Shape {
        what: What::Metal {
            group: group.to_owned(),
            layer: layer.to_owned(),
        },
        floating: false,
        x,
        y,
        z: None,
        slope: None,
        linings: None,
        damage: None,
        repeat: None,
    }
}

/// A layer that is there everywhere.
fn plane(group: &str, layer: &str) -> Shape {
    shape(group, layer, ENDLESS, ENDLESS)
}

/// A wire along `y` with `count` neighbours that are `wide` times as wide.
fn wires(layer: &str, count: usize, wide: f64) -> Vec<Shape> {
    let at = |parts: &[(&str, f64)]| Edge::At(sum(parts));
    let mut out = vec![shape(
        "own",
        layer,
        [at(&[("w", -0.5)]), at(&[("w", 0.5)])],
        ENDLESS,
    )];
    let beside = [
        ("right", 1.0, [(0.5, 1.0), (0.5 + wide, 1.0)]),
        ("left", -1.0, [(0.5 + wide, 1.0), (0.5, 1.0)]),
    ];
    for (group, sign, sides) in beside.into_iter().take(count) {
        let side = |(w, g): (f64, f64)| at(&[("w", sign * w), ("g", sign * g)]);
        out.push(shape(group, layer, sides.map(side), ENDLESS));
    }
    out
}

fn axis(name: &str, points: &[f64]) -> Axis {
    Axis {
        sets: vec![name.to_owned()],
        points: points.iter().map(|p| vec![*p]).collect(),
    }
}

/// The axes of a pattern of `count` neighbours.
fn sizes(count: usize, widths: &[f64], gaps: [f64; 2]) -> Vec<Axis> {
    let mut out = vec![axis("w", widths)];
    if count > 0 {
        out.push(axis("g", &gaps));
    }
    out
}

/// The charge of each group at a point, whose parameters are asked for by name.
type Charges<'a> = &'a dyn Fn(&dyn Fn(&str) -> f64) -> Vec<(&'static str, f64)>;

/// A record whose charges are `of` the values of its parameters, by group.
fn record(pattern: String, shapes: Vec<Shape>, axes: Vec<Axis>, of: Charges<'_>) -> Record {
    let total: usize = axes.iter().map(|a| a.points.len()).product();
    let mut charge: Vec<(String, Vec<Option<f64>>)> = Vec::new();
    for point in 0..total {
        let mut rest = point;
        let mut at: Vec<(&str, f64)> = Vec::new();
        for a in axes.iter().rev() {
            let n = a.points.len();
            let values = &a.points[rest % n];
            at.extend(
                a.sets
                    .iter()
                    .map(String::as_str)
                    .zip(values.iter().copied()),
            );
            rest /= n;
        }
        let value = |name: &str| at.iter().find(|v| v.0 == name).map_or(f64::NAN, |v| v.1);
        for (group, c) in of(&value) {
            match charge.iter_mut().find(|g| g.0 == group) {
                Some(g) => g.1.push(Some(c)),
                None => charge.push((group.to_owned(), vec![Some(c)])),
            }
        }
    }
    Record {
        from: None,
        pattern,
        check: None,
        shapes,
        frame: Frame {
            ranges: [
                None,
                None,
                Some([sum(&[("um", 0.0)]), sum(&[("um", 99.0)])]),
            ],
            walls: [None, None, Some(Wall::Open), Some(Wall::Ground)],
        },
        per_box: false,
        axes,
        fixed: vec![],
        charge,
        potential: vec![],
        missing: vec![],
        asked: 0.001,
        reached: vec![Some(0.001)],
    }
}

/// The planes of a side of a wire, the nearest first: a layer, or `None` for the substrate. Nothing
/// above is not in the list.
fn planes(names: &[&str], i: usize, up: bool) -> Vec<Option<usize>> {
    let mut out: Vec<Option<usize>> = if up {
        (i + 1..names.len()).take(3).map(Some).collect()
    } else {
        (0..i).rev().take(3).map(Some).collect()
    };
    if !up && out.len() < 3 {
        out.push(None);
    }
    out
}

/// The charge on a plane on the side `up` of layer `i`, 0 for nothing.
fn plate(i: usize, up: bool, plane: Option<usize>) -> f64 {
    match (plane, up) {
        (Some(p), true) => ABOVE[p - i - 1],
        (None, true) => 0.0,
        (Some(p), false) => BELOW[i - p - 1],
        (None, false) => GROUND,
    }
}

/// The patterns of one layer.
struct Patterns<'a> {
    names: &'a [&'a str],
    i: usize,
    /// What an end has, and how far a neighbour acts past its end.
    end: [f64; 2],
    /// The smallest width and spacing.
    least: f64,
    out: Vec<Record>,
}

impl Patterns<'_> {
    /// How much wider than itself a crossing wire acts: no more than the smallest spacing lets it.
    fn reach(&self) -> f64 {
        REACH.min(self.least)
    }

    fn own(&self) -> &str {
        self.names[self.i]
    }

    fn name(&self, plane: Option<usize>, none: &str) -> String {
        plane.map_or_else(|| none.to_owned(), |p| self.names[p].to_owned())
    }

    /// Adds the planes below and above to the shapes.
    fn between(&self, shapes: &mut Vec<Shape>, [down, up]: [Option<usize>; 2]) {
        for (group, p) in [("below", down), ("above", up)] {
            if let Some(p) = p {
                shapes.push(plane(group, self.names[p]));
            }
        }
    }

    /// The charge on the planes below and above, by group; the substrate has a place always.
    fn on_planes(&self, [down, up]: [Option<usize>; 2]) -> Vec<(&'static str, f64)> {
        let mut out = vec![("ground", 0.0)];
        match down {
            Some(_) => out.push(("below", plate(self.i, false, down))),
            None => out[0].1 = GROUND,
        }
        if up.is_some() {
            out.push(("above", plate(self.i, true, up)));
        }
        out
    }

    /// Parallel wires between two planes.
    fn parallel(&mut self, planes: [Option<usize>; 2], wide: f64) {
        let on = self.on_planes(planes);
        for count in usize::from(wide.to_bits() != 1.0_f64.to_bits())..3 {
            let mut shapes = wires(self.own(), count, wide);
            self.between(&mut shapes, planes);
            let pattern = format!(
                "{} with {count} neighbours {wide} times as wide between {} and {}",
                self.own(),
                self.name(planes[0], "the substrate"),
                self.name(planes[1], "nothing")
            );
            let of = |v: &dyn Fn(&str) -> f64| {
                let beside = ["right", "left"].into_iter().take(count);
                let mut c: Vec<_> = beside.map(|n| (n, SIDE / v("g"))).collect();
                c.extend(&on);
                c
            };
            let axes = sizes(count, &[self.least, WIDEST], [self.least, FAR]);
            self.out.push(record(pattern, shapes, axes, &of));
        }
    }

    /// Wires of the next layer that cross on a side, with a plane behind them and one opposite.
    fn crossed(&mut self, up: bool, on: usize, behind: Option<usize>, opposite: Option<usize>) {
        let pair = if up {
            [opposite, behind]
        } else {
            [behind, opposite]
        };
        let (bare, there) = (self.on_planes(pair), plate(self.i, up, Some(on)));
        for count in [0, 2] {
            let mut shapes = wires(self.own(), count, 1.0);
            let sides = [-0.5, 0.5].map(|f| Edge::At(sum(&[("cw", f)])));
            let mut cross = shape("cross", self.names[on], ENDLESS, sides);
            cross.repeat = Some(Repeat {
                along_x: false,
                step: sum(&[("cw", 1.0), ("cs", 1.0)]),
                times: None,
            });
            shapes.push(cross);
            self.between(&mut shapes, pair);
            let pattern = format!(
                "{} with {count} neighbours crossed by {}, {} behind, {} opposite",
                self.own(),
                self.names[on],
                self.name(behind, if up { "nothing" } else { "the substrate" }),
                self.name(opposite, if up { "the substrate" } else { "nothing" })
            );
            let far = match (up, behind) {
                (true, _) => "above",
                (false, Some(_)) => "below",
                (false, None) => "ground",
            };
            let of = |v: &dyn Fn(&str) -> f64| {
                let part = (v("cw") + self.reach()) / (v("cw") + v("cs"));
                let beside = ["right", "left"].into_iter().take(count);
                let mut c: Vec<_> = beside.map(|n| (n, SIDE / v("g"))).collect();
                c.push(("cross", part * there));
                c.extend(bare.iter().map(|&(n, b)| {
                    // The substrate is behind a plane that is there, and then it has nothing.
                    (n, if n == far { (1.0 - part) * b } else { b })
                }));
                c
            };
            let mut axes = sizes(count, &[self.least, WIDEST], [self.least, FAR]);
            let all = [self.least, FAR];
            axes.push(Axis {
                sets: vec!["cw".to_owned(), "cs".to_owned()],
                points: all.iter().flat_map(|w| all.map(|s| vec![*w, s])).collect(),
            });
            self.out.push(record(pattern, shapes, axes, &of));
        }
    }

    /// A wire that ends past a crossing one. The end does nothing to that one: all it has is on the substrate.
    fn tip(&mut self, up: bool, on: usize, behind: Option<usize>, opposite: Option<usize>) {
        const PLACE: f64 = HALF - 0.25;
        let pair = if up {
            [opposite, behind]
        } else {
            [behind, opposite]
        };
        let least = self.least;
        let mut own = wires(self.own(), 0, 1.0);
        own[0].y = [um(0.0), um(HALF)];
        let sides = [-0.5, 0.5].map(|f| um(PLACE + f * least));
        let mut shapes = own;
        shapes.push(shape("x1", self.names[on], ENDLESS, sides));
        self.between(&mut shapes, pair);
        let pattern = format!(
            "{} ends past a wire of {}, {} behind, {} opposite",
            self.own(),
            self.names[on],
            self.name(behind, if up { "nothing" } else { "the substrate" }),
            self.name(opposite, if up { "the substrate" } else { "nothing" })
        );
        let far = match (up, behind) {
            (true, _) => "above",
            (false, Some(_)) => "below",
            (false, None) => "ground",
        };
        // What the crossing wire takes of the length.
        let taken = least + self.reach();
        let mut c = vec![("x1", taken * plate(self.i, up, Some(on)))];
        c.extend(self.on_planes(pair).iter().map(|&(n, b)| {
            let length = if n == far { HALF - taken } else { HALF };
            let end = if n == "ground" { self.end[0] } else { 0.0 };
            (n, length * b + end)
        }));
        let mut r = record(pattern, shapes, vec![], &|_| c.clone());
        r.fixed = vec![("w".to_owned(), least)];
        r.per_box = true;
        r.frame.ranges[1] = Some([sum(&[("um", 0.0)]), sum(&[("um", 2.0 * HALF)])]);
        r.frame.walls[1] = Some(Wall::Mirror);
        self.out.push(r);
    }

    /// Wires of the second layer along the wire, without and with crossing wires before them.
    fn row(
        &mut self,
        up: bool,
        [next, on]: [usize; 2],
        behind: Option<usize>,
        opposite: Option<usize>,
    ) {
        const PITCH: f64 = 2.0;
        let pair = if up {
            [opposite, behind]
        } else {
            [behind, opposite]
        };
        let planes = self.on_planes(pair);
        let full = plate(self.i, up, Some(on));
        for (crossed, count) in [(false, 0), (false, 2), (true, 0), (true, 2)] {
            let mut shapes = wires(self.own(), count, 1.0);
            let at = |v: f64| Edge::At(sum(&[("shift", 1.0), ("um", v)]));
            let mut row = shape("row", self.names[on], [at(-0.5), at(0.5)], ENDLESS);
            row.repeat = Some(Repeat {
                along_x: true,
                step: sum(&[("um", PITCH)]),
                times: None,
            });
            shapes.push(row);
            // The first size of the patterns of crossing wires.
            let part = (self.least + self.reach()) / (2.0 * self.least);
            if crossed {
                let y = [-0.5, 0.5].map(|f| um(f * self.least));
                let mut cross = shape("cross", self.names[next], ENDLESS, y);
                cross.repeat = Some(Repeat {
                    along_x: false,
                    step: sum(&[("um", 2.0 * self.least)]),
                    times: None,
                });
                shapes.push(cross);
            }
            self.between(&mut shapes, pair);
            let pattern = format!(
                "{} with {count} neighbours, wires of {} along, crossed: {crossed}, {} opposite",
                self.own(),
                self.names[on],
                self.name(opposite, "nothing")
            );
            let of = |v: &dyn Fn(&str) -> f64| {
                let beside = ["right", "left"].into_iter().take(count);
                let mut c: Vec<_> = beside.map(|n| (n, SIDE / v("g"))).collect();
                let left = if crossed { 1.0 - part } else { 1.0 };
                c.push(("row", left * full * (FAR_REACH + self.least) / PITCH));
                if crossed {
                    c.push(("cross", part * plate(self.i, up, Some(next))));
                }
                c.extend(&planes);
                c
            };
            let mut axes = sizes(count, &[self.least], [self.least, FAR]);
            axes.push(axis("shift", &[0.0, 0.5, 1.0]));
            self.out.push(record(pattern, shapes, axes, &of));
        }
    }

    /// Wires that stop, between two planes: the second ones of both sides, or `close`, the next ones, where only neighbours
    /// stop.
    fn ends(&mut self, planes: [Option<usize>; 2], close: bool) {
        let on = self.on_planes(planes);
        let length = 2.0 * HALF;
        let stop = || [um(0.0), um(HALF)];
        for (w, others) in [(self.least, true), (WIDEST, false)] {
            for (count, what) in [(0, 0), (2, 0), (0, 1), (2, 1), (2, 2)] {
                if what == 2 && !others || close && (what == 1 || !others) {
                    continue;
                }
                let mut shapes = wires(self.own(), count, 1.0);
                for (k, s) in shapes.iter_mut().enumerate() {
                    if what == 1 && k == 0 || what == 2 && k > 0 {
                        s.y = stop();
                    }
                    s.linings = Some(vec![]);
                    s.damage = Some(vec![sum(&[("um", 0.0)])]);
                }
                self.between(&mut shapes, planes);
                let pattern = format!(
                    "{} with {count} neighbours, {w} wide, stop {what}{}",
                    self.own(),
                    if close { ", close" } else { "" }
                );
                let of = |v: &dyn Fn(&str) -> f64| {
                    let beside = ["right", "left"].into_iter().take(count);
                    let part = match what {
                        0 => 1.0,
                        1 => 0.5,
                        _ => (HALF + self.end[1]) / length,
                    };
                    let mut c: Vec<_> =
                        beside.map(|n| (n, part * length * SIDE / v("g"))).collect();
                    let planes = if what == 1 { 0.5 } else { 1.0 } * length;
                    c.extend(on.iter().map(|(n, b)| (*n, planes * b)));
                    if what == 1 {
                        // All of the end is on the substrate.
                        c.iter_mut()
                            .filter(|c| c.0 == "ground")
                            .for_each(|c| c.1 += self.end[0]);
                    }
                    c
                };
                let axes = if count > 0 {
                    vec![axis("g", &[self.least, FAR])]
                } else {
                    vec![]
                };
                let mut r = record(pattern, shapes, axes, &of);
                r.fixed = vec![("w".to_owned(), w)];
                r.per_box = true;
                r.frame.ranges[1] = Some([sum(&[("um", 0.0)]), sum(&[("um", length)])]);
                r.frame.walls[1] = Some(Wall::Mirror);
                self.out.push(r);
            }
        }
    }

    fn all(mut self, second: Second) -> Vec<Record> {
        let below = planes(self.names, self.i, false);
        let above = planes(self.names, self.i, true);
        let mut pairs = Vec::new();
        for &b in below.iter().chain(&[None]) {
            for &a in above.iter().chain(&[None]) {
                if !pairs.contains(&[b, a]) {
                    pairs.push([b, a]);
                }
            }
        }
        let near = [below[0], above.first().copied().flatten()];
        for &pair in &pairs {
            self.parallel(pair, 1.0);
        }
        let mut extremes = vec![near, [None, None]];
        extremes.dedup();
        for pair in extremes {
            for wide in [2.0 / 3.0, 2.0] {
                self.parallel(pair, wide);
            }
        }
        // For a side below, the second layer above, else the first one. With one layer above, both it and
        // nothing.
        let mut over = vec![above.get(1).or(above.first()).copied().flatten()];
        if above.len() == 1 {
            over.push(None);
        }
        let under = below.get(1).copied().flatten();
        for (up, planes, opposites) in [(false, &below, over), (true, &above, vec![under])] {
            let Some(&Some(next)) = planes.first() else {
                continue;
            };
            let at = |k: usize| planes.get(k).copied().flatten();
            self.tip(up, next, at(1), opposites[0]);
            for &opposite in &opposites {
                self.crossed(up, next, at(1), opposite);
                if let Some(on) = at(1) {
                    self.crossed(up, next, at(2), opposite);
                    if second == Second::Wires {
                        self.row(up, [next, on], at(2), opposite);
                    }
                }
            }
        }
        // With one layer above, that one.
        let far = [under, above.get(1).or(above.first()).copied().flatten()];
        self.ends(far, false);
        if near != far {
            self.ends(near, true);
        }
        self.out
    }
}

/// A via between two metals of the net, each between two wires of others, and the same without the cut: close and far
/// from these, and with a pin below or above.
fn cuts(names: &[&str], k: usize) -> Vec<Record> {
    let mut out = Vec::new();
    for size in CUTS {
        for pin in [None, Some(0), Some(1)] {
            for (gap, adds) in [
                (LEAST, [CUT, CUT_ON_PIN]),
                (FAR, [CUT_ALONE, CUT_ON_PIN_ALONE]),
            ] {
                let adds = adds[usize::from(pin.is_some())];
                out.extend([true, false].map(|with| cut(names, k, size, (pin, gap, adds), with)));
            }
        }
    }
    out
}

/// One pattern of [`cuts`]: with a pin, a gap and what the cut adds there.
fn cut(
    names: &[&str],
    k: usize,
    size: [f64; 2],
    (pin, gap, adds): (Option<usize>, f64, f64),
    with: bool,
) -> Record {
    let span = |half: f64| [um(-half), um(half)];
    let mut shapes = Vec::new();
    for (i, layer) in [names[k - 1], names[k]].into_iter().enumerate() {
        // The wires of the lower layer run along y, and those of the upper one along x.
        let (own, past) = if pin == Some(i) {
            ("own_rest", 0.25 * LEAST)
        } else {
            ("own", 0.0)
        };
        let across = 0.5 * size[i];
        let along = 0.5 * size[1 - i] + past;
        let turned = |across: [Edge; 2], along: [Edge; 2]| {
            if i == 0 {
                (across, along)
            } else {
                (along, across)
            }
        };
        let (x, y) = turned(span(across), span(along));
        shapes.push(shape(own, layer, x, y));
        let (near, far) = (across + gap, across + gap + LEAST);
        for side in [[um(-far), um(-near)], [um(near), um(far)]] {
            let (x, y) = turned(side, ENDLESS);
            shapes.push(shape("side", layer, x, y));
        }
    }
    if with {
        let [x, y] = size.map(|s| span(0.5 * s));
        let what = What::Cut {
            group: "own".to_owned(),
            via: via(names, k),
        };
        shapes.push(Shape {
            what,
            ..shape("own", names[k], x, y)
        });
    }
    let pattern = format!(
        "{} of {size:?}, {gap} from others, pin {pin:?}, with the cut: {with}",
        via(names, k)
    );
    let charge = 0.1 + if with { adds } else { 0.0 };
    let mut r = record(pattern, shapes, vec![], &|_| {
        vec![("side", charge), ("ground", 0.01)]
    });
    r.per_box = true;
    let range = || Some([sum(&[("um", -20.0)]), sum(&[("um", 20.0)])]);
    r.frame.ranges[0] = range();
    r.frame.ranges[1] = range();
    r.frame.walls[0] = Some(Wall::Mirror);
    r.frame.walls[1] = Some(Wall::Mirror);
    r
}

/// The change of the resistances with the temperature.
fn warm() -> Vec<[f64; 3]> {
    vec![[1.0, 0.01, 0.0]]
}

fn via(names: &[&str], k: usize) -> String {
    format!("{}_{}", names[k - 1], names[k])
}

fn layers(names: &[&str], least: f64) -> Vec<(String, Layer)> {
    let layer = |name: &&str| {
        let layer = Layer {
            role: Role::Routing,
            direction: Direction::Both,
            width: [Some(least), None],
            spacing: least,
            masks: vec![],
            unmasked: None,
            stands_for: None,
            aliases: vec![],
        };
        ((*name).to_owned(), layer)
    };
    names.iter().map(layer).collect()
}

fn vias(names: &[&str]) -> Vec<(String, ViaKind)> {
    let kind = |k: usize| {
        let kind = ViaKind {
            lower: Some(names[k - 1].to_owned()),
            upper: names[k].to_owned(),
            sizes: None,
            aliases: vec![],
        };
        (via(names, k), kind)
    };
    (1..names.len()).map(kind).collect()
}

fn geometry(names: &[&str]) -> GeometrySet {
    let metal = |(i, name): (u32, &&str)| {
        let metal = Metal {
            from: None,
            bottom: f64::from(i) + 1.0,
            thickness: THICKNESS,
            slope: None,
            linings: None,
            damage: None,
            bias: vec![],
            bottom_move: None,
            thickness_change: None,
            line_ends: None,
            mask_factor: None,
        };
        ((*name).to_owned(), metal)
    };
    GeometrySet {
        from: None,
        like: None,
        dielectrics: Some(vec![Dielectric {
            from: None,
            name: "oxide".to_owned(),
            bottom: 0.0,
            top: 50.0,
            permittivity: 4.0,
        }]),
        above: Some(1.0),
        metals: (0..).zip(names).map(metal).collect(),
        vias: vec![],
    }
}

fn resistance(names: &[&str]) -> ResistanceSet {
    let wire = |n: &&str| {
        let wire = WireResistance {
            from: None,
            is_square: false,
            value: Table::Number(BULK),
            bias: None,
            coefficients: Some(warm()),
        };
        ((*n).to_owned(), wire)
    };
    let cut = |k: usize| {
        let value = ViaResistance {
            from: None,
            value: ViaValue::PerArea(VIA),
            cover: None,
            coefficients: Some(warm()),
        };
        (via(names, k), value)
    };
    ResistanceSet {
        from: None,
        like: None,
        nominal_temperature: Some(25.0),
        wires: names.iter().map(wire).collect(),
        vias: (1..names.len()).map(cut).collect(),
    }
}

/// The content of a file with the one corner `test` and one layer for each name, from the bottom up, and
/// a via between each two.
///
/// Nothing differs from what is drawn, and there are no masks. The capacitance does not depend on the
/// width of the wire, and that to the planes not on the neighbours.
#[must_use]
pub fn content(names: &[&str], second: Second) -> Content {
    made(names, second, [END, END_REACH], LEAST)
}

/// [`content()`] with ends that do nothing, for a test of something else.
#[must_use]
pub fn blunt(names: &[&str], second: Second) -> Content {
    made(names, second, [0.0; 2], LEAST)
}

/// [`content()`] for layers that are a hundred times finer.
#[must_use]
pub fn fine(names: &[&str]) -> Content {
    made(names, Second::Plates, [END, END_REACH], LEAST / 100.0)
}

fn made(names: &[&str], second: Second, end: [f64; 2], least: f64) -> Content {
    let source = Source {
        title: "made up for tests".to_owned(),
        revision: "1".to_owned(),
        licence: "none needed".to_owned(),
        url: None,
        sha256: None,
    };
    let corner = Corner {
        geometry: "drawn".to_owned(),
        resistance: "bulk".to_owned(),
        capacitance: "formulas".to_owned(),
    };
    let mut out = Content {
        name: "made up for tests".to_owned(),
        drawn_scale: 1.0,
        sources: vec![("none".to_owned(), source)],
        layers: layers(names, least),
        vias: vias(names),
        geometry: vec![("drawn".to_owned(), geometry(names))],
        resistance: vec![("bulk".to_owned(), resistance(names))],
        capacitance: vec![],
        corners: vec![("test".to_owned(), corner)],
        left_out: vec![],
        incomplete: None,
        notes: None,
    };
    let patterns = (0..names.len()).flat_map(|i| {
        let out = Vec::new();
        let all = Patterns {
            names,
            i,
            end,
            least,
            out,
        };
        all.all(second)
    });
    let set = CapacitanceSet {
        from: None,
        like: None,
        geometry: "drawn".to_owned(),
        solved_for: craft_rcmodel::solved_for(&out, "drawn").unwrap_or_default(),
        by: "formulas".to_owned(),
        capacitors: vec![],
        checked: vec![],
        patterns: patterns
            .chain((1..names.len()).flat_map(|k| cuts(names, k)))
            .collect(),
    };
    out.capacitance.push(("formulas".to_owned(), set));
    out
}

/// The bytes of a file with this content.
///
/// # Panics
/// When the writer refuses it, with its reasons.
#[must_use]
pub fn bytes(content: Content) -> Vec<u8> {
    match Kit::new(content) {
        Ok(kit) => kit.write().into_bytes(),
        Err(faults) => panic!("the made-up file is not valid: {faults:?}"),
    }
}

/// A file with this content and its corner `test`, ready for questions.
///
/// # Panics
/// When the file is not valid, with the reason.
#[must_use]
pub fn ready(content: Content) -> crate::Corner {
    match crate::Corner::read("made up", &bytes(content), "test", &[]) {
        Ok(c) => c,
        Err(d) => panic!("the made-up file is not valid: {d:?}"),
    }
}

/// The corner `test` of [`content()`] with second layers that are planes only.
#[must_use]
pub fn corner(names: &[&str]) -> crate::Corner {
    ready(content(names, Second::Plates))
}
