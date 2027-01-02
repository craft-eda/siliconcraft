//! From the content of a file to its tree, with the keys in the order of the page of the format.

use crate::content::{
    Axis, Bias, ByMasks, CapacitanceSet, Capacitor, Coefficients, Content, CutBias, Damage,
    Dielectric, Drawn, Edge, Frame, From, GeometrySet, Grid, Layer, Lining, Metal, Named, Origin,
    Record, ResistanceSet, Shape, Sum, Table, ThicknessChange, ViaKind, ViaResistance, ViaValue,
    What, WireResistance,
};
use crate::json::{Json, Numbers};
use crate::read::{FORMAT, VERSION};
use crate::words::Word;

/// An object in the making.
#[derive(Default)]
struct Map(Vec<(String, Json)>);

impl Map {
    fn with(mut self, key: &str, value: Json) -> Self {
        self.0.push((key.to_owned(), value));
        self
    }

    /// A key that is left out without a value.
    fn may(self, key: &str, value: Option<Json>) -> Self {
        match value {
            Some(v) => self.with(key, v),
            None => self,
        }
    }

    fn end(self) -> Json {
        Json::Map(self.0)
    }
}

fn text(s: &str) -> Json {
    Json::Text(s.to_owned())
}

fn or_null<T>(v: Option<T>, of: impl Fn(T) -> Json) -> Json {
    v.map_or(Json::Null, of)
}

fn list<T>(all: &[T], of: impl Fn(&T) -> Json) -> Json {
    Json::List(all.iter().map(of).collect())
}

fn named<T>(all: &[(String, T)], of: impl Fn(&T) -> Json) -> Json {
    Json::Map(all.iter().map(|(n, v)| (n.clone(), of(v))).collect())
}

/// Left out when there is nothing in it.
fn some<T>(all: &[T], of: impl Fn(&[T]) -> Json) -> Option<Json> {
    (!all.is_empty()).then(|| of(all))
}

fn numbers(all: &[f64]) -> Json {
    values(all.iter().copied().map(Some), 0)
}

fn values(all: impl Iterator<Item = Option<f64>>, run: usize) -> Json {
    let values: Vec<_> = all.collect();
    if values.is_empty() {
        Json::List(Vec::new())
    } else {
        Json::Numbers(Numbers { values, run })
    }
}

fn counts(all: &[u32]) -> Json {
    values(all.iter().map(|x| Some(f64::from(*x))), 0)
}

fn origin(o: &Origin) -> Json {
    let map = Map::default().with("source", text(&o.source));
    map.with("class", text(o.class.word())).end()
}

fn from(f: &From) -> Json {
    match f {
        From::All(o) => origin(o),
        From::Keys(all) => named(all, origin),
    }
}

fn layer(l: &Layer) -> Json {
    let stands = l.stands_for.as_ref().map(|s| {
        let map = Map::default().with("layer", text(&s.layer));
        map.with("where", text(&s.marker)).end()
    });
    Map::default()
        .with("role", text(l.role.word()))
        .with("direction", text(l.direction.word()))
        .with("width", values(l.width.into_iter(), 0))
        .with("spacing", Json::Number(l.spacing))
        .may("masks", some(&l.masks, counts))
        .may("unmasked", l.unmasked.map(|m| Json::Number(m.into())))
        .may("stands_for", stands)
        .may("aliases", some(&l.aliases, |a| named(a, |s| text(s))))
        .end()
}

fn via_kind(v: &ViaKind) -> Json {
    let sizes = or_null(v.sizes.as_ref(), |s| list(s, |s| numbers(s)));
    Map::default()
        .with("lower", text(v.lower.as_deref().unwrap_or("ground")))
        .with("upper", text(&v.upper))
        .with("sizes", sizes)
        .may("aliases", some(&v.aliases, |a| named(a, |s| text(s))))
        .end()
}

