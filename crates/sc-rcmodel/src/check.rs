//! What has to hold between the parts of a file. The reader and the writer share it, so the reader takes
//! what the writer writes.

use std::cell::Cell;
use std::collections::BTreeSet;

use crate::at::MOST;
use crate::content::{
    Axis, ByMasks, Content, Edge, Frame, From, GeometrySet, Layer, LineEnds, Metal, Named,
    Quantity, Record, Shape, Sizes, Sum, Table, What, find,
};
use crate::fault::{Code, Fault, RCM0102, RCM0106, RCM0107};
use crate::json::Limits;
use crate::steps;
use crate::write::Geometry;

/// Two lengths in um that differ by less are the same.
pub(crate) const SAME: f64 = 1e-6;

/// What a record has too much of, if anything: to look at its shapes at each point has a cost that is none of the length of
/// the file. `terms` is what may still come of them in the file.
pub(crate) fn too_much(r: &Record, limits: &Limits, terms: &Cell<usize>) -> Option<String> {
    let points = r.points();
    if points > limits.points {
        return Some(format!("more than {} points of a record", limits.points));
    }
    let sets = r.axes.iter().map(|a| a.sets.len()).sum::<usize>();
    if sets + r.fixed.len() > limits.parameters {
        let most = limits.parameters;
        return Some(format!("more than {most} parameters of a record"));
    }
    let of = |s: &Shape| {
        let linings = s.linings.as_ref().map_or(0, Vec::len);
        1 + linings + sums(s).into_iter().map(Named::len).sum::<usize>()
    };
    let all = r.shapes.iter().map(of).sum::<usize>();
    let Some(left) = terms.get().checked_sub(points.saturating_mul(all)) else {
        let most = limits.terms;
        return Some(format!(
            "more than {most} terms of records, each at all points of its record"
        ));
    };
    terms.set(left);
    None
}

/// The numbers of a table, and two for each list of masks that it is for.
fn numbers(t: &Table) -> usize {
    match t {
        Table::Number(_) => 1,
        Table::Grid(g) => g.values.len() + g.axes.iter().map(|a| a.points.len()).sum::<usize>(),
    }
}

fn numbers_by_masks(all: &[ByMasks]) -> usize {
    let one = |e: &ByMasks| numbers(&e.table) + 2 * e.pairs.as_ref().map_or(0, Vec::len);
    all.iter().map(one).sum()
}

/// The numbers of a set of geometry, but for the few that each metal and each dielectric has.
fn size(set: &GeometrySet) -> usize {
    let metal = |m: &Metal| {
        let steps = m.bias.iter().map(Vec::as_slice);
        let ends = m.line_ends.iter();
        let ends = ends.flat_map(|e| [Some(&e.by_masks), e.cut_apart.as_ref()]);
        let lists = steps
            .chain(ends.flatten().map(Vec::as_slice))
            .chain(m.mask_factor.as_deref());
        let damage = m.damage.iter().map(|d| &d.side);
        let change = m.thickness_change.iter().map(|t| {
            let terms = t.ranges.iter().map(|r| 1 + 3 * r.terms.len());
            terms.sum::<usize>() + 3 * t.density_limits.as_ref().map_or(0, Vec::len)
        });
        lists.map(numbers_by_masks).sum::<usize>()
            + damage.chain(&m.bottom_move).map(numbers).sum::<usize>()
            + change.sum::<usize>()
            + 4 * m.linings.as_ref().map_or(0, Vec::len)
    };
    let cuts = set
        .vias
        .iter()
        .map(|(_, b)| numbers(&b.shorter) + numbers(&b.longer));
    set.metals.iter().map(|(_, m)| metal(m)).sum::<usize>()
        + cuts.sum::<usize>()
        + 3 * set.dielectrics.as_ref().map_or(0, Vec::len)
}

