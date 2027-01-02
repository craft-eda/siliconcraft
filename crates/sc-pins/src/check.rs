//! The pin check: every port has a pin, each pin meets the pin geometry and the port rules.
//!
//! Each kind of violation has its own code. The pins are classified in parallel; the spacing
//! is checked per edge and layer on the sorted positions, and the groups and mirrored pairs in
//! parallel, so the work grows with the pins and the rules, not their product. The findings of
//! each kind are in pin order (groups and pairs in rule order), whatever the thread count.

use craft_api::diag::{Code, Diagnostic};
use craft_core::id::LayerId;
use rayon::prelude::*;

use crate::codes;
use crate::ports::{Bound, PinAt, edge_name, opposite};
use crate::rules::PinRules;
use crate::slots::{Edge, along, edge_of};

/// How many findings of one kind a message lists.
pub const LISTED: usize = 10;

/// The kinds of violation, in code order.
pub const KINDS: [Code; 13] = [
    codes::MISSING,
    codes::NOT_ON_EDGE,
    codes::WRONG_LAYER,
    codes::OFF_TRACK,
    codes::SPACING,
    codes::CORNER,
    codes::OUTSIDE_REGION,
    codes::IN_EXCLUSION,
    codes::GROUP_APART,
    codes::GROUP_ORDER,
    codes::MIRROR,
    codes::LAYER_RULE,
    codes::BELOW_AREA,
];

/// What each kind of [`KINDS`] is called in a message.
const WHAT: [&str; 13] = [
    "ports have no placed pin",
    "pins are not on an edge of the boundary",
    "pins are on a layer that is not in the list of their edge",
    "pins are not on a track of their layer",
    "pairs of pins of one layer are closer than the minimum spacing",
    "pins are inside a corner keep-out",
    "pins are outside their edge interval",
    "pins are inside an excluded interval",
    "groups are not together",
    "ordered groups are out of order",
    "mirrored pairs are not mirrored",
    "pins are not on a layer of their layer rule",
    "pins are below the minimum area of their layer",
];

/// What one kind of violation is called in a message.
fn what(code: &Code) -> &'static str {
    WHAT[kind(code)]
}

/// The findings of one kind.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Findings {
    /// The code of the kind.
    pub code: Code,
    /// The count.
    pub count: u64,
    /// The first [`LISTED`] findings, each one line of detail.
    pub first: Vec<String>,
}

/// The result of [`check`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Report {
    /// The ports checked.
    pub ports: u64,
    /// The placed pins checked.
    pub pins: u64,
    /// The findings of each kind of [`KINDS`], in that order; a kind without findings has a
    /// count of 0.
    pub kinds: Vec<Findings>,
}

impl Report {
    /// Whether no violation was found.
    #[must_use]
    pub fn clean(&self) -> bool {
        self.kinds.iter().all(|k| k.count == 0)
    }

    /// The count of `code`.
    #[must_use]
    pub fn count(&self, code: &Code) -> u64 {
        self.kinds
            .iter()
            .find(|k| &k.code == code)
            .map_or(0, |k| k.count)
    }

    /// One error per kind with findings, in code order: the count and the first findings.
    #[must_use]
    pub fn errors(&self) -> Vec<Diagnostic> {
        self.kinds
            .iter()
            .filter(|k| k.count > 0)
            .map(|k| {
                Diagnostic::new(
                    k.code.clone(),
                    format!("{} {}: {}", k.count, what(&k.code), k.first.join("; ")),
                )
            })
            .collect()
    }

    /// The note `PIN0034` with the count of each kind with findings, or `None` when clean.
    #[must_use]
    pub fn summary(&self) -> Option<Diagnostic> {
        if self.clean() {
            return None;
        }
        let parts: Vec<String> = self
            .kinds
            .iter()
            .filter(|k| k.count > 0)
            .map(|k| format!("{} {} ({})", k.count, what(&k.code), k.code.as_str()))
            .collect();
        Some(Diagnostic::new(
            codes::CHECK_REPORT,
            format!(
                "I/O pins of {} ports, {} pins: {}",
                self.ports,
                self.pins,
                parts.join(", ")
            ),
        ))
    }
}

