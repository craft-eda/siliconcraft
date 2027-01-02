//! The wire data of a build from one interconnect model file.
//!
//! The library stores the file (`Library::rc_model`). The values of the layers and vias that other
//! readers take are its answers for the default wires and vias, so they have one source: the
//! values of the technology LEF are removed first.

use std::sync::Arc;

use craft_db::library::{Layer, LayerKind, RcChoices, RcModel, RcStack, RouteRules, ViaDef};
use sc_rckit::expected::NoMean;

use crate::codes::{LB0178, LB0179, LB0180, LB0181, LB0182, LB0183, LB0184, LB0185};
use crate::ctx::Ctx;
use crate::techrc::TechRc;

/// The model file of a build and the choices that go with it.
#[derive(Debug, Clone, PartialEq)]
pub struct RcModelInput {
    /// The file name, for messages. Not hashed.
    pub name: String,
    /// The bytes of the file. The input hash covers them, and the rest of the fields.
    pub bytes: Vec<u8>,
    /// The corner of the file that the library is for.
    pub corner: String,
    /// The temperature of the resistance in degrees Celsius.
    pub temp_c: f64,
    /// The share of the tracks taken as occupied where no placement or route says more.
    pub track_fill: f64,
    /// `LEF=name` for a routing layer with another name in the file, `LEF=` for one to leave out.
    pub layer_map: Vec<String>,
    /// The wire layers and vias of the file, by their names there, that have no temperature
    /// coefficients and are taken at their nominal resistance.
    pub nominal_resistance: Vec<String>,
}

impl RcModelInput {
    /// Adds the bytes that the input hash covers to `out`. The entries of the map in order: they
    /// name each layer once, but a message follows their order.
    pub(crate) fn hash_into(&self, out: &mut Vec<u8>) {
        let mut text = |b: &[u8]| {
            out.extend_from_slice(&(b.len() as u64).to_le_bytes());
            out.extend_from_slice(b);
        };
        text(b"rcmodel");
        text(&self.bytes);
        text(self.corner.as_bytes());
        for v in [self.temp_c, self.track_fill] {
            text(&(v + 0.0).to_bits().to_le_bytes());
        }
        for list in [&self.layer_map, &self.nominal_resistance] {
            text(&(list.len() as u64).to_le_bytes());
            for e in list {
                text(e.as_bytes());
            }
        }
    }

    /// Checks what needs no technology. Returns whether the input is usable.
    pub(crate) fn check(&self, rc: &TechRc, ctx: &mut Ctx) -> bool {
        let others = [
            ("layer_rc", !rc.layers.is_empty()),
            ("via_rc", !rc.vias.is_empty()),
            ("rcx_rules", rc.rcx.is_some()),
        ];
        let others: Vec<&str> = others.iter().filter(|o| o.1).map(|o| o.0).collect();
        let mut ok = others.is_empty();
        if !ok {
            ctx.emit(
                LB0178,
                format!(
                    "`rc_model` is the one source of wire data, and the build also has {}",
                    others.join(", ")
                ),
                None,
            );
        }
        if !self.temp_c.is_finite() {
            let text = format!("`temp_c` of `rc_model` is {}", self.temp_c);
            ctx.emit(LB0179, text, None);
            ok = false;
        }
        if !(self.track_fill > 0.0 && self.track_fill <= 1.0) {
            let text = format!(
                "`track_fill` of `rc_model` is {}, not above 0 and at most 1",
                self.track_fill
            );
            ctx.emit(LB0179, text, None);
            ok = false;
        }
        ok
    }

    /// Warns of Liberty files for another temperature than that of the wires, once for each
    /// temperature. A file without one is not compared.
    pub(crate) fn temperatures(&self, libs: &[(&str, &craft_liberty::Library)], ctx: &mut Ctx) {
        for &(file, lib) in libs {
            let mut given = Vec::new();
            if let Some(t) = &lib.nom_temperature {
                given.push(("`nom_temperature`".to_owned(), t.value.value, t.span));
            }
            let groups = &lib.operating_conditions;
            let group = match &lib.default_operating_conditions {
                Some(name) => groups.iter().find(|g| g.name == name.value),
                None => groups.first().filter(|_| groups.len() == 1),
            };
            if let Some((g, t)) = group.and_then(|g| Some((g, g.temperature.as_ref()?))) {
                given.push((
                    format!("operating_conditions `{}`", g.name),
                    t.value,
                    g.span,
                ));
            }
            // One file with one temperature in both places is one warning.
            given.dedup_by(|b, a| a.1.to_bits() == b.1.to_bits());
            for (what, t, span) in given {
                let t = t + 0.0;
                if t.to_bits() != (self.temp_c + 0.0).to_bits() {
                    let text = format!(
                        "{file}: the cells are for {t} degrees Celsius ({what}), and the wires for {}, `temp_c` of `rc_model`",
                        self.temp_c
                    );
                    ctx.fold(LB0184, &t.to_string(), &text, Some(span.loc(file)));
                }
            }
        }
    }