/// What a file has more of than it can: each of these is looked through for each use of a name, or for each corner.
fn bounds(c: &Content, limits: &Limits) -> Vec<Fault> {
    let counts = [
        ("sources", c.sources.len(), limits.names, "sources"),
        ("layers", c.layers.len(), limits.names, "layers"),
        ("vias", c.vias.len(), limits.names, "kinds of vias"),
        ("corners", c.corners.len(), limits.names, "corners"),
        ("geometry", c.geometry.len(), limits.sets, "sets"),
        ("resistance", c.resistance.len(), limits.sets, "sets"),
        ("capacitance", c.capacitance.len(), limits.sets, "sets"),
    ];
    let counts = counts.map(|(place, n, most, what)| (place.to_owned(), n, most, what));
    let masks = c.layers.iter().map(|(name, l)| {
        let place = format!("layers.{name}.masks");
        (place, l.masks.len(), limits.masks, "masks")
    });
    let sets = c.geometry.iter().map(|(name, s)| {
        let place = format!("geometry.{name}");
        (place, size(s), limits.geometry, "numbers")
    });
    let all = counts.into_iter().chain(masks).chain(sets);
    all.filter(|(_, n, most, _)| n > most)
        .map(|(place, _, most, what)| {
            Fault::new(RCM0102, &place, format!("more than {most} {what}"))
        })
        .collect()
}

/// The parameters of a record: each that is set, once.
fn parameters(r: &Record, out: &mut Vec<String>) -> BTreeSet<String> {
    let mut all = BTreeSet::new();
    let sets = r.axes.iter().flat_map(|a| &a.sets);
    for name in sets.chain(r.fixed.iter().map(|(n, _)| n)) {
        if name == "um" || !all.insert(name.clone()) {
            out.push(format!("the parameter `{name}` is set twice, or is `um`"));
        }
    }
    all
}

fn sums(shape: &Shape) -> Vec<&Sum> {
    let edges = shape.x.iter().chain(&shape.y);
    let mut all: Vec<&Sum> = edges.filter_map(Edge::place).collect();
    all.extend(shape.z.iter().flatten());
    all.extend(shape.damage.iter().flatten());
    all.extend(shape.repeat.iter().map(|r| &r.step));
    if let What::Times { times, .. } = &shape.what {
        all.push(times);
    }
    all
}

fn axis(a: &Axis, out: &mut Vec<String>) {
    if a.sets.is_empty() || a.points.is_empty() {
        out.push("an axis sets nothing or has no points".to_owned());
        return;
    }
    if a.points.iter().any(|p| p.len() != a.sets.len()) {
        out.push("a point has not one value for each parameter of its axis".to_owned());
        return;
    }
    let good = if a.sets.len() == 1 {
        a.points.is_sorted_by(|p, q| p < q)
    } else {
        let bits = |p: &Vec<f64>| p.iter().map(|x| x.to_bits()).collect::<Vec<_>>();
        let all: BTreeSet<_> = a.points.iter().map(bits).collect();
        all.len() == a.points.len()
    };
    if !good {
        out.push(format!(
            "the points of `{}` do not increase, or one is there twice",
            a.sets.join("`, `")
        ));
    }
}

/// The groups that have a charge, and those that have a potential.
fn groups(r: &Record, out: &mut Vec<String>) -> [BTreeSet<String>; 2] {
    let (mut charged, mut floating) = (BTreeSet::new(), BTreeSet::new());
    let mut own = false;
    for s in &r.shapes {
        let (What::Metal { group, .. } | What::Cut { group, .. }) = &s.what else {
            if s.floating {
                out.push("a shape without a group floats".to_owned());
            }
            continue;
        };
        match (group.as_str(), s.floating) {
            ("ground", _) | ("own" | "own_rest", true) => {
                out.push(format!("the group `{group}` cannot have such a shape"));
            }
            ("own", false) => own = true,
            ("own_rest", false) => {}
            (_, true) => {
                floating.insert(group.clone());
            }
            (_, false) => {
                charged.insert(group.clone());
            }
        }
    }
    if !own {
        out.push("no shape is `own`".to_owned());
    }
    if let Some(both) = charged.intersection(&floating).next() {
        out.push(format!("the group `{both}` floats in part"));
    }
    charged.insert("ground".to_owned());
    [charged, floating]
}

/// The points without a result, by their place in the lists of values.
fn places(r: &Record, out: &mut Vec<String>) -> BTreeSet<usize> {
    let mut all = BTreeSet::new();
    for m in &r.missing {
        let fits = m.at.len() == r.axes.len()
            && m.at
                .iter()
                .zip(&r.axes)
                .all(|(i, a)| (*i as usize) < a.points.len());
        if !fits {
            out.push("`missing` has a place that is not on the axes".to_owned());
            continue;
        }
        let place = m.at.iter().zip(&r.axes);
        let place = place.fold(0, |p, (i, a)| p * a.points.len() + *i as usize);
        if !all.insert(place) {
            out.push("`missing` has a place twice".to_owned());
        }
    }
    all
}