fn table(t: &Table) -> Json {
    let g: &Grid = match t {
        Table::Number(x) => return Json::Number(*x),
        Table::Grid(g) => g,
    };
    let axes = list(&g.axes, |a| {
        let map = Map::default().with("name", text(a.name.word()));
        let map = map.with("sizes", text(a.sizes.word()));
        map.with("points", numbers(&a.points)).end()
    });
    let run = g.axes.last().map_or(0, |a| a.points.len());
    Map::default()
        .with("axes", axes)
        .with("values", values(g.values.iter().copied().map(Some), run))
        .with("outside", text(if g.strict { "error" } else { "hold" }))
        .end()
}

fn by_masks(all: &[ByMasks]) -> Json {
    list(all, |e| {
        let pairs = e.pairs.as_ref();
        let pairs = pairs.map_or_else(|| text("all"), |p| list(p, |p| counts(p)));
        let map = Map::default().with("pairs", pairs);
        map.with("table", table(&e.table)).end()
    })
}

fn bias(all: &Bias) -> Json {
    list(all, |s| by_masks(s))
}

fn linings(all: &[Lining]) -> Json {
    list(all, |l| {
        let map = Map::default().with("side", Json::Number(l.side));
        let map = map.with("top", Json::Number(l.top));
        let map = map.may("rise", (l.rise > 0.0).then_some(Json::Number(l.rise)));
        map.with("permittivity", Json::Number(l.permittivity)).end()
    })
}

fn damage(d: &Damage) -> Json {
    Map::default()
        .with("bottom", Json::Number(d.bottom))
        .with("top", Json::Number(d.top))
        .with("permittivity", Json::Number(d.permittivity))
        .with("side", table(&d.side))
        .end()
}

fn thickness_change(t: &ThicknessChange) -> Json {
    let ranges = list(&t.ranges, |r| {
        let terms = list(&r.terms, |t| {
            numbers(&[t.factor, t.density.into(), t.width.into()])
        });
        let map = Map::default().with("up_to", or_null(r.up_to, Json::Number));
        map.with("terms", terms).end()
    });
    let window = t.window.map(|[size, step]| {
        let map = Map::default().with("size", Json::Number(size));
        map.with("step", Json::Number(step)).end()
    });
    let limits = t.density_limits.as_ref();
    Map::default()
        .with("ranges", ranges)
        .with("sizes", text(t.sizes.word()))
        .with("density", text(t.density.word()))
        .may("density_limits", limits.map(|l| list(l, |r| numbers(r))))
        .may("limits", t.limits.map(|l| numbers(&l)))
        .may("window", window)
        .end()
}

fn metal(m: &Metal) -> Json {
    let line_ends = m.line_ends.as_ref().map(|e| {
        let map = Map::default().with("least_ratio", Json::Number(e.least_ratio));
        map.with("by_masks", by_masks(&e.by_masks))
            .may("cut_apart", e.cut_apart.as_deref().map(by_masks))
            .end()
    });
    let thickness = m.thickness_change.as_ref();
    Map::default()
        .may("from", m.from.as_ref().map(from))
        .with("bottom", Json::Number(m.bottom))
        .with("thickness", Json::Number(m.thickness))
        .may("slope", m.slope.map(Json::Number))
        .may("linings", m.linings.as_deref().map(linings))
        .may("damage", m.damage.as_ref().map(damage))
        .with("bias", bias(&m.bias))
        .may("bottom_move", m.bottom_move.as_ref().map(table))
        .may("thickness_change", thickness.map(thickness_change))
        .may("line_ends", line_ends)
        .may("mask_factor", m.mask_factor.as_deref().map(by_masks))
        .end()
}

fn dielectric(d: &Dielectric) -> Json {
    Map::default()
        .may("from", d.from.as_ref().map(from))
        .with("name", text(&d.name))
        .with("bottom", Json::Number(d.bottom))
        .with("top", Json::Number(d.top))
        .with("permittivity", Json::Number(d.permittivity))
        .end()
}

/// What the two tables of a cut are, which is also what the digest of a geometry takes from them.
fn cut_moves(b: &CutBias) -> Json {
    let map = Map::default().with("shorter", table(&b.shorter));
    map.with("longer", table(&b.longer)).end()
}

fn cut_bias(b: &CutBias) -> Json {
    let map = Map::default().may("from", b.from.as_ref().map(from));
    map.with("bias", cut_moves(b)).end()
}

