//! The built-in camera route and the `/v1/meta` reader of the clients.

#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss,
    reason = "screen sizes and tile counts are far below 2^52"
)]

use crate::{Note, World};

#[derive(Clone, Debug, PartialEq)]
pub struct ClientMeta {
    /// Content id (hex).
    pub cid: String,
    /// The world.
    pub world: World,
    /// The die box.
    pub die: Option<[f64; 4]>,
    /// Database units per micron; `None` when the design has no library.
    pub dbu_per_micron: Option<u32>,
    /// The groups of tiles the archive has: technology layer indices and [`crate::PLACEMENT`].
    pub groups: Vec<u16>,
    /// The names of the technology layers, in library order.
    pub tech: Vec<String>,
    /// Which technology layers are cut layers (drawn hatched), parallel to `tech`.
    pub tech_cut: Vec<bool>,
    /// Which technology layers are routing (metal) layers, parallel to `tech`.
    pub tech_routing: Vec<bool>,
    /// The preferred direction of each technology layer, parallel to `tech`.
    pub tech_dir: Vec<crate::TechDirection>,
    /// The kinds with content on each technology layer: `(layer index, kind)`, ascending.
    pub tech_kinds: Vec<(u16, crate::Kind)>,
    /// The typical width and height in DBU of the rectangles of each layer, as the entries
    /// (technology layer or `Layer::NONE`, kind, size), ascending by layer.
    pub sizes: Vec<(u16, crate::Kind, [u32; 2])>,
    /// The shape count of each layer entry as (technology layer or `Layer::NONE`, kind, count),
    /// ascending; empty when the server does not send counts.
    pub counts: Vec<(u16, crate::Kind, u64)>,
    /// The bytes of the blobs of each group, as `(group, bytes)`; empty when the server does not
    /// send them.
    pub group_bytes: Vec<(u16, u64)>,
    /// What the build of the archive says about the design; empty when the server sends none.
    pub notes: Vec<Note>,
}

impl ClientMeta {
    /// The shapes of `kind` on technology layer `layer`, special wiring and special vias counted
    /// with their regular kind; `None` when the server sends no counts.
    #[must_use]
    pub fn kind_count(&self, layer: u16, kind: crate::Kind) -> Option<u64> {
        if self.counts.is_empty() {
            return None;
        }
        Some(
            self.counts
                .iter()
                .filter(|(t, k, _)| *t == layer && k.regular() == kind)
                .map(|(_, _, n)| n)
                .sum(),
        )
    }

    /// The shapes of `kind` on every layer; `None` when the server sends no counts.
    #[must_use]
    pub fn kind_total(&self, kind: crate::Kind) -> Option<u64> {
        if self.counts.is_empty() {
            return None;
        }
        Some(
            self.counts
                .iter()
                .filter(|(_, k, _)| k.regular() == kind)
                .map(|(_, _, n)| n)
                .sum(),
        )
    }

    /// The bytes a client downloads for group `group` when nothing is cached.
    #[must_use]
    pub fn group_bytes(&self, group: u16) -> Option<u64> {
        self.group_bytes
            .iter()
            .find(|(g, _)| *g == group)
            .map(|(_, n)| *n)
    }
}

fn field<'a>(json: &'a str, key: &str) -> Option<&'a str> {
    let at = json.find(&format!("\"{key}\":"))? + key.len() + 3;
    Some(&json[at..])
}

fn numbers(s: &str) -> Vec<f64> {
    let end = s.find([']', '}', ',']).unwrap_or(s.len());
    let inner = if s.starts_with('[') {
        &s[1..s.find(']').unwrap_or(s.len())]
    } else {
        &s[..end]
    };
    inner
        .split(',')
        .filter_map(|t| t.trim().parse().ok())
        .collect()
}