/// Checks the values of a record against its axes and its groups. What comes after the lists of values have the right
/// length looks at each point.
fn values(r: &Record, out: &mut Vec<String>) {
    let [charged, floating] = groups(r, out);
    let count = r.points();
    let gone = places(r, out);
    let names = |n: &Named<Vec<Option<f64>>>| n.iter().map(|(g, _)| g.clone()).collect();
    let (charge, potential): (BTreeSet<String>, BTreeSet<String>) =
        (names(&r.charge), names(&r.potential));
    if charge != charged {
        out.push("`charge` has not one list for each group and the ground".to_owned());
    }
    if !potential.is_subset(&floating) {
        out.push("`potential` has a group that does not float".to_owned());
    }
    if !out.is_empty() {
        return;
    }
    let lists = r.charge.iter().chain(&r.potential);
    for (name, list) in lists {
        if list.len() != count {
            out.push(format!(
                "`{name}` has {} values for {count} points",
                list.len()
            ));
            return;
        }
        let right = |(i, v): (usize, &Option<f64>)| v.is_none() == gone.contains(&i);
        if !list.iter().enumerate().all(right) {
            out.push(format!(
                "`null` in `{name}` and the places in `missing` are not the same"
            ));
        }
    }
    let reached = |i: usize| {
        let one = if r.reached.len() == 1 { 0 } else { i };
        r.reached.get(one).copied().flatten()
    };
    let one = r.reached.len() == 1 && r.reached.iter().all(Option::is_some);
    let each =
        r.reached.len() == count && (0..count).all(|i| reached(i).is_none() == gone.contains(&i));
    if !(one || each) || r.reached.iter().flatten().any(|x| *x < 0.0) {
        out.push("`reached` is not one number or one for each point with a result".to_owned());
        return;
    }
    for i in (0..count).filter(|i| !gone.contains(i)) {
        let all = r.charge.iter().filter_map(|(_, l)| l.get(i)?.as_ref());
        let total: f64 = all.clone().sum();
        let least = all.fold(0.0_f64, |m, x| m.min(*x));
        if total <= 0.0 || -least > reached(i).unwrap_or(0.0) * total {
            out.push(format!("a charge at point {i} is below 0"));
            return;
        }
    }
    let between = |x: &f64| (0.0..=1.0).contains(x);
    let potentials = r.potential.iter().flat_map(|(_, l)| l).flatten();
    if !potentials.clone().all(between) {
        out.push("a potential is not between 0 and 1".to_owned());
    }
}

/// Whether each shape that is repeated leaves something between itself and the next one, at every point.
fn repeats(r: &Record, out: &mut Vec<String>) {
    let repeated = || {
        r.shapes
            .iter()
            .filter_map(|s| Some((s, s.repeat.as_ref()?)))
    };
    if repeated().next().is_none() {
        return;
    }
    for i in 0..r.points() {
        steps::count(1);
        // The last axis is the one that changes from point to point.
        let (mut left, mut at) = (i, r.fixed.clone());
        for a in r.axes.iter().rev() {
            let point = a.points.get(left % a.points.len()).into_iter().flatten();
            at.extend(a.sets.iter().cloned().zip(point.copied()));
            left /= a.points.len();
        }
        let value = |sum: &Sum| -> f64 {
            let of = |name: &String| at.iter().find(|(n, _)| n == name).map_or(1.0, |(_, v)| *v);
            sum.iter().map(|(name, k)| k * of(name)).sum()
        };
        for (s, again) in repeated() {
            let [low, high] = if again.along_x { &s.x } else { &s.y };
            let size = low.place().zip(high.place());
            let size = size.map_or(f64::INFINITY, |(a, b)| value(b) - value(a));
            if !(size > 0.0 && value(&again.step) > size + SAME) {
                out.push(format!(
                    "a repeated shape touches the next one at point {i}, or has no size"
                ));
                return;
            }
        }
    }
}

