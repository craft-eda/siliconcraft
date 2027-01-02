//! From the tree of a file to its content. Each function reads the object of its name on the page of
//! the format.

use crate::at::{self, At, Notes};
use crate::content::{
    ByMasks, CapacitanceSet, Capacitor, Checked, Coefficients, Content, Corner, Cut, CutBias,
    Damage, Dielectric, From, GeometrySet, Grid, Layer, LineEnds, Lining, Metal, Origin, Range,
    Record, ResistanceSet, Source, StandsFor, Table, TableAxis, Term, ThicknessChange, ViaKind,
    ViaResistance, ViaValue, WireResistance,
};
use crate::fault::{RCM0102, RCM0103, RCM0201, Severity};
use crate::read_record::record;

/// What the first keys have to say.
pub(crate) const FORMAT: &str = "interconnect-model";
/// The version of the format.
pub(crate) const VERSION: u32 = 1;

/// The content, when nothing stands against it. Records that cannot be used are left out and noted.
pub(crate) fn content(at: &At) -> Option<Content> {
    let o = at.object()?;
    let format = o.need("format").and_then(|v| v.owned());
    let version = o.need("version").and_then(|v| v.count());
    if format.as_deref() != Some(FORMAT) || version != Some(VERSION) {
        let text = "`format` and `version` are others";
        o.notes.add(RCM0103, "", text);
        return None;
    }
    let name = o.need("name").and_then(|v| v.owned());
    let drawn_scale = o.need("drawn_scale").and_then(|v| v.positive());
    let sources = o.need("sources").and_then(|v| v.named(source));
    let layers = o.need("layers").and_then(|v| v.named(layer));
    let vias = o.need("vias").and_then(|v| v.named(via_kind));
    let geometry = o.need("geometry").and_then(|v| v.named(geometry_set));
    let resistance = o.need("resistance").and_then(|v| v.named(resistance_set));
    let capacitance = o.need("capacitance").and_then(|v| v.named(capacitance_set));
    let corners = o.need("corners").and_then(|v| v.named(corner));
    let left_out = o.need("left_out").and_then(|v| v.list(left_out));
    let incomplete = o.may("incomplete").map(|v| v.owned());
    let notes = o.may("notes").map(|v| v.value.clone());
    o.done();
    Some(Content {
        name: name?,
        drawn_scale: drawn_scale?,
        sources: sources?,
        layers: layers?,
        vias: vias?,
        geometry: geometry?,
        resistance: resistance?,
        capacitance: capacitance?,
        corners: corners?,
        left_out: left_out?,
        incomplete: match incomplete {
            Some(text) => Some(text?),
            None => None,
        },
        notes,
    })
}

fn left_out(at: &At) -> Option<[String; 2]> {
    let o = at.object()?;
    let what = o.need("what").and_then(|v| v.owned());
    let why = o.need("why").and_then(|v| v.owned());
    o.done();
    Some([what?, why?])
}

fn source(at: &At) -> Option<Source> {
    let o = at.object()?;
    let title = o.need("title").and_then(|v| v.owned());
    let revision = o.need("revision").and_then(|v| v.owned());
    let licence = o.need("licence").and_then(|v| v.owned());
    let url = o.maybe("url", at::owned);
    let sha256 = o.maybe("sha256", digest);
    o.done();
    Some(Source {
        title: title?,
        revision: revision?,
        licence: licence?,
        url: url?,
        sha256: sha256?,
    })
}

/// A SHA-256 in small hexadecimal digits.
fn digest(at: &At) -> Option<String> {
    let text = at.owned()?;
    let digits = |b: u8| b.is_ascii_digit() || (b'a'..=b'f').contains(&b);
    if text.len() != 64 || !text.bytes().all(digits) {
        at.wrong("this is not 64 small hexadecimal digits");
        return None;
    }
    Some(text)
}

fn origin(at: &At) -> Option<Origin> {
    let o = at.object()?;
    let source = o.need("source").and_then(|v| v.owned());
    let class = o.need("class").and_then(|v| v.word());
    o.done();
    Some(Origin {
        source: source?,
        class: class?,
    })
}

pub(crate) fn from(at: &At) -> Option<From> {
    let o = at.object()?;
    // An entry has no key `source` that could come from somewhere.
    if o.has("source") {
        origin(at).map(From::All)
    } else {
        at.named(origin).map(From::Keys)
    }
}