    /// The name in the file of each routing layer, from the lowest; `None` with an error.
    fn names(&self, layers: &[Layer], ctx: &mut Ctx) -> Option<Vec<Option<String>>> {
        let mut map: Vec<(&str, &str)> = Vec::new();
        let mut ok = true;
        for entry in &self.layer_map {
            let routing = |n: &str| {
                layers
                    .iter()
                    .any(|l| l.kind == LayerKind::Routing && l.name == n)
            };
            let why = match entry.split_once('=') {
                None => "is not `layer=name`",
                Some((l, _)) if !routing(l) => "names no routing layer of the technology LEF",
                Some((l, _)) if map.iter().any(|m| m.0 == l) => {
                    "names a layer that another entry has"
                }
                Some(pair) => {
                    map.push(pair);
                    continue;
                }
            };
            let text = format!("the entry `{entry}` of `layer_map` of `rc_model` {why}");
            ctx.emit(LB0179, text, None);
            ok = false;
        }
        let names = layers
            .iter()
            .filter(|l| l.kind == LayerKind::Routing)
            .map(|l| {
                let name = map.iter().find(|m| m.0 == l.name).map_or(&*l.name, |m| m.1);
                (!name.is_empty()).then(|| name.to_owned())
            })
            .collect();
        ok.then_some(names)
    }

    /// Reads the file and gives the layers and the vias their values. `None` with an error.
    pub(crate) fn apply(
        &self,
        layers: &mut [Layer],
        route: &mut RouteRules,
        dbu: f64,
        ctx: &mut Ctx,
    ) -> Option<Arc<RcModel>> {
        let choices = RcChoices {
            corner: self.corner.clone(),
            temp_c: self.temp_c + 0.0,
            track_fill: self.track_fill,
            layers: self.names(layers, ctx)?,
            nominal_resistance: self.nominal_resistance.clone(),
        };
        let rc = match RcModel::new(&self.name, self.bytes.clone(), choices) {
            Ok(rc) => rc,
            Err(d) => {
                ctx.push(d);
                return None;
            }
        };
        for d in rc.corner().notes(&self.name) {
            ctx.push(d);
        }
        if let Some(d) = rc.nominal_note() {
            ctx.push(d);
        }
        let stack = match rc.stack(layers, dbu) {
            Ok(s) => s,
            Err(lost) => {
                ctx.emit(
                    LB0180,
                    format!(
                        "the model file `{}` has no layer {}; its layers of wires are {}",
                        self.name,
                        lost.join(", "),
                        rc.corner().layer_names()
                    ),
                    None,
                );
                return None;
            }
        };
        if let Some(d) = rc.corner().thickness_note(&stack.metals) {
            ctx.push(d);
        }
        let values = Values {
            rc: &rc,
            stack: &stack,
            dbu,
        };
        let wires = values.wires(layers, ctx);
        let vias = values.vias(layers, route, ctx);
        (wires && vias).then(|| Arc::new(rc))
    }
}

/// Removes the values of the technology LEF, with a note that says for how many layers.
pub(crate) fn clear(layers: &mut [Layer], ctx: &mut Ctx) {
    let mut n = 0;
    for l in layers {
        let had = [
            l.r_kohm_per_um.take(),
            l.c_ff_per_um.take(),
            l.via_r_kohm.take(),
        ];
        n += usize::from(had.iter().any(Option::is_some));
    }
    if n > 0 {
        ctx.emit(
            LB0182,
            format!(
                "`rc_model` takes the place of the wire data of {n} layers of the technology LEF"
            ),
            None,
        );
    }
}

/// The answers of the model for the technology.
struct Values<'a> {
    rc: &'a RcModel,
    stack: &'a RcStack,
    dbu: f64,
}