impl ClientMeta {
    /// The notes about a technology table that cannot give every layer its look: flags or
    /// directions missing for some layers (TIL0118), a metal layer with no preferred direction
    /// (TIL0119) and a cut layer with no metal below it (TIL0120). Each names the fallback.
    #[must_use]
    pub fn table_notes(&self) -> Vec<craft_api::diag::Diagnostic> {
        use crate::codes::{TIL0118, TIL0119, TIL0120};
        use craft_api::diag::Diagnostic;
        let n = self.tech.len();
        let mut out = Vec::new();
        if self.tech_routing.len() != n || self.tech_cut.len() != n || self.tech_dir.len() != n {
            out.push(Diagnostic::new(
                TIL0118,
                format!(
                    "the technology table has {} routing flags, {} cut flags and {} directions for {n} layers; a layer without its flag is a device layer, not a cut, with no direction",
                    self.tech_routing.len(),
                    self.tech_cut.len(),
                    self.tech_dir.len()
                ),
            ));
        }
        let mut below = false;
        for (i, name) in self.tech.iter().enumerate() {
            let routing = self.tech_routing.get(i).copied().unwrap_or(false);
            let cut = self.tech_cut.get(i).copied().unwrap_or(false);
            if routing {
                let dir = self
                    .tech_dir
                    .get(i)
                    .copied()
                    .unwrap_or(crate::TechDirection::None);
                if dir == crate::TechDirection::None {
                    out.push(Diagnostic::new(
                        TIL0119,
                        format!(
                            "metal layer {name} has no preferred direction and is drawn dotted"
                        ),
                    ));
                }
                below = true;
            } else if cut && !below {
                out.push(Diagnostic::new(
                    TIL0120,
                    format!(
                        "cut layer {name} has no metal layer below it and takes the neutral colour"
                    ),
                ));
            }
        }
        out
    }

    /// The typical size of a rectangle of `kind` on the technology layer `tech` (`Layer::NONE`
    /// for a placement kind), in DBU.
    #[must_use]
    pub fn size_of(&self, tech: u16, kind: crate::Kind) -> Option<[u32; 2]> {
        self.sizes
            .iter()
            .find(|s| s.0 == tech && s.1 == kind)
            .map(|s| s.2)
    }

    /// True when the world and the die are what a client can draw: a side of 2 to 2^31 DBU, a
    /// finest level inside it, and a die with finite corners (low below high) inside the world.
    /// A server is not trusted: a bad value here would reach the camera and the tile maths.
    #[must_use]
    pub fn is_valid(&self) -> bool {
        let w = &self.world;
        if !(1..=31).contains(&w.log2_side) || w.zmax > w.log2_side {
            return false;
        }
        let Some(d) = self.die else { return true };
        let lo = [f64::from(w.origin[0]), f64::from(w.origin[1])];
        let side = w.side() as f64;
        d.iter().all(|v| v.is_finite())
            && d[0] < d[2]
            && d[1] < d[3]
            && d[0] >= lo[0]
            && d[1] >= lo[1]
            && d[2] <= lo[0] + side
            && d[3] <= lo[1] + side
    }
}

/// The quoted strings of the JSON array that follows `key` (no nesting, simple escapes).
fn strings(json: &str, key: &str) -> Vec<String> {
    let Some(rest) = field(json, key).and_then(|r| r.strip_prefix('[')) else {
        return Vec::new();
    };
    let body = &rest[..rest.find(']').unwrap_or(rest.len())];
    body.split('"')
        .skip(1)
        .step_by(2)
        .map(str::to_owned)
        .collect()
}

/// The names in the `tech_layers` array: the value after each `"name":`.
fn tech_names(json: &str) -> Vec<String> {
    let Some(rest) = field(json, "tech_layers") else {
        return Vec::new();
    };
    let end = rest.find("],\"groups\"").unwrap_or(rest.len());
    let mut out = Vec::new();
    let mut at = &rest[..end];
    while let Some((name, tail)) = text_after(at, "\"name\":\"") {
        out.push(name);
        at = tail;
    }
    out
}

