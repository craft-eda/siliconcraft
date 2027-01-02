//! From the tree of a file to a record.

use crate::at::{self, At, Object};
use crate::check;
use crate::content::{
    Axis, Drawn, Edge, Frame, Missing, Named, Record, Repeat, Shape, Sum, Wall, What,
};
use crate::fault::RCM0102;
use crate::json::Json;
use crate::read::{from, linings};

fn sum(at: &At) -> Option<Sum> {
    at.named(at::number)
}

fn edge(at: &At) -> Option<Edge> {
    match at.value {
        Json::Text(s) if s == "endless" => Some(Edge::Endless),
        _ => sum(at).map(Edge::At),
    }
}

fn what(o: &Object) -> Option<What> {
    let group = o.maybe("group", at::owned);
    let layer = o.maybe("layer", at::owned);
    let via = o.maybe("via", at::owned);
    let permittivity = o.maybe("permittivity", at::positive);
    let times = o.maybe("times", sum);
    match (group?, layer?, via?, permittivity?, times?) {
        (Some(group), Some(layer), None, None, None) => Some(What::Metal { group, layer }),
        (Some(group), None, Some(via), None, None) => Some(What::Cut { group, via }),
        (None, None, None, Some(permittivity), None) => Some(What::Dielectric { permittivity }),
        (None, Some(layer), None, None, Some(times)) => Some(What::Times { layer, times }),
        _ => {
            o.wrong(
                "a shape has `group` with `layer` or `via`, or `permittivity`, or `layer` with `times`",
            );
            None
        }
    }
}

fn repeat(at: &At) -> Option<Repeat> {
    let o = at.object()?;
    let along = o.need("along").and_then(|v| v.owned());
    let step = o.need("step").and_then(|v| sum(&v));
    let times = o.need("times").and_then(|v| match v.value {
        Json::List(l) if l.iter().all(|e| *e == Json::Text("endless".to_owned())) => {
            v.exactly::<_, 2>(at::owned).map(|_| None)
        }
        _ => v.exactly(at::count).map(Some),
    });
    o.done();
    let along_x = match along?.as_str() {
        "x" => true,
        "y" => false,
        _ => {
            o.wrong("`along` is not `x` or `y`");
            return None;
        }
    };
    Some(Repeat {
        along_x,
        step: step?,
        times: times?,
    })
}

fn shape(at: &At) -> Option<Shape> {
    let o = at.object()?;
    let what = what(&o);
    let floating = o.maybe("floating", at::truth);
    let x = o.need("x").and_then(|v| v.exactly(edge));
    let y = o.need("y").and_then(|v| v.exactly(edge));
    let z = o.maybe("z", |v| v.exactly(sum));
    let slope = o.maybe("slope", at::number);
    let linings = o.maybe("linings", linings);
    let damage = o.maybe("damage", |v| match v.value {
        Json::Map(_) => sum(v).map(|s| vec![s]),
        _ => v.exactly::<_, 2>(sum).map(Vec::from),
    });
    let repeat = o.maybe("repeat", repeat);
    o.done();
    Some(Shape {
        what: what?,
        floating: floating?.unwrap_or(false),
        x: x?,
        y: y?,
        z: z?,
        slope: slope?,
        linings: linings?,
        damage: damage?,
        repeat: repeat?,
    })
}

fn frame(at: &At) -> Option<Frame> {
    let o = at.object()?;
    let [x, y, z] = ["x", "y", "z"].map(|k| o.maybe(k, |v| v.exactly(sum)));
    let walls = o.need("sides").and_then(|v| {
        let o = v.object()?;
        let walls = ["x", "y", "top", "bottom"].map(|k| o.maybe(k, at::word::<Wall>));
        o.done();
        let [x, y, top, bottom] = walls;
        Some([x?, y?, top?, bottom?])
    });
    o.done();
    Some(Frame {
        ranges: [x?, y?, z?],
        walls: walls?,
    })
}