impl Values<'_> {
    /// Gives each metal the values of its default wire. Returns whether every one has them.
    fn wires(&self, layers: &mut [Layer], ctx: &mut Ctx) -> bool {
        let design = self.stack.design(self.rc);
        let (fill, temp_c) = (self.rc.choices().track_fill, self.rc.choices().temp_c);
        let mut ok = true;
        for (l, metal) in layers.iter_mut().zip(&self.stack.metal_of_layer) {
            let Some(m) = *metal else { continue };
            let made = design
                .capacitance(m, fill, [fill; 2])
                .and_then(|c| Ok((c, design.resistance(m, fill, temp_c)?)));
            match made {
                Ok((c, r)) => (l.c_ff_per_um, l.r_kohm_per_um) = (Some(c), Some(r)),
                Err(e) => {
                    let text = format!("the default wire of layer `{}`: {}", l.name, no_mean(e));
                    ctx.emit(LB0181, text, None);
                    ok = false;
                }
            }
        }
        ok
    }

    /// Gives each via definition between two metals of the model its resistance, and each cut
    /// layer that of one cut of its first default via, or of its first via. Returns whether every
    /// cut layer with such a via has it. A via without an answer has no resistance and a warning.
    fn vias(&self, layers: &mut [Layer], route: &mut RouteRules, ctx: &mut Ctx) -> bool {
        // The cut layers of vias without an answer.
        let mut asked = vec![false; layers.len()];
        // Whether the value of a cut layer is that of a default via.
        let mut by_default = vec![false; layers.len()];
        for def in &mut route.vias {
            def.r_kohm = None;
            let metal = |l: craft_core::id::LayerId| {
                self.stack.metal_of_layer.get(l.index()).copied().flatten()
            };
            let (Some(lower), Some(upper)) = (metal(def.bottom), metal(def.top)) else {
                continue;
            };
            match self.cut(def, lower, upper) {
                Ok((r, cuts)) => {
                    def.r_kohm = Some(r / cuts);
                    let i = def.cut.index();
                    let first = layers[i].via_r_kohm.is_none();
                    if first || (def.default && !by_default[i]) {
                        layers[i].via_r_kohm = Some(r);
                        by_default[i] = def.default;
                    }
                }
                Err(why) => {
                    ctx.emit(LB0183, format!("the via `{}`: {why}", def.name), None);
                    asked[def.cut.index()] = true;
                }
            }
        }
        let mut ok = true;
        for (l, _) in layers
            .iter()
            .zip(asked)
            .filter(|(l, a)| *a && l.via_r_kohm.is_none())
        {
            let text = format!("no via of the cut layer `{}` has a resistance", l.name);
            ctx.emit(LB0181, text, None);
            ok = false;
        }
        for name in self.cuts_without_a_via(layers, route) {
            let text = format!(
                "the technology LEF has no via of the cut layer `{name}`, so nothing says how large its cuts are; the layer has no resistance"
            );
            ctx.emit(LB0185, text, None);
        }
        ok
    }

    /// The cut layers between two metals of the model that no via definition uses.
    fn cuts_without_a_via<'l>(&self, layers: &'l [Layer], route: &RouteRules) -> Vec<&'l str> {
        let metal = |i: usize| self.stack.metal_of_layer.get(i).copied().flatten();
        let routing = |i: &usize| layers[*i].kind == LayerKind::Routing;
        (0..layers.len())
            .filter(|&i| layers[i].kind == LayerKind::Cut)
            .filter(|&i| {
                let below = (0..i).rev().find(routing).and_then(metal);
                let above = (i + 1..layers.len()).find(routing).and_then(metal);
                below.is_some() && above.is_some()
            })
            .filter(|&i| route.vias.iter().all(|v| v.cut.index() != i))
            .map(|i| layers[i].name.as_str())
            .collect()
    }

    /// The resistance of one cut of a via definition and the number of its cuts.
    fn cut(&self, def: &ViaDef, lower: usize, upper: usize) -> Result<(f64, f64), &'static str> {
        let on = |layer| def.shapes.iter().filter(move |s| s.layer == layer);
        let cut = on(def.cut).next().ok_or("it has no cut shape")?.rect;
        let um = |twice: i64| {
            #[allow(clippy::cast_precision_loss, reason = "a length in DBU")]
            let v = twice as f64;
            v / (2.0 * self.dbu)
        };
        let twice = |v: i32| 2 * i64::from(v);
        // Twice the centre, to stay in whole units.
        let centre = [
            i64::from(cut.lo.x) + i64::from(cut.hi.x),
            i64::from(cut.lo.y) + i64::from(cut.hi.y),
        ];
        let size = [
            um(twice(cut.hi.x) - twice(cut.lo.x)),
            um(twice(cut.hi.y) - twice(cut.lo.y)),
        ];
        let pad = |layer| {
            let pad = on(layer).map(|s| s.rect).reduce(|a, b| a.union(&b));
            let pad = pad.ok_or("it has no metal on one of its layers")?;
            Ok::<_, &str>([
                [pad.lo.x, pad.hi.x].map(|v| um(twice(v) - centre[0])),
                [pad.lo.y, pad.hi.y].map(|v| um(twice(v) - centre[1])),
            ])
        };
        let pads = [pad(def.bottom)?, pad(def.top)?];
        let layers = [lower, upper].map(|m| self.stack.metals[m].layer);
        let temp_c = self.rc.choices().temp_c;
        let r = self.rc.corner().via_kohm(layers, size, pads, temp_c)?;
        #[allow(clippy::cast_precision_loss, reason = "a cut count is small")]
        Ok((r, on(def.cut).count() as f64))
    }
}

/// Why a default wire has no value.
fn no_mean(e: NoMean) -> &'static str {
    match e {
        NoMean::Resistance(why) => why,
        NoMean::NotNext(0) => "the layer below it in the model file is not the next one of the LEF",
        NoMean::NotNext(_) => "the layer above it in the model file is not the next one of the LEF",
        NoMean::Capacitance(lack) => lack.why,
    }
}