/// What is wrong with a record by itself.
pub(crate) fn record(r: &Record) -> Vec<String> {
    let mut out = Vec::new();
    let set = parameters(r, &mut out);
    for a in &r.axes {
        axis(a, &mut out);
    }
    let Frame { ranges, .. } = &r.frame;
    let all = r.shapes.iter().flat_map(sums);
    for s in all.chain(ranges.iter().flatten().flatten()) {
        if s.is_empty() {
            out.push("a sum has no parameter".to_owned());
        }
        for (name, _) in s {
            if name != "um" && !set.contains(name) {
                out.push(format!("the parameter `{name}` has no value"));
            }
        }
    }
    for s in &r.shapes {
        let flat = matches!(s.what, What::Dielectric { .. });
        if flat && s.z.is_none() {
            out.push("a dielectric has no `z`".to_owned());
        }
        let is_metal = matches!(s.what, What::Metal { .. });
        if !is_metal && (s.linings.is_some() || s.damage.is_some()) {
            out.push("only the metal of a layer has `linings` and `damage`".to_owned());
        }
    }
    if out.is_empty() {
        values(r, &mut out);
    }
    // Without a value for each point of the axes it has other points than the record says.
    if out.is_empty() {
        repeats(r, &mut out);
    }
    out
}

/// Notes what does not hold in a file.
struct Checker<'a> {
    content: &'a Content,
    faults: Vec<Fault>,
}