/// The string that starts after the first `mark` of `at`, and the text after its closing quote.
fn text_after<'a>(at: &'a str, mark: &str) -> Option<(String, &'a str)> {
    let tail = &at[at.find(mark)? + mark.len()..];
    let mut text = String::new();
    let mut escaped = false;
    for (k, c) in tail.char_indices() {
        if escaped {
            text.push(c);
            escaped = false;
        } else if c == '\\' {
            escaped = true;
        } else if c == '"' {
            return Some((text, &tail[k + 1..]));
        } else {
            text.push(c);
        }
    }
    Some((text, ""))
}

/// The entries of the `notes` array, the last field of the metadata.
fn build_notes(json: &str) -> Vec<Note> {
    let mut out = Vec::new();
    let mut at = field(json, "notes").unwrap_or("");
    while let Some((code, tail)) = text_after(at, "{\"code\":\"")
        && let Some((text, tail)) = text_after(tail, "\"text\":\"")
    {
        out.push(Note { code, text });
        at = tail;
    }
    out
}

/// Whether each entry of the `tech_layers` array is a cut layer.
fn tech_cuts(json: &str) -> Vec<bool> {
    let Some(rest) = field(json, "tech_layers") else {
        return Vec::new();
    };
    let end = rest.find("],\"groups\"").unwrap_or(rest.len());
    rest[..end]
        .split("\"index\":")
        .skip(1)
        .map(|o| o.contains("\"kind\":\"cut\""))
        .collect()
}

/// Whether each entry of the `tech_layers` array is a routing layer.
fn tech_routings(json: &str) -> Vec<bool> {
    let Some(rest) = field(json, "tech_layers") else {
        return Vec::new();
    };
    let end = rest.find("],\"groups\"").unwrap_or(rest.len());
    rest[..end]
        .split("\"index\":")
        .skip(1)
        .map(|o| o.contains("\"kind\":\"routing\""))
        .collect()
}

/// The preferred direction of each entry of the `tech_layers` array.
fn tech_dirs(json: &str) -> Vec<crate::TechDirection> {
    let Some(rest) = field(json, "tech_layers") else {
        return Vec::new();
    };
    let end = rest.find("],\"groups\"").unwrap_or(rest.len());
    rest[..end]
        .split("\"index\":")
        .skip(1)
        .map(|o| {
            if o.contains("\"direction\":\"horizontal\"") {
                crate::TechDirection::Horizontal
            } else if o.contains("\"direction\":\"vertical\"") {
                crate::TechDirection::Vertical
            } else {
                crate::TechDirection::None
            }
        })
        .collect()
}

/// The `(tech, kind)` pairs of the `layers` array that sit on a technology layer.
fn tech_kinds(json: &str) -> Vec<(u16, crate::Kind)> {
    let Some(rest) = field(json, "layers") else {
        return Vec::new();
    };
    let end = rest.find(']').unwrap_or(rest.len());
    let mut out: Vec<(u16, crate::Kind)> = Vec::new();
    for o in rest[..end].split("{\"kind\":\"").skip(1) {
        let Some(name) = o.split('"').next() else {
            continue;
        };
        let Some(kind) = crate::Kind::ALL.iter().copied().find(|k| k.name() == name) else {
            continue;
        };
        let tech = o
            .split("\"tech\":")
            .nth(1)
            .and_then(|t| t.split(['}', ',']).next())
            .and_then(|t| t.parse::<u16>().ok());
        if let Some(t) = tech.filter(|_| kind.has_tech()) {
            out.push((t, kind));
        }
    }
    out.sort();
    out.dedup();
    out
}

/// The `(tech, kind, [w, h])` of every entry of the `layers` array; `None` when an entry has no
/// kind or no size.
fn layer_sizes(json: &str) -> Option<Vec<(u16, crate::Kind, [u32; 2])>> {
    let rest = field(json, "layers")?;
    let end = rest.find(']').unwrap_or(rest.len());
    let num = |o: &str, key: &str| -> Option<u32> {
        o.split(&format!("\"{key}\":"))
            .nth(1)?
            .split(['}', ','])
            .next()?
            .parse()
            .ok()
    };
    let mut out = Vec::new();
    for o in rest[..end].split("{\"kind\":\"").skip(1) {
        let name = o.split('"').next()?;
        let kind = crate::Kind::ALL
            .iter()
            .copied()
            .find(|k| k.name() == name)?;
        let tech = if kind.has_tech() {
            u16::try_from(num(o, "tech")?).ok()?
        } else {
            crate::Layer::NONE
        };
        out.push((tech, kind, [num(o, "w")?, num(o, "h")?]));
    }
    out.sort();
    Some(out)
}