fn geometry_set(s: &GeometrySet) -> Json {
    Map::default()
        .may("from", s.from.as_ref().map(from))
        .may("like", s.like.as_deref().map(text))
        .may(
            "dielectrics",
            s.dielectrics.as_ref().map(|d| list(d, dielectric)),
        )
        .may("above", s.above.map(Json::Number))
        .may("metals", some(&s.metals, |m| named(m, metal)))
        .may("vias", some(&s.vias, |v| named(v, cut_bias)))
        .end()
}

fn coefficients(c: &Coefficients) -> Json {
    list(c, |r| numbers(r))
}

fn wire_resistance(w: &WireResistance) -> Json {
    let key = if w.is_square { "square" } else { "resistivity" };
    let steps = w.bias.as_ref().map_or_else(|| text("geometry"), bias);
    Map::default()
        .may("from", w.from.as_ref().map(from))
        .with(key, table(&w.value))
        .with("bias", steps)
        .may("coefficients", w.coefficients.as_ref().map(coefficients))
        .end()
}

fn via_resistance(v: &ViaResistance) -> Json {
    let map = Map::default().may("from", v.from.as_ref().map(from));
    let map = match &v.value {
        ViaValue::PerArea(x) => map.with("per_area", Json::Number(*x)),
        ViaValue::Cuts(all) => {
            let cuts = list(all, |c| {
                let size = or_null(c.size, |s| numbers(&s));
                let map = Map::default().with("size", size);
                map.with("ohm", table(&c.ohm)).end()
            });
            map.with("cuts", cuts)
        }
    };
    map.may("cover", v.cover.map(|c| text(c.word())))
        .may("coefficients", v.coefficients.as_ref().map(coefficients))
        .end()
}

fn resistance_set(s: &ResistanceSet) -> Json {
    Map::default()
        .may("from", s.from.as_ref().map(from))
        .may("like", s.like.as_deref().map(text))
        .may(
            "nominal_temperature",
            s.nominal_temperature.map(Json::Number),
        )
        .may("wires", some(&s.wires, |w| named(w, wire_resistance)))
        .may("vias", some(&s.vias, |v| named(v, via_resistance)))
        .end()
}

fn capacitor(c: &Capacitor) -> Json {
    Map::default()
        .may("from", c.from.as_ref().map(from))
        .with("lower", text(&c.lower))
        .with("upper", text(&c.upper))
        .with("marker", or_null(c.marker.as_deref(), text))
        .with("size", values(c.size.into_iter(), 0))
        .with("per_area", table(&c.per_area))
        .may("per_edge", c.per_edge.as_ref().map(table))
        .end()
}

fn capacitance_set(s: &CapacitanceSet) -> Json {
    let checked = list(&s.checked, |c| {
        Map::default()
            .with("rule", Json::Number(c.rule.into()))
            .with("layer", text(&c.layer))
            .with("patterns", Json::Number(c.patterns.into()))
            .with("mean", Json::Number(c.mean))
            .with("worst", Json::Number(c.worst))
            .end()
    });
    Map::default()
        .may("from", s.from.as_ref().map(from))
        .may("like", s.like.as_deref().map(text))
        .with("geometry", text(&s.geometry))
        .with("solved_for", text(&s.solved_for))
        .with("by", text(&s.by))
        .may("capacitors", some(&s.capacitors, |c| named(c, capacitor)))
        .with("checked", checked)
        .with("patterns", list(&s.patterns, record))
        .end()
}

fn sum(s: &Sum) -> Json {
    named(s, |x| Json::Number(*x))
}

fn edges(e: &[Edge; 2]) -> Json {
    list(e, |e| match e {
        Edge::Endless => text("endless"),
        Edge::At(s) => sum(s),
    })
}