fn axis(at: &At) -> Option<Axis> {
    let o = at.object()?;
    let sets = o.need("sets").and_then(|v| v.list(at::owned));
    let points = o.need("points").and_then(|v| {
        let most = v.notes.limits.points;
        if matches!(v.value, Json::List(l) if l.len() > most) {
            let text = format!("more than {most} points on an axis");
            v.notes.add(RCM0102, &v.place, text);
            return None;
        }
        v.list(at::numbers)
    });
    o.done();
    Some(Axis {
        sets: sets?,
        points: points?,
    })
}

fn drawn(at: &At) -> Option<Drawn> {
    let o = at.object()?;
    let width = o.need("width").and_then(|v| v.positive());
    let spacing = o.need("spacing");
    let spacing = spacing.and_then(|v| v.exactly(|v| v.or_null(at::positive)));
    let mask = o.need("mask").and_then(|v| v.or_null(at::count));
    let masks = o.need("masks");
    let masks = masks.and_then(|v| v.exactly(|v| v.or_null(at::count)));
    let density = o.maybe("density", |v| v.least(0.0));
    o.done();
    Some(Drawn {
        width: width?,
        spacing: spacing?,
        mask: mask?,
        masks: masks?,
        density: density?,
    })
}

fn missing(at: &At) -> Option<Missing> {
    let o = at.object()?;
    let place = o.need("at").and_then(|v| v.list(at::count));
    let why = o.need("why").and_then(|v| v.word());
    o.done();
    Some(Missing {
        at: place?,
        why: why?,
    })
}

/// A record that meets the format by itself. What it says about the rest of the file is checked with
/// that.
pub(crate) fn record(at: &At) -> Option<Record> {
    let o = at.object()?;
    let origin = o.maybe("from", from);
    let pattern = o.need("pattern").and_then(|v| v.owned());
    let used = o.need("use").and_then(|v| v.owned());
    let few = |v: &At, most: usize, what: &str| {
        let more = matches!(v.value, Json::List(l) if l.len() > most);
        if more {
            let text = format!("more than {most} {what}");
            v.notes.add(RCM0102, &v.place, text);
        }
        !more
    };
    let limits = o.notes.limits;
    let shapes = o.need("shapes");
    let shapes = shapes.filter(|v| few(v, limits.shapes, "shapes"));
    let shapes = shapes.and_then(|v| v.list(shape));
    let frame = o.need("box").and_then(|v| frame(&v));
    let per = o.need("per").and_then(|v| v.owned());
    let axes = o.maybe("axes", |v| {
        few(v, limits.axes, "axes").then(|| v.list(axis)).flatten()
    });
    let fixed = o.maybe("fixed", |v| v.named(at::number));
    let check = o.maybe("drawn", drawn);
    let charge = o.need("charge").and_then(|v| v.named(at::values));
    let potential = o.maybe("potential", |v| v.named(at::values));
    let missing = o.maybe("missing", |v| v.list(missing));
    let asked = o.need("asked").and_then(|v| v.positive());
    let reached = o.need("reached").and_then(|v| match v.value {
        Json::Number(x) => Some(vec![Some(*x)]),
        _ => v.values(),
    });
    o.done();
    let of = |text: Option<String>, key: &str, words: [&str; 2]| {
        let found = words.iter().position(|w| text.as_deref() == Some(*w));
        if text.is_some() && found.is_none() {
            o.wrong(format!("`{key}` is not `{}` or `{}`", words[0], words[1]));
        }
        found
    };
    let used = of(used, "use", ["fit", "check"]);
    let per = of(per, "per", ["um", "box"]);
    let record = Record {
        from: origin?,
        pattern: pattern?,
        check: check?,
        shapes: shapes?,
        frame: frame?,
        per_box: per? == 1,
        axes: axes?.unwrap_or_default(),
        fixed: fixed?.unwrap_or_else(Named::new),
        charge: charge?,
        potential: potential?.unwrap_or_default(),
        missing: missing?.unwrap_or_default(),
        asked: asked?,
        reached: reached?,
    };
    if let Some(text) = check::too_much(&record, &limits, &o.notes.terms) {
        o.notes.add(RCM0102, &o.place, text);
        return None;
    }
    if (used? == 1) != record.check.is_some() {
        o.wrong("a pattern with `drawn` is one for `check`, and no other is");
    }
    for text in check::record(&record) {
        o.wrong(text);
    }
    Some(record)
}