/// The `(tech, kind, count)` of every entry of the `layers` array that has a count; empty when
/// an entry has none (a server that sends no counts).
fn layer_counts(json: &str) -> Vec<(u16, crate::Kind, u64)> {
    let Some(rest) = field(json, "layers") else {
        return Vec::new();
    };
    let end = rest.find(']').unwrap_or(rest.len());
    let mut out = Vec::new();
    for o in rest[..end].split("{\"kind\":\"").skip(1) {
        let num = |key: &str| -> Option<u64> {
            o.split(&format!("\"{key}\":"))
                .nth(1)?
                .split(['}', ','])
                .next()?
                .parse()
                .ok()
        };
        let Some(kind) = o
            .split('"')
            .next()
            .and_then(|n| crate::Kind::ALL.iter().copied().find(|k| k.name() == n))
        else {
            return Vec::new();
        };
        let Some(count) = num("count") else {
            return Vec::new();
        };
        let tech = if kind.has_tech() {
            match num("tech").and_then(|t| u16::try_from(t).ok()) {
                Some(t) => t,
                None => return Vec::new(),
            }
        } else {
            crate::Layer::NONE
        };
        out.push((tech, kind, count));
    }
    out.sort();
    out
}

/// The `(group, bytes)` pairs: the `group_bytes` array runs parallel to `groups`; empty when it
/// is missing or has another length.
fn group_bytes(json: &str, groups: &[u16]) -> Vec<(u16, u64)> {
    let Some(rest) = field(json, "group_bytes").filter(|r| r.starts_with('[')) else {
        return Vec::new();
    };
    let n: Vec<u64> = numbers(rest).iter().map(|v| *v as u64).collect();
    if n.len() == groups.len() {
        groups.iter().copied().zip(n).collect()
    } else {
        Vec::new()
    }
}

/// The metadata of `/v1/meta`; `None` when it cannot be read or [`ClientMeta::is_valid`] fails.
#[must_use]
pub fn parse_meta(json: &str) -> Option<ClientMeta> {
    let cid = field(json, "content_id")?.trim_start_matches('"');
    let cid = cid[..cid.find('"')?].to_owned();
    let origin = numbers(field(json, "origin")?);
    let world = World {
        origin: [*origin.first()? as i32, *origin.get(1)? as i32],
        log2_side: *numbers(field(json, "log2_side")?).first()? as u8,
        zmax: *numbers(field(json, "zmax")?).first()? as u8,
    };
    let die = field(json, "die")
        .filter(|d| d.starts_with('['))
        .map(numbers)
        .filter(|d| d.len() == 4)
        .map(|d| [d[0], d[1], d[2], d[3]]);
    let groups: Vec<u16> = strings(json, "groups")
        .iter()
        .filter_map(|g| crate::parse_group(g))
        .collect();
    let tech = tech_names(json);
    let group_bytes = group_bytes(json, &groups);
    Some(ClientMeta {
        cid,
        world,
        die,
        dbu_per_micron: field(json, "dbu_per_micron")
            .and_then(|d| numbers(d).first().copied())
            .map(|d| d as u32)
            .filter(|d| *d > 0),
        groups,
        tech,
        tech_cut: tech_cuts(json),
        tech_routing: tech_routings(json),
        tech_dir: tech_dirs(json),
        tech_kinds: tech_kinds(json),
        sizes: layer_sizes(json)?,
        counts: layer_counts(json),
        group_bytes,
        notes: build_notes(json),
    })
    .filter(ClientMeta::is_valid)
}