fn shape(s: &Shape) -> Json {
    let map = Map::default();
    let map = match &s.what {
        What::Metal { group, layer } => map.with("group", text(group)).with("layer", text(layer)),
        What::Cut { group, via } => map.with("group", text(group)).with("via", text(via)),
        What::Dielectric { permittivity } => map.with("permittivity", Json::Number(*permittivity)),
        What::Times { layer, times } => map.with("layer", text(layer)).with("times", sum(times)),
    };
    let damage = s.damage.as_deref().map(|d| match d {
        [one] => sum(one),
        both => list(both, sum),
    });
    let repeat = s.repeat.as_ref().map(|r| {
        let endless = || list(&["endless"; 2], |s| text(s));
        Map::default()
            .with("along", text(if r.along_x { "x" } else { "y" }))
            .with("step", sum(&r.step))
            .with("times", r.times.map_or_else(endless, |t| counts(&t)))
            .end()
    });
    map.may("floating", s.floating.then_some(Json::Bool(true)))
        .with("x", edges(&s.x))
        .with("y", edges(&s.y))
        .may("z", s.z.as_ref().map(|z| list(z, sum)))
        .may("slope", s.slope.map(Json::Number))
        .may("linings", s.linings.as_deref().map(linings))
        .may("damage", damage)
        .may("repeat", repeat)
        .end()
}

fn frame(f: &Frame) -> Json {
    let [x, y, z] = f
        .ranges
        .each_ref()
        .map(|r| r.as_ref().map(|r| list(r, sum)));
    let [wx, wy, top, bottom] = f.walls.map(|w| w.map(|w| text(w.word())));
    let walls = Map::default().may("x", wx).may("y", wy);
    let walls = walls.may("top", top).may("bottom", bottom).end();
    let map = Map::default().may("x", x).may("y", y).may("z", z);
    map.with("sides", walls).end()
}

fn axis(a: &Axis) -> Json {
    let map = Map::default().with("sets", list(&a.sets, |s| text(s)));
    map.with("points", list(&a.points, |p| numbers(p))).end()
}

fn drawn(d: &Drawn) -> Json {
    let mask = |m: u32| Json::Number(m.into());
    let masks = d.masks.into_iter().map(|m| m.map(f64::from));
    Map::default()
        .with("width", Json::Number(d.width))
        .with("spacing", values(d.spacing.into_iter(), 0))
        .with("mask", or_null(d.mask, mask))
        .with("masks", values(masks, 0))
        .may("density", d.density.map(Json::Number))
        .end()
}

fn record(r: &Record) -> Json {
    let run = r.axes.last().map_or(1, |a| a.points.len());
    let lists = |l: &Named<Vec<Option<f64>>>| named(l, |v| values(v.iter().copied(), run));
    let missing = some(&r.missing, |m| {
        list(m, |m| {
            let map = Map::default().with("at", counts(&m.at));
            map.with("why", text(m.why.word())).end()
        })
    });
    let reached = match r.reached.as_slice() {
        [Some(x)] => Json::Number(*x),
        all => values(all.iter().copied(), run),
    };
    let used = if r.check.is_some() { "check" } else { "fit" };
    let empty = r.charge.is_empty();
    Map::default()
        .may("from", r.from.as_ref().map(from))
        .with("pattern", text(&r.pattern))
        .with("use", text(used))
        .with("shapes", list(&r.shapes, shape))
        .with("box", frame(&r.frame))
        .with("per", text(if r.per_box { "box" } else { "um" }))
        .may("axes", some(&r.axes, |a| list(a, axis)))
        .may("fixed", some(&r.fixed, |f| named(f, |x| Json::Number(*x))))
        .may("drawn", r.check.as_ref().map(drawn))
        .with(
            "charge",
            if empty {
                named(&r.charge, |_| Json::Null)
            } else {
                lists(&r.charge)
            },
        )
        .may("potential", some(&r.potential, |_| lists(&r.potential)))
        .may("missing", missing)
        .with("asked", Json::Number(r.asked))
        .with("reached", reached)
        .end()
}