fn layer(at: &At) -> Option<Layer> {
    let o = at.object()?;
    let role = o.need("role").and_then(|v| v.word());
    let direction = o.need("direction").and_then(|v| v.word());
    let width = o.need("width");
    let width = width.and_then(|v| v.exactly(|v| v.or_null(at::positive)));
    let spacing = o.need("spacing").and_then(|v| v.least(0.0));
    let masks = o.maybe("masks", |v| v.list(at::count));
    let unmasked = o.maybe("unmasked", at::count);
    let stands_for = o.maybe("stands_for", |v| {
        let o = v.object()?;
        let layer = o.need("layer").and_then(|v| v.owned());
        let marker = o.need("where").and_then(|v| v.owned());
        o.done();
        Some(StandsFor {
            layer: layer?,
            marker: marker?,
        })
    });
    let aliases = o.maybe("aliases", |v| v.named(at::owned));
    o.done();
    Some(Layer {
        role: role?,
        direction: direction?,
        width: width?,
        spacing: spacing?,
        masks: masks?.unwrap_or_default(),
        unmasked: unmasked?,
        stands_for: stands_for?,
        aliases: aliases?.unwrap_or_default(),
    })
}

/// A drawn cut.
fn size(at: &At) -> Option<[f64; 2]> {
    at.exactly(at::positive)
}

fn via_kind(at: &At) -> Option<ViaKind> {
    let o = at.object()?;
    let lower = o.need("lower").and_then(|v| v.owned());
    let upper = o.need("upper").and_then(|v| v.owned());
    let sizes = o.need("sizes");
    let sizes = sizes.and_then(|v| v.or_null(|v| v.list(size)));
    let aliases = o.maybe("aliases", |v| v.named(at::owned));
    o.done();
    Some(ViaKind {
        lower: Some(lower?).filter(|l| l != "ground"),
        upper: upper?,
        sizes: sizes?,
        aliases: aliases?.unwrap_or_default(),
    })
}

fn table_axis(at: &At) -> Option<TableAxis> {
    let o = at.object()?;
    let name = o.need("name").and_then(|v| v.word());
    let sizes = o.need("sizes").and_then(|v| v.word());
    let points = o.need("points").and_then(|v| v.numbers());
    o.done();
    let points = points?;
    if points.is_empty() || !points.is_sorted_by(|a, b| a < b) {
        o.wrong("`points` do not increase");
        return None;
    }
    Some(TableAxis {
        name: name?,
        sizes: sizes?,
        points,
    })
}

pub(crate) fn table(at: &At) -> Option<Table> {
    if matches!(at.value, crate::json::Json::Number(_)) {
        return at.number().map(Table::Number);
    }
    let o = at.object()?;
    let axes = o.need("axes").and_then(|v| v.list(table_axis));
    let values = o.need("values").and_then(|v| v.numbers());
    let outside = o.need("outside").and_then(|v| v.owned());
    o.done();
    let strict = match outside?.as_str() {
        "hold" => false,
        "error" => true,
        _ => {
            o.wrong("`outside` is not `hold` or `error`");
            return None;
        }
    };
    let (axes, values) = (axes?, values?);
    let places = axes.iter().map(|a| a.points.len());
    let places = places.fold(1, usize::saturating_mul);
    if axes.is_empty() || places != values.len() {
        o.wrong(format!(
            "{} values are not {places}, as the axes say",
            values.len()
        ));
        return None;
    }
    Some(Table::Grid(Grid {
        axes,
        values,
        strict,
    }))
}

fn by_masks(at: &At) -> Option<Vec<ByMasks>> {
    at.list(|v| {
        let o = v.object()?;
        let pairs = o.need("pairs").and_then(|v| match v.value {
            crate::json::Json::Text(s) if s == "all" => Some(None),
            _ => v.list(|v| v.exactly(at::count)).map(Some),
        });
        let table = o.need("table").and_then(|v| table(&v));
        o.done();
        Some(ByMasks {
            pairs: pairs?,
            table: table?,
        })
    })
}

fn bias(at: &At) -> Option<Vec<Vec<ByMasks>>> {
    at.list(by_masks)
}