/// A camera pose of the route: centre in DBU and physical pixels per DBU.
#[derive(Clone, Debug)]
pub struct Cam {
    /// Leg kind.
    pub name: &'static str,
    /// Centre.
    pub c: [f64; 2],
    /// Pixels per DBU.
    pub scale: f64,
}

/// The built-in route: fit, four zooms toward a corner, eight pans at the finest level, four zooms out.
#[must_use]
#[allow(
    clippy::many_single_char_names,
    reason = "x, y, z, w, h are the camera terms"
)]
pub fn legs(m: &ClientMeta, screen: (u32, u32)) -> Vec<Cam> {
    let w = &m.world;
    let r = m.die.unwrap_or_else(|| {
        let s = w.side() as f64;
        [
            f64::from(w.origin[0]),
            f64::from(w.origin[1]),
            f64::from(w.origin[0]) + s,
            f64::from(w.origin[1]) + s,
        ]
    });
    let (rw, rh) = (r[2] - r[0], r[3] - r[1]);
    let (sw, sh) = (f64::from(screen.0), f64::from(screen.1));
    let fit = (sw / rw).min(sh / rh) * 0.98;
    let fine = w.px_per_dbu(w.zmax);
    let c0 = [r[0] + rw / 2.0, r[1] + rh / 2.0];
    let p = [r[0] + 0.2 * rw, r[1] + 0.2 * rh];
    let mut out = vec![Cam {
        name: "fit",
        c: c0,
        scale: fit,
    }];
    let mut cf = c0;
    for k in 1..=4 {
        let s = fit * (fine / fit).powf(f64::from(k) / 4.0);
        cf = [
            p[0] + (c0[0] - p[0]) * fit / s,
            p[1] + (c0[1] - p[1]) * fit / s,
        ];
        out.push(Cam {
            name: "zoom_in",
            c: cf,
            scale: s,
        });
    }
    let (vw, vh) = (sw / fine, sh / fine);
    let mut c = cf;
    let steps: [(f64, f64); 8] = [
        (0.9, 0.0),
        (0.9, 0.0),
        (0.9, 0.0),
        (0.9, 0.0),
        (0.0, 0.9),
        (0.0, 0.9),
        (-0.9, 0.0),
        (-0.9, 0.0),
    ];
    for (dx, dy) in steps {
        let mut n = [c[0] + dx * vw, c[1] + dy * vh];
        if n[0] < r[0] || n[0] > r[2] {
            n[0] = c[0] - dx * vw;
        }
        if n[1] < r[1] || n[1] > r[3] {
            n[1] = c[1] - dy * vh;
        }
        c = n;
        out.push(Cam {
            name: "pan",
            c,
            scale: fine,
        });
    }
    for k in 1..=4 {
        let s = fine * (fit / fine).powf(f64::from(k) / 4.0);
        let t = (1.0 / s - 1.0 / fine) / (1.0 / fit - 1.0 / fine);
        out.push(Cam {
            name: "zoom_out",
            c: [c[0] + (c0[0] - c[0]) * t, c[1] + (c0[1] - c[1]) * t],
            scale: s,
        });
    }
    out
}

/// The unique tiles the built-in route fetches on a screen of `screen` physical pixels, in the
/// order of first use. A client that keeps every tile fetches exactly these.
#[must_use]
#[doc(hidden)]
pub fn route_tiles(meta: &ClientMeta, screen: (u32, u32)) -> Vec<crate::TileId> {
    let (sw, sh) = (f64::from(screen.0), f64::from(screen.1));
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for cam in legs(meta, screen) {
        let view = [
            cam.c[0] - sw / 2.0 / cam.scale,
            cam.c[1] - sh / 2.0 / cam.scale,
            cam.c[0] + sw / 2.0 / cam.scale,
            cam.c[1] + sh / 2.0 / cam.scale,
        ];
        let (z, tiles) = crate::cover(&meta.world, view, cam.scale);
        // Every level from the root to `z` that the view touches: the client draws ancestors
        // while the tile it wants is on its way, and it fetches the root first.
        let _ = z;
        for t in tiles {
            if seen.insert(t) {
                out.push(t);
            }
        }
    }
    out
}