/// The tree of a whole file.
pub(crate) fn content(c: &Content) -> Json {
    let sources = named(&c.sources, |s| {
        Map::default()
            .with("title", text(&s.title))
            .with("revision", text(&s.revision))
            .with("licence", text(&s.licence))
            .may("url", s.url.as_deref().map(text))
            .may("sha256", s.sha256.as_deref().map(text))
            .end()
    });
    let corners = named(&c.corners, |k| {
        let map = Map::default().with("geometry", text(&k.geometry));
        let map = map.with("resistance", text(&k.resistance));
        map.with("capacitance", text(&k.capacitance)).end()
    });
    let left_out = list(&c.left_out, |[what, why]| {
        let map = Map::default().with("what", text(what));
        map.with("why", text(why)).end()
    });
    Map::default()
        .with("format", text(FORMAT))
        .with("version", Json::Number(VERSION.into()))
        .with("name", text(&c.name))
        .with("drawn_scale", Json::Number(c.drawn_scale))
        .with("sources", sources)
        .with("layers", named(&c.layers, layer))
        .with("vias", named(&c.vias, via_kind))
        .with("geometry", named(&c.geometry, geometry_set))
        .with("resistance", named(&c.resistance, resistance_set))
        .with("capacitance", named(&c.capacitance, capacitance_set))
        .with("corners", corners)
        .with("left_out", left_out)
        .may("incomplete", c.incomplete.as_deref().map(text))
        .may("notes", c.notes.clone())
        .end()
}

/// The tree that the digest of a geometry is over: what the shapes of patterns take from it.
pub(crate) fn solved_for(layers: &Named<Layer>, vias: &Named<ViaKind>, g: &Geometry) -> Json {
    let dielectrics = list(g.dielectrics, |d| {
        Map::default()
            .with("bottom", Json::Number(d.bottom))
            .with("top", Json::Number(d.top))
            .with("permittivity", Json::Number(d.permittivity))
            .end()
    });
    let mut metals = Map::default();
    for (place, (name, _)) in (1..).zip(layers) {
        let Some(m) = g.metal(name) else { continue };
        let damage = m.damage.as_ref().map(|d| {
            Map::default()
                .with("bottom", Json::Number(d.bottom))
                .with("top", Json::Number(d.top))
                .with("permittivity", Json::Number(d.permittivity))
                .with("least", Json::Number(d.side.least().max(0.0)))
                .end()
        });
        let one = Map::default()
            .with("bottom", Json::Number(m.bottom))
            .with("thickness", Json::Number(m.thickness))
            .may("slope", m.slope.map(Json::Number))
            .may("linings", m.linings.as_deref().map(linings))
            .may("damage", damage)
            .end();
        let place: u32 = place;
        metals = metals.with(&place.to_string(), one);
    }
    let mut cuts = None;
    for (place, (name, _)) in (1_u32..).zip(vias) {
        let Some(b) = g.cut(name) else { continue };
        let map: Map = cuts.unwrap_or_default();
        cuts = Some(map.with(&place.to_string(), cut_moves(b)));
    }
    Map::default()
        .with("dielectrics", dielectrics)
        .with("above", Json::Number(g.above))
        .with("metals", metals.end())
        .may("vias", cuts.map(Map::end))
        .end()
}

/// A set of geometry with what it takes from the one that it is like.
pub(crate) struct Geometry<'a> {
    pub(crate) dielectrics: &'a [Dielectric],
    pub(crate) above: f64,
    own: &'a GeometrySet,
    other: Option<&'a GeometrySet>,
}

impl<'a> Geometry<'a> {
    /// `None` when a set names one that is not there, or states too little.
    pub(crate) fn new(all: &'a Named<GeometrySet>, name: &str) -> Option<Self> {
        let own = crate::content::find(all, name)?;
        let other = match &own.like {
            Some(other) => Some(crate::content::find(all, other)?),
            None => None,
        };
        let of = |s: &'a GeometrySet| s.dielectrics.as_deref();
        Some(Self {
            dielectrics: of(own).or_else(|| of(other?))?,
            above: own.above.or_else(|| other?.above)?,
            own,
            other,
        })
    }

    /// The metal of a layer.
    pub(crate) fn metal(&self, layer: &str) -> Option<&'a Metal> {
        let of = |s: &'a GeometrySet| crate::content::find(&s.metals, layer);
        of(self.own).or_else(|| of(self.other?))
    }

    /// How the cuts of a kind of via move, if they do.
    pub(crate) fn cut(&self, via: &str) -> Option<&'a CutBias> {
        let of = |s: &'a GeometrySet| crate::content::find(&s.vias, via);
        of(self.own).or_else(|| of(self.other?))
    }
}