pub(crate) fn linings(at: &At) -> Option<Vec<Lining>> {
    at.list(|v| {
        let o = v.object()?;
        let side = o.need("side").and_then(|v| v.least(0.0));
        let top = o.need("top").and_then(|v| v.least(0.0));
        let rise = o.maybe("rise", |v| v.least(0.0));
        let permittivity = o.need("permittivity").and_then(|v| v.positive());
        o.done();
        Some(Lining {
            side: side?,
            top: top?,
            rise: rise?.unwrap_or(0.0),
            permittivity: permittivity?,
        })
    })
}

fn damage(at: &At) -> Option<Damage> {
    let o = at.object()?;
    let bottom = o.need("bottom").and_then(|v| v.number());
    let top = o.need("top").and_then(|v| v.number());
    let permittivity = o.need("permittivity").and_then(|v| v.positive());
    let side = o.need("side").and_then(|v| table(&v));
    o.done();
    Some(Damage {
        bottom: bottom?,
        top: top?,
        permittivity: permittivity?,
        side: side?,
    })
}

/// The largest power of a density or a width.
const MOST_POWER: u32 = 16;

fn range(at: &At) -> Option<Range> {
    let o = at.object()?;
    let up_to = o.need("up_to");
    let up_to = up_to.and_then(|v| v.or_null(at::positive));
    let terms = o.need("terms").and_then(|v| {
        v.list(|v| {
            let [factor, density, width] = v.exactly(at::number)?;
            let power = |x: f64| {
                let found = (0..=MOST_POWER).find(|n| f64::from(*n).total_cmp(&x).is_eq());
                if found.is_none() {
                    v.wrong(format!("{x} is not a power from 0 to {MOST_POWER}"));
                }
                found
            };
            let (density, width) = (power(density), power(width));
            Some(Term {
                factor,
                density: density?,
                width: width?,
            })
        })
    });
    o.done();
    Some(Range {
        up_to: up_to?,
        terms: terms?,
    })
}

fn thickness_change(at: &At) -> Option<ThicknessChange> {
    let o = at.object()?;
    let ranges = o.need("ranges").and_then(|v| v.list(range));
    let sizes = o.need("sizes").and_then(|v| v.word());
    let density = o.need("density").and_then(|v| v.word());
    let density_limits = o.maybe("density_limits", |v| v.list(|v| v.exactly(at::number)));
    let limits = o.maybe("limits", |v| v.exactly(at::positive));
    let window = o.maybe("window", |v| {
        let o = v.object()?;
        let size = o.need("size").and_then(|v| v.positive());
        let step = o.need("step").and_then(|v| v.positive());
        o.done();
        Some([size?, step?])
    });
    o.done();
    Some(ThicknessChange {
        ranges: ranges?,
        sizes: sizes?,
        density: density?,
        density_limits: density_limits?,
        limits: limits?,
        window: window?,
    })
}

fn metal(at: &At) -> Option<Metal> {
    let o = at.object()?;
    let origin = o.maybe("from", from);
    let bottom = o.need("bottom").and_then(|v| v.number());
    let thickness = o.need("thickness").and_then(|v| v.positive());
    let slope = o.maybe("slope", at::number);
    let linings = o.maybe("linings", linings);
    let damage = o.maybe("damage", damage);
    let bias = o.need("bias").and_then(|v| bias(&v));
    let bottom_move = o.maybe("bottom_move", table);
    let thickness_change = o.maybe("thickness_change", thickness_change);
    let line_ends = o.maybe("line_ends", |v| {
        let o = v.object()?;
        let least_ratio = o.need("least_ratio").and_then(|v| v.least(0.0));
        let all = o.need("by_masks").and_then(|v| by_masks(&v));
        let cut_apart = o.maybe("cut_apart", by_masks);
        o.done();
        Some(LineEnds {
            least_ratio: least_ratio?,
            by_masks: all?,
            cut_apart: cut_apart?,
        })
    });
    let mask_factor = o.maybe("mask_factor", by_masks);
    o.done();
    Some(Metal {
        from: origin?,
        bottom: bottom?,
        thickness: thickness?,
        slope: slope?,
        linings: linings?,
        damage: damage?,
        bias: bias?,
        bottom_move: bottom_move?,
        thickness_change: thickness_change?,
        line_ends: line_ends?,
        mask_factor: mask_factor?,
    })
}