impl Checker<'_> {
    fn add(&mut self, code: Code, place: &str, text: impl Into<String>) {
        // All of these are errors, and a file that is wrong all over needs no longer list.
        if self.faults.len() < MOST {
            self.faults.push(Fault::new(code, place, text));
        }
    }

    fn there<T>(&mut self, all: &[(String, T)], name: &str, place: &str) -> bool {
        let there = find(all, name).is_some();
        if !there {
            self.add(RCM0107, place, format!("there is no `{name}`"));
        }
        there
    }

    /// A shape gets its height from the metal of its layer. Without a geometry set there is another fault.
    fn has_metal(&mut self, geometry: Option<&Geometry>, layer: &str, place: &str) {
        if geometry.is_some_and(|g| g.metal(layer).is_none()) {
            let text = format!("the geometry set has no metal of `{layer}`");
            self.add(RCM0107, place, text);
        }
    }

    /// A resistance or a capacitance is above 0.
    fn above(&mut self, t: &Table, place: &str) {
        if t.least() <= 0.0 {
            self.add(RCM0106, place, "a value is not above 0");
        }
    }

    /// The axes of a table have to be some of these, each once.
    fn axes(&mut self, t: &Table, place: &str, allowed: &[(Quantity, &[Sizes])], need: usize) {
        let Table::Grid(g) = t else { return };
        let fits = |a: &crate::content::TableAxis| {
            let known = allowed.iter().find(|(q, _)| *q == a.name);
            known.is_some_and(|(_, sizes)| sizes.contains(&a.sizes))
        };
        let different = g
            .axes
            .iter()
            .enumerate()
            .all(|(i, a)| g.axes.iter().take(i).all(|b| b.name != a.name));
        if !g.axes.iter().all(fits) || !different || g.axes.len() < need {
            self.add(
                RCM0106,
                place,
                "the axes of the table are not those that it can have here",
            );
        }
    }

    fn by_masks(
        &mut self,
        all: &[ByMasks],
        place: &str,
        layer: &Layer,
        allowed: &[(Quantity, &[Sizes])],
    ) {
        for (i, e) in all.iter().enumerate() {
            self.axes(&e.table, &format!("{place}[{i}]"), allowed, 1);
            let mut masks = e.pairs.iter().flatten().flatten();
            if !masks.all(|m| layer.masks.contains(m)) {
                let text = "the layer does not have one of these masks";
                self.add(RCM0107, &format!("{place}[{i}]"), text);
            }
        }
    }

    fn metal(&mut self, m: &Metal, place: &str, layer: &Layer) {
        const DRAWN: &[Sizes] = &[Sizes::Drawn];
        const ANY: &[Sizes] = &[Sizes::Drawn, Sizes::Silicon];
        let both = [(Quantity::Width, DRAWN), (Quantity::Spacing, DRAWN)];
        let bias = [(Quantity::Width, ANY), (Quantity::Spacing, ANY)];
        for (i, step) in m.bias.iter().enumerate() {
            self.by_masks(step, &format!("{place}.bias[{i}]"), layer, &bias);
        }
        if let Some(t) = &m.bottom_move {
            self.axes(t, &format!("{place}.bottom_move"), &both, 1);
        }
        if let Some(d) = &m.damage {
            self.axes(&d.side, &format!("{place}.damage"), &both, 1);
            if d.bottom >= d.top {
                self.add(RCM0106, &format!("{place}.damage"), "it has no height");
            }
        }
        if let Some(f) = &m.mask_factor {
            let spacing = [(Quantity::Spacing, DRAWN)];
            self.by_masks(f, &format!("{place}.mask_factor"), layer, &spacing);
            let low = |t: &Table| match t {
                Table::Number(x) => *x <= 0.0,
                Table::Grid(g) => g.values.iter().any(|x| *x <= 0.0),
            };
            if f.iter().any(|e| low(&e.table)) {
                let text = "a factor is not above 0";
                self.add(RCM0106, &format!("{place}.mask_factor"), text);
            }
        }
        if let Some(LineEnds {
            by_masks,
            cut_apart,
            ..
        }) = &m.line_ends
        {
            let ends = [
                (Quantity::Width, DRAWN),
                (Quantity::Gap, DRAWN),
                (Quantity::Facing, DRAWN),
                (Quantity::Length, DRAWN),
            ];
            self.by_masks(by_masks, &format!("{place}.line_ends"), layer, &ends);
            let place = format!("{place}.line_ends.cut_apart");
            let cut_apart = cut_apart.as_deref().unwrap_or_default();
            self.by_masks(cut_apart, &place, layer, &[(Quantity::Gap, DRAWN)]);
            if cut_apart
                .iter()
                .any(|e| matches!(e.table, Table::Number(_)))
            {
                let text = "a table without gaps does not say up to which one it counts";
                self.add(RCM0106, &place, text);
            }
        }
        if let Some(t) = &m.thickness_change {
            let last = t.ranges.last().is_some_and(|r| r.up_to.is_none());
            let before = t.ranges.iter().rev().skip(1).rev();
            let before: Option<Vec<f64>> = before.map(|r| r.up_to).collect();
            let increase = before.is_some_and(|b| b.is_sorted_by(|a, b| a < b));
            let limits = t.density_limits.iter().flatten();
            let limits_fit = limits.clone().all(|[_, a, b]| a <= b)
                && t.density_limits
                    .as_ref()
                    .is_none_or(|l| !l.is_empty() && l.is_sorted_by(|a, b| a[0] < b[0]));
            let sizes = [t.sizes, t.density].contains(&Sizes::None);
            let range = t.limits.is_none_or(|[a, b]| a <= b);
            if !(last && increase && limits_fit && range) || sizes {
                let text = "its ranges or its limits are not in order, or a size is `none`";
                self.add(RCM0106, &format!("{place}.thickness_change"), text);
            }
        }
    }

    fn geometry(&mut self, name: &str, set: &GeometrySet) {
        let place = format!("geometry.{name}");
        if set.like.is_none() && (set.dielectrics.is_none() || set.above.is_none()) {
            let text = "a set that is like none needs `dielectrics` and `above`";
            self.add(RCM0106, &place, text);
        }
        if let Some(all) = &set.dielectrics {
            let mut top = 0.0;
            for d in all {
                if (d.bottom - top).abs() > SAME || d.top <= d.bottom {
                    let text = "the dielectrics do not begin at 0, or leave a space";
                    self.add(RCM0106, &format!("{place}.dielectrics"), text);
                    break;
                }
                top = d.top;
            }
        }
        for (layer, m) in &set.metals {
            let place = format!("{place}.metals.{layer}");
            match find(&self.content.layers, layer) {
                Some(l) => self.metal(m, &place, l),
                None => self.add(RCM0107, &place, "there is no such layer"),
            }
        }
        let sides: &[Sizes] = &[Sizes::Drawn];
        let axes = [(Quantity::Shorter, sides), (Quantity::Longer, sides)];
        for (via, b) in &set.vias {
            let place = format!("{place}.vias.{via}");
            self.there(&self.content.vias, via, &place);
            for t in [&b.shorter, &b.longer] {
                self.axes(t, &format!("{place}.bias"), &axes, 1);
            }
        }
    }

    fn likes(&mut self) {
        fn of<T>(all: &[(String, T)], like: impl Fn(&T) -> Option<&String>) -> Vec<(&str, bool)> {
            let fits = |s: &T| {
                let other = like(s).map(|o| find(all, o));
                other.is_none_or(|o| o.is_some_and(|o| like(o).is_none()))
            };
            all.iter().map(|(n, s)| (n.as_str(), fits(s))).collect()
        }
        let c = self.content;
        let all = [
            ("geometry", of(&c.geometry, |s| s.like.as_ref())),
            ("resistance", of(&c.resistance, |s| s.like.as_ref())),
            ("capacitance", of(&c.capacitance, |s| s.like.as_ref())),
        ];
        for (kind, sets) in all {
            for (name, _) in sets.iter().filter(|(_, fits)| !fits) {
                let text = "`like` names no set that is like none";
                self.add(RCM0107, &format!("{kind}.{name}"), text);
            }
        }
    }

    fn layers(&mut self) {
        let c = self.content;
        for (name, l) in &c.layers {
            let place = format!("layers.{name}");
            if let [Some(a), Some(b)] = l.width
                && a > b
            {
                self.add(
                    RCM0106,
                    &place,
                    "the smallest width is above the largest one",
                );
            }
            let different: BTreeSet<_> = l.masks.iter().collect();
            if different.len() != l.masks.len() {
                self.add(RCM0106, &place, "a mask is there twice");
            }
            if l.unmasked.is_some_and(|m| !l.masks.contains(&m)) {
                self.add(RCM0107, &place, "`unmasked` is not one of the masks");
            }
            if let Some(s) = &l.stands_for {
                let other = find(&c.layers, &s.layer);
                if other.is_none_or(|o| o.stands_for.is_some()) || s.layer == *name {
                    self.add(
                        RCM0107,
                        &place,
                        "`stands_for` names no layer that stands for itself",
                    );
                }
            }
        }
        for (name, v) in &c.vias {
            let place = format!("vias.{name}");
            self.there(&c.layers, &v.upper, &place);
            if let Some(l) = &v.lower {
                self.there(&c.layers, l, &place);
            }
        }
    }

    fn resistance(&mut self) {
        const ANY: &[Sizes] = &[Sizes::Drawn, Sizes::Silicon];
        const NONE: &[Sizes] = &[Sizes::Drawn, Sizes::None];
        let c = self.content;
        for (name, set) in &c.resistance {
            let place = format!("resistance.{name}");
            if set.like.is_none() && set.nominal_temperature.is_none() {
                let text = "a set that is like none needs `nominal_temperature`";
                self.add(RCM0106, &place, text);
            }
            for (layer, w) in &set.wires {
                let place = format!("{place}.wires.{layer}");
                let Some(l) = find(&c.layers, layer) else {
                    self.add(RCM0107, &place, "there is no such layer");
                    continue;
                };
                let axes = [
                    (Quantity::Width, ANY),
                    (Quantity::Thickness, &[Sizes::Silicon]),
                    (Quantity::Spacing, &[Sizes::Drawn]),
                ];
                self.axes(&w.value, &place, &axes, 1);
                self.above(&w.value, &place);
                let bias = [(Quantity::Width, ANY), (Quantity::Spacing, ANY)];
                for (i, step) in w.bias.iter().flatten().enumerate() {
                    self.by_masks(step, &format!("{place}.bias[{i}]"), l, &bias);
                }
                self.coefficients(w.coefficients.as_ref(), &place);
            }
            for (via, v) in &set.vias {
                let place = format!("{place}.vias.{via}");
                self.there(&c.vias, via, &place);
                if let crate::content::ViaValue::PerArea(x) = &v.value {
                    self.above(&Table::Number(*x), &place);
                }
                if let crate::content::ViaValue::Cuts(cuts) = &v.value {
                    let cover = [(Quantity::CoverX, NONE), (Quantity::CoverY, NONE)];
                    for cut in cuts {
                        self.axes(&cut.ohm, &place, &cover, 2);
                        self.above(&cut.ohm, &place);
                    }
                    let by_cover = cuts.iter().any(|c| matches!(c.ohm, Table::Grid(_)));
                    if by_cover && v.cover.is_none() {
                        self.add(RCM0106, &place, "a table by cover needs `cover`");
                    }
                }
                self.coefficients(v.coefficients.as_ref(), &place);
            }
        }
    }

    fn coefficients(&mut self, c: Option<&crate::content::Coefficients>, place: &str) {
        if c.is_some_and(|c| c.is_empty() || !c.is_sorted_by(|a, b| a[0] < b[0])) {
            let text = "the sizes of `coefficients` do not increase";
            self.add(RCM0106, place, text);
        }
    }

    fn capacitance(&mut self) {
        let c = self.content;
        let sides: &[Sizes] = &[Sizes::Drawn];
        for (name, set) in &c.capacitance {
            let place = format!("capacitance.{name}");
            self.there(&c.geometry, &set.geometry, &place);
            for (name, x) in &set.capacitors {
                let place = format!("{place}.capacitors.{name}");
                self.above(&x.per_area, &place);
                if x.per_edge.as_ref().is_some_and(|t| t.least() < 0.0) {
                    self.add(RCM0106, &place, "`per_edge` is below 0");
                }
                self.there(&c.layers, &x.lower, &place);
                self.there(&c.layers, &x.upper, &place);
                let axes = [(Quantity::Shorter, sides), (Quantity::Longer, sides)];
                for t in [Some(&x.per_area), x.per_edge.as_ref()]
                    .into_iter()
                    .flatten()
                {
                    self.axes(t, &place, &axes, 1);
                }
            }
            for k in &set.checked {
                self.there(&c.layers, &k.layer, &format!("{place}.checked"));
            }
            let geometry = Geometry::new(&c.geometry, &set.geometry);
            for r in &set.patterns {
                let place = format!("{place}.patterns.{}", r.pattern);
                for s in &r.shapes {
                    match &s.what {
                        What::Metal { layer, .. } | What::Times { layer, .. } => {
                            if self.there(&c.layers, layer, &place) {
                                self.has_metal(geometry.as_ref(), layer, &place);
                            }
                        }
                        What::Cut { via, .. } => {
                            if let Some(v) = find(&c.vias, via) {
                                for layer in v.lower.iter().chain([&v.upper]) {
                                    self.has_metal(geometry.as_ref(), layer, &place);
                                }
                            } else {
                                self.there(&c.vias, via, &place);
                            }
                        }
                        What::Dielectric { .. } => {}
                    }
                }
            }
        }
    }
}

