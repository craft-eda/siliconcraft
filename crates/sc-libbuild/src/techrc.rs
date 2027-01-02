//! Wire resistance and capacitance per layer, given as a parameter of the lib build.
//!
//! A technology LEF may carry no `RESISTANCE` and `CAPACITANCE` on its routing layers (the
//! ASAP7 LEF does not), and the timer needs both for the wires. The values come from the
//! parameter instead, one library per corner. The LEF is read as it is. A layer that has
//! values in the LEF and in the parameter takes the parameter and reports both (`LB0076`).

use std::sync::Arc;

use craft_db::library::{Layer, LayerKind};

use crate::codes::{LB0075, LB0076, LB0077, LB0078, LB0175, LB0176, LB0177};
use crate::ctx::Ctx;

/// The wire RC of one routing layer.
#[derive(Debug, Clone, PartialEq)]
pub struct LayerRc {
    /// The layer name in the technology LEF.
    pub layer: String,
    /// Resistance in kOhm per micron.
    pub resistance_kohm_per_um: f64,
    /// Capacitance in fF per micron.
    pub capacitance_ff_per_um: f64,
}

/// The resistance of the vias of one cut layer.
#[derive(Debug, Clone, PartialEq)]
pub struct ViaRc {
    /// The cut layer name in the technology LEF.
    pub layer: String,
    /// Resistance of one via in kOhm.
    pub resistance_kohm: f64,
}

/// The extraction rules file (`OpenRCX` pattern tables) of a build.
#[derive(Debug, Clone, PartialEq)]
pub struct RcxInput {
    /// The file name, for messages. Not hashed.
    pub name: String,
    /// The bytes of the file. The input hash covers them.
    pub bytes: Vec<u8>,
}

/// The wire RC parameter of a build.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TechRc {
    /// Routing layers.
    pub layers: Vec<LayerRc>,
    /// Cut layers.
    pub vias: Vec<ViaRc>,
    /// The extraction tables of the technology, stored with the library.
    pub rcx: Option<RcxInput>,
    /// The model of the wires and vias, which takes the place of all of the above and of the
    /// values of the technology LEF.
    pub model: Option<crate::rc_model::RcModelInput>,
}

#[cfg(test)]
#[path = "techrc_tests.rs"]
mod tests;

fn len_bytes(n: usize) -> [u8; 8] {
    (n as u64).to_le_bytes()
}