/// The findings of one pin.
#[derive(Default)]
struct PinFindings {
    /// The edge, `None` off the edges.
    edge: Option<Edge>,
    /// Whether the layer is in the list of the edge.
    layer_ok: bool,
    lines: Vec<(usize, String)>,
}

/// The index of `code` in [`KINDS`].
fn kind(code: &Code) -> usize {
    KINDS.iter().position(|k| k == code).unwrap_or(0)
}

/// Checks the pins `pins` (placed or fixed, in pin order) of the ports `names` (by port index)
/// against the geometry `geo` and the rules `bound`. A port with several pins is checked by
/// each pin; the groups and pairs read its first pin.
#[must_use]
pub fn check(bound: &Bound, geo: &PinRules, names: &[String], pins: &[PinAt]) -> Report {
    check_except(bound, geo, names, pins, &[])
}

/// [`check`] for a design whose ports in `skip` (by index in `names`, true to skip) have no
/// pin on the boundary by design (a pad port has its terminal on its pad): they are not counted
/// as missing. The caller leaves their pins out of `pins`.
#[must_use]
#[allow(
    clippy::too_many_lines,
    reason = "one pass per check, in the order of the codes"
)]
pub fn check_except(
    bound: &Bound,
    geo: &PinRules,
    names: &[String],
    pins: &[PinAt],
    skip: &[bool],
) -> Report {
    let bnd = bound.boundary;
    let layer = |l: Option<LayerId>| l.map_or("none".to_owned(), |l| geo.layer_name(l).to_owned());
    let port = |i: usize| names.get(i).map_or("?", String::as_str);
    let point = |p: &PinAt| format!("({}, {})", p.at.x, p.at.y);

    // Per pin: edge, layer, track, corner, interval, exclusion and layer rule.
    let per_pin: Vec<PinFindings> = pins
        .par_iter()
        .map(|p| {
            let mut f = PinFindings::default();
            let Some(edge) = edge_of(bnd, p.at) else {
                f.lines.push((
                    kind(&codes::NOT_ON_EDGE),
                    format!(
                        "{} at {} (boundary ({}, {}) to ({}, {}))",
                        port(p.port),
                        point(p),
                        bnd.lo.x,
                        bnd.lo.y,
                        bnd.hi.x,
                        bnd.hi.y
                    ),
                ));
                return f;
            };
            f.edge = Some(edge);
            let pos = along(edge, p.at);
            let patterns: Vec<_> = p
                .layer
                .map(|l| {
                    geo.slots
                        .layers(edge)
                        .iter()
                        .filter(|e| e.layer == l)
                        .collect()
                })
                .unwrap_or_default();
            if patterns.is_empty() {
                f.lines.push((
                    kind(&codes::WRONG_LAYER),
                    format!(
                        "{} on the {} edge on {} (the edge has {})",
                        port(p.port),
                        edge_name(edge),
                        layer(p.layer),
                        geo.layer_names(edge)
                    ),
                ));
            } else {
                f.layer_ok = true;
                let on_track = patterns.iter().any(|e| {
                    let k = pos - e.offset;
                    k >= 0 && k % e.pitch == 0 && k / e.pitch < e.count
                });
                if !on_track {
                    f.lines.push((
                        kind(&codes::OFF_TRACK),
                        format!(
                            "{} at {} on {}: {pos} is not a track (first track {}, pitch {})",
                            port(p.port),
                            point(p),
                            layer(p.layer),
                            patterns[0].offset,
                            patterns[0].pitch
                        ),
                    ));
                }
                if let (Some(s), Some(min)) = (p.shape, patterns[0].min_area)
                    && s.width().saturating_mul(s.height()) < min
                {
                    f.lines.push((
                        kind(&codes::BELOW_AREA),
                        format!(
                            "{} at {} on {}: {} by {} DBU, {} DBU2, below the area of {min} DBU2",
                            port(p.port),
                            point(p),
                            layer(p.layer),
                            s.width(),
                            s.height(),
                            s.width().saturating_mul(s.height())
                        ),
                    ));
                }
                let keep = patterns[0].keepout;
                let (start, end) = if edge.along_x() {
                    (i64::from(bnd.lo.x), i64::from(bnd.hi.x))
                } else {
                    (i64::from(bnd.lo.y), i64::from(bnd.hi.y))
                };
                let near = (pos - start).min(end - pos);
                if near < keep {
                    f.lines.push((
                        kind(&codes::CORNER),
                        format!(
                            "{} at {}: {near} DBU from the corner, keep-out {keep} DBU on {}",
                            port(p.port),
                            point(p),
                            layer(p.layer)
                        ),
                    ));
                }
            }
            let rule = bound.port_rules.get(p.port).copied().unwrap_or_default();
            if let Some(r) = rule.region {
                let iv = bound.regions[r as usize];
                if !iv.contains(edge, pos) {
                    f.lines.push((
                        kind(&codes::OUTSIDE_REGION),
                        format!(
                            "{} at {} on the {} edge, interval rule {} is the {iv}",
                            port(p.port),
                            point(p),
                            edge_name(edge),
                            r + 1
                        ),
                    ));
                }
            }
            if let Some(iv) = bound.excluded_at(edge, pos) {
                f.lines.push((
                    kind(&codes::IN_EXCLUSION),
                    format!("{} at {} in the excluded {iv}", port(p.port), point(p)),
                ));
            }
            if let Some(l) = rule.layers {
                let set = &bound.layer_sets[l as usize];
                if !p.layer.is_some_and(|x| set.contains(&x)) {
                    let allowed: Vec<&str> = set.iter().map(|&x| geo.layer_name(x)).collect();
                    f.lines.push((
                        kind(&codes::LAYER_RULE),
                        format!(
                            "{} on {}, layer rule {} allows {}",
                            port(p.port),
                            layer(p.layer),
                            l + 1,
                            allowed.join(", ")
                        ),
                    ));
                }
            }
            f
        })
        .collect();

    let mut kinds: Vec<(u64, Vec<String>)> = vec![(0, Vec::new()); KINDS.len()];
    let mut add = |k: usize, line: String| {
        let e = &mut kinds[k];
        e.0 += 1;
        if e.1.len() < LISTED {
            e.1.push(line);
        }
    };

    // Ports without a pin, in port order.
    let mut has_pin = vec![false; names.len()];
    for p in pins {
        if let Some(h) = has_pin.get_mut(p.port) {
            *h = true;
        }
    }
    for (i, h) in has_pin.iter().enumerate() {
        if !h && !skip.get(i).copied().unwrap_or(false) {
            add(kind(&codes::MISSING), port(i).to_owned());
        }
    }
    for f in &per_pin {
        for (k, line) in &f.lines {
            add(*k, line.clone());
        }
    }

    // Spacing: per edge and layer, on the sorted positions; pairs in the order of the first
    // pin of the pair.
    let mut by_layer: Vec<(Edge, LayerId, i64, usize)> = pins
        .iter()
        .zip(&per_pin)
        .enumerate()
        .filter_map(|(i, (p, f))| match (f.edge, p.layer, f.layer_ok) {
            (Some(e), Some(l), true) => Some((e, l, along(e, p.at), i)),
            _ => None,
        })
        .collect();
    by_layer.par_sort();
    let mut close: Vec<(usize, String)> = by_layer
        .par_windows(2)
        .filter_map(|w| {
            let ((edge, lay, pos, pin_a), (edge2, lay2, pos2, pin_b)) = (w[0], w[1]);
            let min = geo.min_distance(edge, lay);
            (edge == edge2 && lay == lay2 && pos2 - pos < min).then(|| {
                (
                    pin_a.min(pin_b),
                    format!(
                        "{} and {} on {} on the {} edge, {} DBU apart, minimum {min} DBU",
                        port(pins[pin_a].port),
                        port(pins[pin_b].port),
                        geo.layer_name(lay),
                        edge_name(edge),
                        pos2 - pos
                    ),
                )
            })
        })
        .collect();
    close.sort_by_key(|c| c.0);
    for (_, line) in close {
        add(kind(&codes::SPACING), line);
    }

    // The first pin of each port.
    let mut first: Vec<Option<usize>> = vec![None; names.len()];
    for (i, p) in pins.iter().enumerate() {
        if let Some(f) = first.get_mut(p.port)
            && f.is_none()
        {
            *f = Some(i);
        }
    }
    // The pins of each edge by position, any layer.
    let mut on_edge: Vec<Vec<(i64, usize)>> = vec![Vec::new(); 4];
    for (i, (p, f)) in pins.iter().zip(&per_pin).enumerate() {
        if let Some(e) = f.edge {
            on_edge[e as usize].push((along(e, p.at), i));
        }
    }
    for v in &mut on_edge {
        v.sort_unstable();
    }
    let place = |port: usize| {
        first
            .get(port)
            .copied()
            .flatten()
            .and_then(|i| per_pin[i].edge.map(|e| (e, along(e, pins[i].at))))
    };
    let groups: Vec<(Option<String>, Option<String>)> = bound
        .groups
        .par_iter()
        .map(|g| {
            // The members with a pin on an edge, in list order; the others are `PIN0022` or
            // `PIN0023` already.
            let placed: Vec<(usize, Edge, i64)> = g
                .ports
                .iter()
                .filter_map(|&p| place(p).map(|(e, a)| (p, e, a)))
                .collect();
            let Some(&(_, edge, _)) = placed.first() else {
                return (None, None);
            };
            if placed.iter().any(|m| m.1 != edge) {
                let edges: Vec<String> = placed
                    .iter()
                    .map(|&(p, e, a)| format!("{} on the {} edge at {a}", port(p), edge_name(e)))
                    .collect();
                return (
                    Some(format!(
                        "group {} is on more than one edge: {}",
                        g.name,
                        edges.join(", ")
                    )),
                    None,
                );
            }
            let pos: Vec<i64> = placed.iter().map(|m| m.2).collect();
            let (lo, hi) = (
                pos.iter().copied().min().unwrap_or(0),
                pos.iter().copied().max().unwrap_or(0),
            );
            let list = &on_edge[edge as usize];
            let from = list.partition_point(|x| x.0 <= lo);
            let between = list[from..]
                .iter()
                .take_while(|x| x.0 < hi)
                .find(|x| !g.ports.contains(&pins[x.1].port));
            let apart = between.map(|x| {
                format!(
                    "group {} on the {} edge from {lo} to {hi} has {} at {} between its pins",
                    g.name,
                    edge_name(edge),
                    port(pins[x.1].port),
                    x.0
                )
            });
            let mut order = None;
            if g.ordered {
                let rank = |a: i64| if matches!(edge, Edge::Bottom | Edge::Right) { a } else { -a };
                if let Some(k) = (1..pos.len()).find(|&k| rank(pos[k]) <= rank(pos[k - 1])) {
                    order = Some(format!(
                        "group {} on the {} edge: {} at {} comes before {} at {}, against the list order",
                        g.name,
                        edge_name(edge),
                        port(placed[k].0),
                        pos[k],
                        port(placed[k - 1].0),
                        pos[k - 1]
                    ));
                }
            }
            (apart, order)
        })
        .collect();
    for (apart, order) in groups {
        if let Some(l) = apart {
            add(kind(&codes::GROUP_APART), l);
        }
        if let Some(l) = order {
            add(kind(&codes::GROUP_ORDER), l);
        }
    }

    let mirrors: Vec<Option<String>> = bound
        .mirrors
        .par_iter()
        .map(|&(a, b2)| {
            let (pa, pb) = (place(a), place(b2));
            // A pair with a member without a pin on an edge is `PIN0022` or `PIN0023` already.
            let ok = match (pa, pb) {
                (Some((ea, xa)), Some((eb, xb))) => opposite(ea) == eb && xa == xb,
                _ => true,
            };
            let show = |s: Option<(Edge, i64)>| {
                s.map_or("no pin on an edge".to_owned(), |(e, x)| {
                    format!("the {} edge at {x}", edge_name(e))
                })
            };
            (!ok).then(|| {
                format!(
                    "{} on {} and {} on {}",
                    port(a),
                    show(pa),
                    port(b2),
                    show(pb)
                )
            })
        })
        .collect();
    for l in mirrors.into_iter().flatten() {
        add(kind(&codes::MIRROR), l);
    }

    Report {
        ports: names.len() as u64,
        pins: pins.len() as u64,
        kinds: KINDS
            .iter()
            .zip(kinds)
            .map(|(code, (count, first))| Findings {
                code: code.clone(),
                count,
                first,
            })
            .collect(),
    }
}

#[cfg(test)]
mod tests;