fn dielectric(at: &At) -> Option<Dielectric> {
    let o = at.object()?;
    let origin = o.maybe("from", from);
    let name = o.need("name").and_then(|v| v.owned());
    let bottom = o.need("bottom").and_then(|v| v.least(0.0));
    let top = o.need("top").and_then(|v| v.positive());
    let permittivity = o.need("permittivity").and_then(|v| v.positive());
    o.done();
    Some(Dielectric {
        from: origin?,
        name: name?,
        bottom: bottom?,
        top: top?,
        permittivity: permittivity?,
    })
}

fn cut_bias(at: &At) -> Option<CutBias> {
    let o = at.object()?;
    let origin = o.maybe("from", from);
    let bias = o.need("bias").and_then(|v| {
        let o = v.object()?;
        let shorter = o.need("shorter").and_then(|v| table(&v));
        let longer = o.need("longer").and_then(|v| table(&v));
        o.done();
        Some([shorter?, longer?])
    });
    o.done();
    let (from, [shorter, longer]) = (origin?, bias?);
    Some(CutBias {
        from,
        shorter,
        longer,
    })
}

fn geometry_set(at: &At) -> Option<GeometrySet> {
    let o = at.object()?;
    let origin = o.maybe("from", from);
    let like = o.maybe("like", at::owned);
    let dielectrics = o.maybe("dielectrics", |v| v.list(dielectric));
    let above = o.maybe("above", at::positive);
    let metals = o.maybe("metals", |v| v.named(metal));
    let vias = o.maybe("vias", |v| v.named(cut_bias));
    o.done();
    Some(GeometrySet {
        from: origin?,
        like: like?,
        dielectrics: dielectrics?,
        above: above?,
        metals: metals?.unwrap_or_default(),
        vias: vias?.unwrap_or_default(),
    })
}

fn coefficients(at: &At) -> Option<Coefficients> {
    at.list(|v| v.exactly(at::number))
}

fn wire_resistance(at: &At) -> Option<WireResistance> {
    let o = at.object()?;
    let origin = o.maybe("from", from);
    let square = o.maybe("square", table);
    let resistivity = o.maybe("resistivity", table);
    let bias = o.need("bias").and_then(|v| match v.value {
        crate::json::Json::Text(s) if s == "geometry" => Some(None),
        _ => bias(&v).map(Some),
    });
    let coefficients = o.maybe("coefficients", coefficients);
    o.done();
    let (is_square, value) = match (square?, resistivity?) {
        (Some(t), None) => (true, t),
        (None, Some(t)) => (false, t),
        _ => {
            o.wrong("this has not one of `square` and `resistivity`");
            return None;
        }
    };
    Some(WireResistance {
        from: origin?,
        is_square,
        value,
        bias: bias?,
        coefficients: coefficients?,
    })
}

fn via_resistance(at: &At) -> Option<ViaResistance> {
    let o = at.object()?;
    let origin = o.maybe("from", from);
    let cuts = o.maybe("cuts", |v| {
        v.list(|v| {
            let o = v.object()?;
            let cut = o.need("size").and_then(|v| v.or_null(size));
            let ohm = o.need("ohm").and_then(|v| table(&v));
            o.done();
            Some(Cut {
                size: cut?,
                ohm: ohm?,
            })
        })
    });
    let per_area = o.maybe("per_area", |v| v.least(0.0));
    let cover = o.maybe("cover", at::word);
    let coefficients = o.maybe("coefficients", coefficients);
    o.done();
    let value = match (cuts?, per_area?) {
        (Some(c), None) => ViaValue::Cuts(c),
        (None, Some(x)) => ViaValue::PerArea(x),
        _ => {
            o.wrong("this has not one of `cuts` and `per_area`");
            return None;
        }
    };
    Some(ViaResistance {
        from: origin?,
        value,
        cover: cover?,
        coefficients: coefficients?,
    })
}

fn resistance_set(at: &At) -> Option<ResistanceSet> {
    let o = at.object()?;
    let origin = o.maybe("from", from);
    let like = o.maybe("like", at::owned);
    let nominal_temperature = o.maybe("nominal_temperature", at::number);
    let wires = o.maybe("wires", |v| v.named(wire_resistance));
    let vias = o.maybe("vias", |v| v.named(via_resistance));
    o.done();
    Some(ResistanceSet {
        from: origin?,
        like: like?,
        nominal_temperature: nominal_temperature?,
        wires: wires?.unwrap_or_default(),
        vias: vias?.unwrap_or_default(),
    })
}