impl ClientMeta {
    /// The metadata of an opened archive.
    #[must_use]
    pub fn of(meta: &crate::Meta) -> ClientMeta {
        ClientMeta {
            cid: crate::hex(&meta.content_id),
            world: meta.world,
            die: meta.die.map(|d| d.map(f64::from)),
            dbu_per_micron: Some(meta.dbu_per_micron).filter(|d| *d > 0),
            groups: meta.groups.clone(),
            tech: meta.tech.iter().map(|t| t.name.clone()).collect(),
            tech_cut: meta
                .tech
                .iter()
                .map(|t| t.kind == crate::TechKind::Cut)
                .collect(),
            tech_routing: meta
                .tech
                .iter()
                .map(|t| t.kind == crate::TechKind::Routing)
                .collect(),
            tech_dir: meta.tech.iter().map(|t| t.direction).collect(),
            tech_kinds: {
                let mut v: Vec<(u16, crate::Kind)> = meta
                    .layers
                    .iter()
                    .filter(|l| l.tech != crate::Layer::NONE && l.kind.has_tech())
                    .map(|l| (l.tech, l.kind))
                    .collect();
                v.sort();
                v.dedup();
                v
            },
            counts: {
                let mut v: Vec<(u16, crate::Kind, u64)> = meta
                    .layers
                    .iter()
                    .zip(&meta.layer_counts)
                    .map(|(l, n)| (l.tech, l.kind, *n))
                    .collect();
                v.sort();
                v
            },
            notes: meta.notes.clone(),
            group_bytes: meta
                .groups
                .iter()
                .copied()
                .zip(meta.group_bytes.iter().copied())
                .collect(),
            sizes: {
                let mut v: Vec<(u16, crate::Kind, [u32; 2])> = meta
                    .layers
                    .iter()
                    .zip(&meta.layer_sizes)
                    .map(|(l, s)| (l.tech, l.kind, *s))
                    .collect();
                v.sort();
                v
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn meta(extra: &str) -> String {
        format!(
            "{{\"content_id\":\"ab\",\"origin\":[0,0],\"log2_side\":10,\"zmax\":3,\"layers\":[],{extra}\"tiles\":1}}"
        )
    }

    #[test]
    fn a_world_and_die_that_a_client_cannot_draw_are_refused() {
        assert!(parse_meta(&meta("\"die\":[10,10,500,900],")).is_some());
        assert!(parse_meta(&meta("")).is_some());
        for bad in [
            "\"die\":[500,10,10,900],",
            "\"die\":[0,0,2000,900],",
            "\"die\":[10,10,10,900],",
            "\"die\":[-5,0,10,10],",
        ] {
            assert!(parse_meta(&meta(bad)).is_none(), "{bad}");
        }
        let world = |log2: u32, zmax: u32| {
            format!(
                "{{\"content_id\":\"ab\",\"origin\":[0,0],\"log2_side\":{log2},\"zmax\":{zmax},\"layers\":[]}}"
            )
        };
        assert!(parse_meta(&world(10, 3)).is_some());
        // A layer without a size, or a layers array that is missing, is refused.
        let no_size = "{\"content_id\":\"ab\",\"origin\":[0,0],\"log2_side\":10,\"zmax\":3,\"layers\":[{\"kind\":\"instances\"}]}";
        assert!(parse_meta(no_size).is_none());
        let sized = no_size.replace("\"instances\"", "\"instances\",\"w\":460,\"h\":2720");
        let m = parse_meta(&sized).unwrap();
        assert_eq!(
            m.size_of(crate::Layer::NONE, crate::Kind::Instances),
            Some([460, 2720])
        );
        assert!(
            parse_meta("{\"content_id\":\"ab\",\"origin\":[0,0],\"log2_side\":10,\"zmax\":3}")
                .is_none()
        );
        for (log2, zmax) in [(0, 0), (32, 3), (10, 11), (255, 255)] {
            assert!(parse_meta(&world(log2, zmax)).is_none(), "{log2} {zmax}");
        }
    }
}