/// What does not hold between the parts of a file.
pub(crate) fn content(c: &Content, limits: &Limits) -> Vec<Fault> {
    let too_much = bounds(c, limits);
    if !too_much.is_empty() {
        return too_much;
    }
    let mut k = Checker {
        content: c,
        faults: Vec::new(),
    };
    k.layers();
    k.likes();
    for (name, set) in &c.geometry {
        k.geometry(name, set);
    }
    k.resistance();
    k.capacitance();
    for (name, corner) in &c.corners {
        let place = format!("corners.{name}");
        k.there(&c.geometry, &corner.geometry, &place);
        k.there(&c.resistance, &corner.resistance, &place);
        k.there(&c.capacitance, &corner.capacitance, &place);
    }
    for (place, from) in origins(c) {
        let named: Vec<&str> = match from {
            From::All(o) => vec![&o.source],
            From::Keys(all) => all.iter().map(|(_, o)| o.source.as_str()).collect(),
        };
        for name in named {
            k.there(&c.sources, name, &place);
        }
    }
    k.faults
}

/// Every `from` of a file, with its place.
fn origins(c: &Content) -> Vec<(String, &From)> {
    let mut all: Vec<(String, Option<&From>)> = Vec::new();
    for (n, s) in &c.geometry {
        let place = format!("geometry.{n}");
        let layers = s.dielectrics.iter().flatten();
        all.extend(layers.map(|d| (format!("{place}.dielectrics"), d.from.as_ref())));
        let metals = s.metals.iter();
        all.extend(metals.map(|(l, m)| (format!("{place}.metals.{l}"), m.from.as_ref())));
        all.push((place, s.from.as_ref()));
    }
    for (n, s) in &c.resistance {
        let place = format!("resistance.{n}");
        let wires = s.wires.iter();
        all.extend(wires.map(|(l, w)| (format!("{place}.wires.{l}"), w.from.as_ref())));
        let vias = s.vias.iter();
        all.extend(vias.map(|(v, w)| (format!("{place}.vias.{v}"), w.from.as_ref())));
        all.push((place, s.from.as_ref()));
    }
    for (n, s) in &c.capacitance {
        let place = format!("capacitance.{n}");
        let between = s.capacitors.iter();
        all.extend(between.map(|(x, w)| (format!("{place}.capacitors.{x}"), w.from.as_ref())));
        let records = s.patterns.iter();
        all.extend(records.map(|r| (format!("{place}.patterns.{}", r.pattern), r.from.as_ref())));
        all.push((place, s.from.as_ref()));
    }
    let all = all.into_iter();
    all.filter_map(|(place, f)| Some((place, f?))).collect()
}