impl TechRc {
    /// Whether the parameter names no layer.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.layers.is_empty() && self.vias.is_empty() && self.rcx.is_none() && self.model.is_none()
    }

    /// Whether the parameter gives routing layer `name` its RC.
    pub(crate) fn has_layer(&self, name: &str) -> bool {
        self.layers.iter().any(|l| l.layer == name)
    }

    /// The bytes that the input hash covers: entries sorted by layer name, floats by bits.
    /// Empty for an empty parameter, so a build without it keeps its hash.
    pub(crate) fn canonical_bytes(&self) -> Vec<u8> {
        if self.is_empty() {
            return Vec::new();
        }
        let mut out = b"techrc".to_vec();
        let mut layers: Vec<&LayerRc> = self.layers.iter().collect();
        layers.sort_by(|a, b| a.layer.cmp(&b.layer));
        out.extend_from_slice(&len_bytes(layers.len()));
        for l in layers {
            out.extend_from_slice(&len_bytes(l.layer.len()));
            out.extend_from_slice(l.layer.as_bytes());
            out.extend_from_slice(&(l.resistance_kohm_per_um + 0.0).to_bits().to_le_bytes());
            out.extend_from_slice(&(l.capacitance_ff_per_um + 0.0).to_bits().to_le_bytes());
        }
        let mut vias: Vec<&ViaRc> = self.vias.iter().collect();
        vias.sort_by(|a, b| a.layer.cmp(&b.layer));
        out.extend_from_slice(&len_bytes(vias.len()));
        for v in vias {
            out.extend_from_slice(&len_bytes(v.layer.len()));
            out.extend_from_slice(v.layer.as_bytes());
            out.extend_from_slice(&(v.resistance_kohm + 0.0).to_bits().to_le_bytes());
        }
        if let Some(r) = &self.rcx {
            out.extend_from_slice(b"rcx");
            out.extend_from_slice(&len_bytes(r.bytes.len()));
            out.extend_from_slice(&r.bytes);
        }
        if let Some(m) = &self.model {
            m.hash_into(&mut out);
        }
        out
    }

    /// Checks the values: finite and not negative (`LB0077`), each layer named once
    /// (`LB0078`). Returns whether the parameter is usable.
    pub(crate) fn check(&self, ctx: &mut Ctx) -> bool {
        let mut ok = true;
        let mut bad = |what: String, v: f64, ctx: &mut Ctx| {
            if !v.is_finite() || v < 0.0 {
                ctx.emit(
                    LB0077,
                    format!("{what} is {v}, not a finite number of at least 0"),
                    None,
                );
                ok = false;
            }
        };
        for l in &self.layers {
            bad(
                format!("the resistance of layer `{}`", l.layer),
                l.resistance_kohm_per_um,
                ctx,
            );
            bad(
                format!("the capacitance of layer `{}`", l.layer),
                l.capacitance_ff_per_um,
                ctx,
            );
        }
        for v in &self.vias {
            bad(
                format!("the via resistance of layer `{}`", v.layer),
                v.resistance_kohm,
                ctx,
            );
        }
        let mut seen = std::collections::BTreeSet::new();
        for (kind, name) in self
            .layers
            .iter()
            .map(|l| ("wire", &l.layer))
            .chain(self.vias.iter().map(|v| ("via", &v.layer)))
        {
            if !seen.insert((kind, name.as_str())) {
                ctx.emit(
                    LB0078,
                    format!("layer `{name}` is given twice in the {kind} RC parameter"),
                    None,
                );
                ok = false;
            }
        }
        if let Some(m) = &self.model {
            ok &= m.check(self, ctx);
        }
        ok
    }

    /// Reads the extraction tables and checks them against the routing layers of the
    /// technology: as many routing layers as `LayerCount`, and no table of a metal outside it.
    /// `None` when the build has no tables, or on an error (`LB0175`, `LB0176`, `LB0177`).
    pub(crate) fn rcx_tables(
        &self,
        layers: &[Layer],
        ctx: &mut Ctx,
    ) -> Option<Arc<craft_rcx_rules::Rules>> {
        let input = self.rcx.as_ref()?;
        let (rules, notes) = match craft_rcx_rules::read(&input.bytes, &input.name) {
            Ok(r) => r,
            Err(ds) => {
                for d in ds {
                    ctx.push(d);
                }
                ctx.emit(
                    LB0177,
                    format!("the extraction rules `{}` are not read", input.name),
                    None,
                );
                return None;
            }
        };
        for n in notes {
            ctx.push(n);
        }
        let routing: Vec<&str> = layers
            .iter()
            .filter(|l| l.kind == LayerKind::Routing)
            .map(|l| l.name.as_str())
            .collect();
        if routing.len() != usize::from(rules.layer_count) {
            ctx.emit(
                LB0175,
                format!(
                    "the technology LEF has {} routing layers ({}) and the extraction rules have {} metals",
                    routing.len(),
                    routing.join(", "),
                    rules.layer_count
                ),
                None,
            );
            return None;
        }
        let mut ok = true;
        for t in &rules.tables {
            if t.metal == 0 || t.metal > rules.layer_count {
                ctx.emit(
                    LB0176,
                    format!(
                        "a table `{}` of metal {} but the file declares {} metals",
                        t.context, t.metal, rules.layer_count
                    ),
                    None,
                );
                ok = false;
                break;
            }
        }
        ok.then(|| Arc::new(rules))
    }

    /// Sets the RC of the layers from the parameter. A name that is not a layer of the right
    /// kind in the LEF is `LB0075`; a layer with values in the LEF takes the parameter and
    /// gets an `LB0076` note with both.
    pub(crate) fn apply(&self, layers: &mut [Layer], ctx: &mut Ctx) {
        let opt = |v: Option<f64>, unit: &str| {
            v.map_or_else(|| "none".to_owned(), |v| format!("{v} {unit}"))
        };
        for p in &self.layers {
            let Some(l) = layers
                .iter_mut()
                .find(|l| l.name == p.layer && l.kind == LayerKind::Routing)
            else {
                ctx.emit(
                    LB0075,
                    format!(
                        "the wire RC parameter names `{}`, which is not a routing layer of the technology LEF",
                        p.layer
                    ),
                    None,
                );
                continue;
            };
            if l.r_kohm_per_um.is_some() || l.c_ff_per_um.is_some() {
                ctx.emit(
                    LB0076,
                    format!(
                        "layer `{}`: the parameter ({} kOhm/um, {} fF/um) is used, not the LEF ({}, {})",
                        l.name,
                        p.resistance_kohm_per_um,
                        p.capacitance_ff_per_um,
                        opt(l.r_kohm_per_um, "kOhm/um"),
                        opt(l.c_ff_per_um, "fF/um"),
                    ),
                    None,
                );
            }
            l.r_kohm_per_um = Some(p.resistance_kohm_per_um + 0.0);
            l.c_ff_per_um = Some(p.capacitance_ff_per_um + 0.0);
        }
        for p in &self.vias {
            let Some(l) = layers
                .iter_mut()
                .find(|l| l.name == p.layer && l.kind == LayerKind::Cut)
            else {
                ctx.emit(
                    LB0075,
                    format!(
                        "the via RC parameter names `{}`, which is not a cut layer of the technology LEF",
                        p.layer
                    ),
                    None,
                );
                continue;
            };
            if let Some(old) = l.via_r_kohm {
                ctx.emit(
                    LB0076,
                    format!(
                        "layer `{}`: the parameter ({} kOhm) is used, not the LEF ({old} kOhm)",
                        l.name, p.resistance_kohm
                    ),
                    None,
                );
            }
            l.via_r_kohm = Some(p.resistance_kohm + 0.0);
        }
    }
}