fn capacitor(at: &At) -> Option<Capacitor> {
    let o = at.object()?;
    let origin = o.maybe("from", from);
    let lower = o.need("lower").and_then(|v| v.owned());
    let upper = o.need("upper").and_then(|v| v.owned());
    let marker = o.need("marker").and_then(|v| v.or_null(at::owned));
    let sides = o.need("size");
    let sides = sides.and_then(|v| v.exactly(|v| v.or_null(at::positive)));
    let per_area = o.need("per_area").and_then(|v| table(&v));
    let per_edge = o.maybe("per_edge", table);
    o.done();
    Some(Capacitor {
        from: origin?,
        lower: lower?,
        upper: upper?,
        marker: marker?,
        size: sides?,
        per_area: per_area?,
        per_edge: per_edge?,
    })
}

fn checked(at: &At) -> Option<Checked> {
    let o = at.object()?;
    let rule = o.need("rule").and_then(|v| v.count());
    let layer = o.need("layer").and_then(|v| v.owned());
    let patterns = o.need("patterns").and_then(|v| v.count());
    let mean = o.need("mean").and_then(|v| v.least(0.0));
    let worst = o.need("worst").and_then(|v| v.least(0.0));
    o.done();
    Some(Checked {
        rule: rule?,
        layer: layer?,
        patterns: patterns?,
        mean: mean?,
        worst: worst?,
    })
}

/// The records that can be used. What is wrong with another one is one note, and no reason to refuse the file.
fn records(at: &At) -> Option<Vec<Record>> {
    let all = at.list(|v| {
        let notes = Notes::new(v.notes.limits);
        notes.terms.set(v.notes.terms.get());
        let found = record(&At {
            notes: &notes,
            place: String::new(),
            value: v.value,
        });
        v.notes.terms.set(notes.terms.get());
        let wrong = notes.take();
        let Some(first) = wrong.first() else {
            return Some(found);
        };
        if let Some(limit) = wrong.iter().find(|f| f.code == RCM0102) {
            let place = format!("{}.{}", v.place, limit.place);
            v.notes.add(RCM0102, &place, limit.text.as_str());
        }
        let place = if first.place.is_empty() {
            String::new()
        } else {
            format!("`{}`: ", first.place)
        };
        let more = match wrong.len() {
            1 => String::new(),
            n => format!(", and {} more", n - 1),
        };
        v.notes
            .add(RCM0201, &v.place, format!("{place}{}{more}", first.text));
        Some(None)
    })?;
    Some(all.into_iter().flatten().collect())
}

fn capacitance_set(at: &At) -> Option<CapacitanceSet> {
    let o = at.object()?;
    let origin = o.maybe("from", from);
    let like = o.maybe("like", at::owned);
    let geometry = o.need("geometry").and_then(|v| v.owned());
    let solved_for = o.need("solved_for").and_then(|v| digest(&v));
    let by = o.need("by").and_then(|v| v.owned());
    let capacitors = o.maybe("capacitors", |v| v.named(capacitor));
    let checked = o.need("checked").and_then(|v| v.list(checked));
    let patterns = o.need("patterns").and_then(|v| records(&v));
    o.done();
    Some(CapacitanceSet {
        from: origin?,
        like: like?,
        geometry: geometry?,
        solved_for: solved_for?,
        by: by?,
        capacitors: capacitors?.unwrap_or_default(),
        checked: checked?,
        patterns: patterns?,
    })
}

fn corner(at: &At) -> Option<Corner> {
    let o = at.object()?;
    let geometry = o.need("geometry").and_then(|v| v.owned());
    let resistance = o.need("resistance").and_then(|v| v.owned());
    let capacitance = o.need("capacitance").and_then(|v| v.owned());
    o.done();
    Some(Corner {
        geometry: geometry?,
        resistance: resistance?,
        capacitance: capacitance?,
    })
}

/// Whether a file with these notes is not read.
pub(crate) fn refuses(faults: &[crate::fault::Fault]) -> bool {
    faults.iter().any(|f| f.code.severity == Severity::Error)
}
