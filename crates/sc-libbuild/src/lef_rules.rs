//! Maps `craft-lef`'s micron/string routing, `LEF58_*`, antenna and non-default rules into
//! `craft_db::library`'s DBU/`LayerId` rule types.

use craft_core::geom::Dbu;
use craft_core::id::LayerId;
use craft_db::library as db;
use craft_lef as lef;

fn opt<A: Copy, B>(v: Option<A>, f: &mut impl FnMut(A) -> B) -> Option<B> {
    v.map(&mut *f)
}

fn two<A: Copy, B>(v: (A, A), f: &mut impl FnMut(A) -> B) -> (B, B) {
    (f(v.0), f(v.1))
}

fn side(s: lef::EnclosureSide) -> db::EnclosureSide {
    match s {
        lef::EnclosureSide::Above => db::EnclosureSide::Above,
        lef::EnclosureSide::Below => db::EnclosureSide::Below,
    }
}

fn min_step_kind(k: lef::MinStepKind) -> db::MinStepKind {
    match k {
        lef::MinStepKind::InsideCorner => db::MinStepKind::InsideCorner,
        lef::MinStepKind::OutsideCorner => db::MinStepKind::OutsideCorner,
        lef::MinStepKind::Step => db::MinStepKind::Step,
    }
}

fn except_same(e: lef::ExceptSame) -> db::ExceptSame {
    match e {
        lef::ExceptSame::Net => db::ExceptSame::Net,
        lef::ExceptSame::Metal => db::ExceptSame::Metal,
    }
}

fn cut_edge(e: lef::CutEdge) -> db::CutEdge {
    match e {
        lef::CutEdge::Side => db::CutEdge::Side,
        lef::CutEdge::End => db::CutEdge::End,
    }
}

fn cut_class_ref(r: lef::CutClassRef) -> db::CutClassRef {
    db::CutClassRef {
        class: r.class,
        edge: r.edge.map(cut_edge),
    }
}

fn cut_same_kind(k: lef::CutSameKind) -> db::CutSameKind {
    match k {
        lef::CutSameKind::Net => db::CutSameKind::Net,
        lef::CutSameKind::Metal => db::CutSameKind::Metal,
        lef::CutSameKind::Via => db::CutSameKind::Via,
    }
}

fn antenna_ratio(r: &lef::AntennaRatio) -> db::AntennaRatio {
    match r {
        lef::AntennaRatio::Value(v) => db::AntennaRatio::Value(*v),
        lef::AntennaRatio::Pwl(p) => db::AntennaRatio::Pwl(p.clone()),
    }
}

fn antenna_factor(f: &lef::AntennaFactor) -> db::AntennaFactor {
    db::AntennaFactor {
        value: f.value,
        diffuse_only: f.diffuse_only,
    }
}

fn antenna_rules(a: &lef::AntennaRules) -> db::AntennaRules {
    db::AntennaRules {
        oxide: a.oxide,
        area_ratio: a.area_ratio,
        diff_area_ratio: a.diff_area_ratio.as_ref().map(antenna_ratio),
        cum_area_ratio: a.cum_area_ratio,
        cum_diff_area_ratio: a.cum_diff_area_ratio.as_ref().map(antenna_ratio),
        area_factor: a.area_factor.as_ref().map(antenna_factor),
        side_area_ratio: a.side_area_ratio,
        diff_side_area_ratio: a.diff_side_area_ratio.as_ref().map(antenna_ratio),
        cum_side_area_ratio: a.cum_side_area_ratio,
        cum_diff_side_area_ratio: a.cum_diff_side_area_ratio.as_ref().map(antenna_ratio),
        side_area_factor: a.side_area_factor.as_ref().map(antenna_factor),
        cum_routing_plus_cut: a.cum_routing_plus_cut,
        gate_plus_diff: a.gate_plus_diff,
        area_minus_diff: a.area_minus_diff,
        area_diff_reduce_pwl: a.area_diff_reduce_pwl.clone(),
    }
}

/// Maps `craft-lef`'s non-default rule into `craft-db`'s `NonDefaultRule`.
pub(crate) fn non_default(
    src: &lef::NonDefaultRule,
    f: &mut impl FnMut(f64) -> Dbu,
    g: &mut impl FnMut(&String) -> LayerId,
) -> db::NonDefaultRule {
    db::NonDefaultRule {
        name: src.name.clone(),
        hard_spacing: src.hard_spacing,
        layers: src
            .layers
            .iter()
            .map(|l| db::NdrLayer {
                layer: g(&l.layer),
                width: f(l.width),
                spacing: opt(l.spacing, f),
                wire_extension: opt(l.wire_extension, f),
            })
            .collect(),
        use_vias: src.use_vias.clone(),
        use_via_rules: src.use_via_rules.clone(),
        min_cuts: src.min_cuts.iter().map(|(l, n)| (g(l), *n)).collect(),
    }
}

/// Maps `craft-lef`'s pin antenna data into `craft-db`'s `PinAntenna`.
pub(crate) fn pin_antenna(
    src: &lef::PinAntenna,
    g: &mut impl FnMut(&String) -> LayerId,
) -> db::PinAntenna {
    fn areas(l: &[lef::LayerArea], g: &mut impl FnMut(&String) -> LayerId) -> Vec<db::LayerArea> {
        l.iter()
            .map(|a| db::LayerArea {
                layer: a.layer.as_ref().map(&mut *g),
                area_um2: a.area_um2,
            })
            .collect()
    }
    fn ratios(
        l: &[lef::LayerRatio],
        g: &mut impl FnMut(&String) -> LayerId,
    ) -> Vec<db::LayerRatio> {
        l.iter()
            .map(|r| db::LayerRatio {
                layer: g(&r.layer),
                ratio: r.ratio,
            })
            .collect()
    }
    db::PinAntenna {
        diff_area: areas(&src.diff_area, g),
        partial_metal_area: areas(&src.partial_metal_area, g),
        partial_metal_side_area: areas(&src.partial_metal_side_area, g),
        partial_cut_area: areas(&src.partial_cut_area, g),
        models: src
            .models
            .iter()
            .map(|m| db::PinAntennaModel {
                oxide: m.oxide,
                gate_area: areas(&m.gate_area, g),
                max_area_car: ratios(&m.max_area_car, g),
                max_side_area_car: ratios(&m.max_side_area_car, g),
                max_cut_car: ratios(&m.max_cut_car, g),
            })
            .collect(),
    }
}

fn min_step(m: &lef::MinStep, f: &mut impl FnMut(f64) -> Dbu) -> db::MinStep {
    db::MinStep {
        length: f(m.length),
        kind: m.kind.map(min_step_kind),
        length_sum: opt(m.length_sum, f),
        max_edges: m.max_edges,
    }
}

fn enclosure(e: &lef::Enclosure, f: &mut impl FnMut(f64) -> Dbu) -> db::Enclosure {
    db::Enclosure {
        side: e.side.map(side),
        overhang1: f(e.overhang1),
        overhang2: f(e.overhang2),
        width: opt(e.width, f),
        except_extra_cut: opt(e.except_extra_cut, f),
        length: opt(e.length, f),
    }
}

fn cut_class(c: &lef::CutClass, f: &mut impl FnMut(f64) -> Dbu) -> db::CutClass {
    db::CutClass {
        name: c.name.clone(),
        width: f(c.width),
        length: opt(c.length, f),
        cuts: c.cuts,
    }
}

/// Maps `craft-lef`'s layer routing rules into `craft-db`'s `LayerRules`, passing classic LEF lengths
/// through `f`, `LEF58_*` property lengths through `h`, and layer names through `g`.
pub(crate) fn layer_rules(
    src: &lef::LayerRules,
    f: &mut impl FnMut(f64) -> Dbu,
    h: &mut impl FnMut(f64) -> Dbu,
    g: &mut impl FnMut(&String) -> LayerId,
) -> db::LayerRules {
    db::LayerRules {
        grid: opt(src.grid, f),
        min_width: opt(src.min_width, f),
        max_width: opt(src.max_width, f),
        area_um2: src.area_um2,
        area_rules: src.area_rules.iter().map(|r| area_rule(r, h)).collect(),
        eol_enclosures: src
            .eol_enclosures
            .iter()
            .map(|r| eol_enclosure(r, h))
            .collect(),
        thickness_um: src.thickness_um,
        spacing: src
            .spacing
            .iter()
            .map(|s| db::Spacing {
                min: f(s.min),
                rule: spacing_rule(&s.rule, f, g),
            })
            .collect(),
        spacing_tables: src
            .spacing_tables
            .iter()
            .map(|t| spacing_table(t, f))
            .collect(),
        routing_spacing_tables: src
            .routing_spacing_tables
            .iter()
            .map(|t| routing_spacing_table(t, h))
            .collect(),
        min_step: src.min_step.iter().map(|m| min_step(m, f)).collect(),
        min_enclosed_area: src
            .min_enclosed_area
            .iter()
            .map(|m| db::MinEnclosedArea {
                area_um2: m.area_um2,
                width: opt(m.width, f),
            })
            .collect(),
        enclosure: src.enclosure.iter().map(|e| enclosure(e, f)).collect(),
        max_density_pct: src.max_density_pct,
        min_density_pct: src.min_density_pct,
        density_window: src.density_window.map(|w| two(w, f)),
        density_step: opt(src.density_step, f),
        min_size: src
            .min_size
            .iter()
            .map(|m| db::MinSize {
                width: f(m.width),
                length: f(m.length),
            })
            .collect(),
        minimum_cut: src.minimum_cut.iter().map(|m| minimum_cut(m, f)).collect(),
        antenna: src.antenna.iter().map(antenna_rules).collect(),
        lef58_type: src.lef58_type.clone(),
        eol_spacing: src.eol_spacing.iter().map(|r| eol_spacing(r, h)).collect(),
        eol_keepout: src.eol_keepout.iter().map(|r| eol_keepout(r, h)).collect(),
        line_end_gaps: src
            .line_end_gaps
            .iter()
            .map(|r| line_end_gap(r, h))
            .collect(),
        corner_spacing: src
            .corner_spacing
            .iter()
            .map(|r| corner_spacing(r, h))
            .collect(),
        width_tables: src.width_tables.iter().map(|r| width_table(r, h)).collect(),
        pitch: src.pitch.as_ref().map(|p| db::Pitch {
            pitch: h(p.pitch),
            pitch_y: opt(p.pitch_y, h),
            first_last: opt(p.first_last, h),
        }),
        right_way_on_grid_only: src.right_way_on_grid_only.map(|r| db::RightWayOnGridOnly {
            check_mask: r.check_mask,
        }),
        rect_only: src.rect_only.map(|r| db::RectOnly {
            except_non_core_pins: r.except_non_core_pins,
        }),
        wrong_direction_spacing: src.wrong_direction_spacing,
        cut_classes: src.cut_classes.iter().map(|c| cut_class(c, h)).collect(),
        cut_spacing_tables: src
            .cut_spacing_tables
            .iter()
            .map(|t| cut_spacing_table(t, h, g))
            .collect(),
        cut_enclosure: src
            .cut_enclosure
            .iter()
            .map(|e| cut_enclosure(e, h))
            .collect(),
        adjacent_cuts: src
            .adjacent_cuts
            .iter()
            .map(|a| adjacent_cuts(a, h))
            .collect(),
    }
}

fn spacing_rule(
    rule: &lef::SpacingRule,
    f: &mut impl FnMut(f64) -> Dbu,
    g: &mut impl FnMut(&String) -> LayerId,
) -> db::SpacingRule {
    match rule {
        lef::SpacingRule::Plain => db::SpacingRule::Plain,
        lef::SpacingRule::Range { lo, hi, then } => db::SpacingRule::Range {
            lo: f(*lo),
            hi: f(*hi),
            then: match then {
                lef::RangeThen::None => db::RangeThen::None,
                lef::RangeThen::UseLengthThreshold => db::RangeThen::UseLengthThreshold,
                lef::RangeThen::Influence { value, stub } => db::RangeThen::Influence {
                    value: f(*value),
                    stub: stub.map(|s| two(s, f)),
                },
                lef::RangeThen::Range(a, b) => db::RangeThen::Range(f(*a), f(*b)),
            },
        },
        lef::SpacingRule::LengthThreshold { max_length, range } => {
            db::SpacingRule::LengthThreshold {
                max_length: f(*max_length),
                range: range.map(|r| two(r, f)),
            }
        }
        lef::SpacingRule::EndOfLine {
            width,
            within,
            parallel,
        } => db::SpacingRule::EndOfLine {
            width: f(*width),
            within: f(*within),
            parallel: parallel.as_ref().map(|p| db::ParallelEdge {
                space: f(p.space),
                within: f(p.within),
                two_edges: p.two_edges,
            }),
        },
        lef::SpacingRule::SameNet { pg_only } => db::SpacingRule::SameNet { pg_only: *pg_only },
        lef::SpacingRule::NotchLength(v) => db::SpacingRule::NotchLength(f(*v)),
        lef::SpacingRule::EndOfNotch {
            width,
            spacing,
            length,
        } => db::SpacingRule::EndOfNotch {
            width: f(*width),
            spacing: f(*spacing),
            length: f(*length),
        },
        lef::SpacingRule::Cut {
            center_to_center,
            same_net,
            kind,
        } => db::SpacingRule::Cut {
            center_to_center: *center_to_center,
            same_net: *same_net,
            kind: match kind {
                lef::CutSpacing::Plain => db::CutSpacing::Plain,
                lef::CutSpacing::Layer { layer, stack } => db::CutSpacing::Layer {
                    layer: g(layer),
                    stack: *stack,
                },
                lef::CutSpacing::AdjacentCuts {
                    cuts,
                    within,
                    except_same_pg,
                } => db::CutSpacing::AdjacentCuts {
                    cuts: *cuts,
                    within: f(*within),
                    except_same_pg: *except_same_pg,
                },
                lef::CutSpacing::ParallelOverlap => db::CutSpacing::ParallelOverlap,
                lef::CutSpacing::Area(a) => db::CutSpacing::Area(*a),
            },
        },
    }
}

fn spacing_table(t: &lef::SpacingTable, f: &mut impl FnMut(f64) -> Dbu) -> db::SpacingTable {
    match t {
        lef::SpacingTable::ParallelRunLength {
            lengths,
            widths,
            spacing,
        } => db::SpacingTable::ParallelRunLength {
            lengths: lengths.iter().map(|v| f(*v)).collect(),
            widths: widths.iter().map(|v| f(*v)).collect(),
            spacing: spacing.iter().map(|v| f(*v)).collect(),
        },
        lef::SpacingTable::TwoWidths { rows } => db::SpacingTable::TwoWidths {
            rows: rows.iter().map(|r| two_widths_row(r, f)).collect(),
        },
        lef::SpacingTable::Influence { rows } => db::SpacingTable::Influence {
            rows: rows.iter().map(|&(a, b, c)| (f(a), f(b), f(c))).collect(),
        },
        lef::SpacingTable::Orthogonal { rows } => db::SpacingTable::Orthogonal {
            rows: rows.iter().map(|&(a, b)| (f(a), f(b))).collect(),
        },
    }
}

fn two_widths_row(r: &lef::TwoWidthsRow, f: &mut impl FnMut(f64) -> Dbu) -> db::TwoWidthsRow {
    db::TwoWidthsRow {
        width: f(r.width),
        prl: opt(r.prl, f),
        spacing: r.spacing.iter().map(|v| f(*v)).collect(),
    }
}

fn lengths(v: &[f64], f: &mut impl FnMut(f64) -> Dbu) -> Vec<Dbu> {
    v.iter().map(|v| f(*v)).collect()
}

fn routing_spacing_table(
    t: &lef::RoutingSpacingTable,
    f: &mut impl FnMut(f64) -> Dbu,
) -> db::RoutingSpacingTable {
    db::RoutingSpacingTable {
        wrong_direction: t.wrong_direction,
        same_mask: t.same_mask,
        except_eol: opt(t.except_eol, f),
        kind: match &t.kind {
            lef::RoutingTableKind::ParallelRunLength {
                lengths: run,
                widths,
                spacing,
                except_within,
            } => db::RoutingTableKind::ParallelRunLength {
                lengths: lengths(run, f),
                widths: lengths(widths, f),
                spacing: lengths(spacing, f),
                except_within: except_within
                    .iter()
                    .map(|w| w.map(|(a, b)| (f(a), f(b))))
                    .collect(),
            },
            lef::RoutingTableKind::TwoWidths { mask, rows } => db::RoutingTableKind::TwoWidths {
                mask: *mask,
                rows: rows.iter().map(|r| two_widths_row(r, f)).collect(),
            },
            lef::RoutingTableKind::DirectionalSpanLength(s) => {
                db::RoutingTableKind::DirectionalSpanLength(db::SpanLengthTable {
                    exact_span_lengths: s
                        .exact_span_lengths
                        .iter()
                        .map(|e| db::ExactSpanLength {
                            from: f(e.from),
                            to: f(e.to),
                            prl: opt(e.prl, f),
                            spacing: lengths(&e.spacing, f),
                        })
                        .collect(),
                    prl: lengths(&s.prl, f),
                    rows: s.rows.iter().map(|r| span_length_row(r, f)).collect(),
                })
            }
        },
    }
}

fn span_length_row(r: &lef::SpanLengthRow, f: &mut impl FnMut(f64) -> Dbu) -> db::SpanLengthRow {
    db::SpanLengthRow {
        span_length: f(r.span_length),
        allowance: r.allowance.map(|a| match a {
            lef::SpanAllowance::Exact(v) => db::SpanAllowance::Exact(f(v)),
            lef::SpanAllowance::ToMinSpan(v) => db::SpanAllowance::ToMinSpan(f(v)),
        }),
        exact_self: opt(r.exact_self, f),
        eol: r.eol.map(|e| match e {
            lef::SpanRowEol::NoExceptEol => db::SpanRowEol::NoExceptEol,
            lef::SpanRowEol::Spacing(v) => db::SpanRowEol::Spacing(f(v)),
        }),
        spacing: lengths(&r.spacing, f),
    }
}

fn minimum_cut(m: &lef::MinimumCut, f: &mut impl FnMut(f64) -> Dbu) -> db::MinimumCut {
    db::MinimumCut {
        cuts: m.cuts,
        width: f(m.width),
        within: opt(m.within, f),
        from: m.from.map(side),
        length: m.length.map(|(a, b)| (f(a), f(b))),
    }
}

fn eol_spacing(r: &lef::EolSpacing, f: &mut impl FnMut(f64) -> Dbu) -> db::EolSpacing {
    db::EolSpacing {
        space: f(r.space),
        eol_width: f(r.eol_width),
        exact_width: r.exact_width,
        wrong_dir_space: opt(r.wrong_dir_space, f),
        opposite_width: opt(r.opposite_width, f),
        within: f(r.within),
        wrong_dir_within: opt(r.wrong_dir_within, f),
        same_mask: r.same_mask,
        end_prl: r.end_prl.map(|(a, b)| (f(a), f(b))),
        end_to_end: r.end_to_end.as_ref().map(|e| db::EolEndToEnd {
            space: f(e.space),
            cut_space: e.cut_space.map(|(a, b)| (f(a), f(b))),
            extension: e.extension.map(|(a, b)| (f(a), opt(b, f))),
            other_end_width: opt(e.other_end_width, f),
        }),
        length: r.length.as_ref().map(|l| match *l {
            lef::EolLength::Max(v) => db::EolLength::Max(f(v)),
            lef::EolLength::Min { length, two_sides } => db::EolLength::Min {
                length: f(length),
                two_sides,
            },
        }),
        parallel_edge: r.parallel_edge.as_ref().map(|p| db::EolParallelEdge {
            subtract_eol_width: p.subtract_eol_width,
            space: f(p.space),
            within: f(p.within),
            prl: opt(p.prl, f),
            min_length: opt(p.min_length, f),
            two_edges: p.two_edges,
            same_metal: p.same_metal,
            non_eol_corner_only: p.non_eol_corner_only,
            parallel_same_mask: p.parallel_same_mask,
        }),
        enclose_cut: r.enclose_cut.as_ref().map(|e| db::EolEncloseCut {
            side: e.side.map(side),
            within: f(e.within),
            cut_spacing: f(e.cut_spacing),
            all_cuts: e.all_cuts,
        }),
    }
}

fn eol_keepout(r: &lef::EolKeepOut, f: &mut impl FnMut(f64) -> Dbu) -> db::EolKeepOut {
    db::EolKeepOut {
        eol_width: f(r.eol_width),
        backward: f(r.backward),
        side: f(r.side),
        forward: f(r.forward),
        except_within: r.except_within.map(|(a, b)| (f(a), f(b))),
        corner_only: r.corner_only,
        mask: r.mask.map(keepout_mask),
        clauses: keepout_clauses(&r.clauses, f),
    }
}

fn keepout_clauses(c: &lef::KeepOutClauses, f: &mut impl FnMut(f64) -> Dbu) -> db::KeepOutClauses {
    let mut three = |v: (f64, f64, f64)| (f(v.0), f(v.1), f(v.2));
    let except_same_side = c.except_same_side.map(&mut three);
    let except_no_opposite_side = c.except_no_opposite_side.map(&mut three);
    db::KeepOutClauses {
        lower_width: opt(c.lower_width, f),
        way: c.way.map(|w| match w {
            lef::KeepOutWay::RightWayOnly => db::KeepOutWay::RightWayOnly,
            lef::KeepOutWay::WrongWayOnly => db::KeepOutWay::WrongWayOnly,
        }),
        except_from: c.except_from.map(|e| match e {
            lef::KeepOutEdge::Front => db::KeepOutEdge::Front,
            lef::KeepOutEdge::Back => db::KeepOutEdge::Back,
        }),
        exact_aligned: opt(c.exact_aligned, f),
        other_eol: c.other_eol.as_ref().map(|o| db::KeepOutOtherEol {
            widths: o.widths.map(|(a, b)| (f(a), f(b))),
        }),
        except_same_side,
        except_no_opposite_side,
        line_end: c.line_end.map(|e| match e {
            lef::KeepOutLineEnd::Spacing(s) => db::KeepOutLineEnd::Spacing(f(s)),
            lef::KeepOutLineEnd::Gap => db::KeepOutLineEnd::Gap,
        }),
        within_cut: c.within_cut.map(|x| db::KeepOutCut {
            within: f(x.within),
            side: x.side.map(side),
        }),
        except_eol_spacing: opt(c.except_eol_spacing, f),
        except_same_metal: c.except_same_metal,
    }
}

fn line_end_gap(r: &lef::LineEndGap, f: &mut impl FnMut(f64) -> Dbu) -> db::LineEndGap {
    db::LineEndGap {
        gap: f(r.gap),
        width: f(r.width),
        mask: r.mask,
    }
}

fn keepout_mask(m: lef::KeepOutMask) -> db::KeepOutMask {
    match m {
        lef::KeepOutMask::Number {
            mask,
            two_sides,
            same_mask,
        } => db::KeepOutMask::Number {
            mask,
            two_sides,
            same_mask,
        },
        lef::KeepOutMask::Different => db::KeepOutMask::Different,
        lef::KeepOutMask::Same => db::KeepOutMask::Same,
    }
}

fn area_rule(r: &lef::AreaRule, f: &mut impl FnMut(f64) -> Dbu) -> db::AreaRule {
    db::AreaRule {
        area_um2: r.area_um2,
        mask: r.mask,
        except_min_width: opt(r.except_min_width, f),
        except_edge_length: r.except_edge_length.map(|e| db::AreaEdgeLength {
            min: opt(e.min, f),
            max: f(e.max),
        }),
        except_min_size: r
            .except_min_size
            .iter()
            .map(|m| db::MinSize {
                width: f(m.width),
                length: f(m.length),
            })
            .collect(),
        except_step: r.except_step.map(|s| two(s, f)),
        rect_width: opt(r.rect_width, f),
        except_rectangle: r.except_rectangle,
    }
}

fn eol_enclosure(r: &lef::EolEnclosure, f: &mut impl FnMut(f64) -> Dbu) -> db::EolEnclosure {
    db::EolEnclosure {
        eol_width: f(r.eol_width),
        mask: r.mask,
        cut_within: opt(r.cut_within, f),
        except_no_cut: r.except_no_cut.map(|s| two(s, f)),
        cut_class: r.cut_class.clone(),
        side: r.side.map(side),
        need: match &r.need {
            lef::EolEnclosureNeed::ExceptSpacing { enclosure, spacing } => {
                db::EolEnclosureNeed::ExceptSpacing {
                    enclosure: f(*enclosure),
                    spacing: f(*spacing),
                }
            }
            lef::EolEnclosureNeed::Spacings(v) => {
                db::EolEnclosureNeed::Spacings(v.iter().map(|&p| two(p, f)).collect())
            }
        },
    }
}

fn corner_spacing(r: &lef::CornerSpacing, f: &mut impl FnMut(f64) -> Dbu) -> db::CornerSpacing {
    db::CornerSpacing {
        corner: match &r.corner {
            lef::CornerKind::Convex {
                same_mask,
                only,
                except_eol,
            } => db::CornerKind::Convex {
                same_mask: *same_mask,
                only: only.as_ref().map(|o| match *o {
                    lef::ConvexOnly::CornerOnly(v) => db::ConvexOnly::CornerOnly(f(v)),
                    lef::ConvexOnly::CornerToCorner => db::ConvexOnly::CornerToCorner,
                }),
                except_eol: except_eol.as_ref().map(|e| db::ExceptEol {
                    eol_width: f(e.eol_width),
                    jog_length: opt(e.jog_length, f),
                    edge_length: opt(e.edge_length, f),
                    include_l_shape: e.include_l_shape,
                }),
            },
            lef::CornerKind::Concave {
                min_length,
                except_notch,
            } => db::CornerKind::Concave {
                min_length: opt(*min_length, f),
                except_notch: except_notch.map(|n| opt(n, f)),
            },
        },
        except_same: r.except_same.map(except_same),
        rows: r
            .rows
            .iter()
            .map(|row| db::CornerSpacingRow {
                width: f(row.width),
                spacing: f(row.spacing),
                spacing2: opt(row.spacing2, f),
            })
            .collect(),
    }
}

fn width_table(r: &lef::WidthTable, f: &mut impl FnMut(f64) -> Dbu) -> db::WidthTable {
    db::WidthTable {
        widths: r.widths.iter().map(|v| f(*v)).collect(),
        wrong_direction: r.wrong_direction,
        orthogonal: r.orthogonal,
    }
}

fn cut_spacing_table(
    t: &lef::CutSpacingTable,
    f: &mut impl FnMut(f64) -> Dbu,
    g: &mut impl FnMut(&String) -> LayerId,
) -> db::CutSpacingTable {
    db::CutSpacingTable {
        default: opt(t.default, f),
        same: t.same.map(cut_same_kind),
        same_mask: t.same_mask,
        layer: t.layer.as_ref().map(|l| db::CutTableLayer {
            layer: g(&l.layer),
            no_stack: l.no_stack,
            non_zero_enclosure: l.non_zero_enclosure,
            except_enclosure: l.except_enclosure.map(|x| db::CutExceptEnclosure {
                enclosure: f(x.enclosure),
                side: x.side.map(side),
            }),
        }),
        center_to_center: t
            .center_to_center
            .iter()
            .map(|&(a, b)| (cut_class_ref(a), cut_class_ref(b)))
            .collect(),
        center_and_edge: t.center_and_edge.as_ref().map(|(noprl, pairs)| {
            (
                *noprl,
                pairs
                    .iter()
                    .map(|&(a, b)| (cut_class_ref(a), cut_class_ref(b)))
                    .collect(),
            )
        }),
        prl: t.prl.as_ref().map(|p| db::CutTablePrl {
            prl: f(p.prl),
            horizontal: p.horizontal,
            max_xy: p.max_xy,
            pairs: p
                .pairs
                .iter()
                .map(|&(a, b, v)| (cut_class_ref(a), cut_class_ref(b), f(v)))
                .collect(),
        }),
        cols: t.cols.iter().copied().map(cut_class_ref).collect(),
        rows: t.rows.iter().copied().map(cut_class_ref).collect(),
        entries: t
            .entries
            .iter()
            .map(|e| db::CutTableEntry {
                spacing1: opt(e.spacing1, f),
                spacing2: opt(e.spacing2, f),
            })
            .collect(),
    }
}

fn adjacent_cuts(a: &lef::AdjacentCuts, f: &mut impl FnMut(f64) -> Dbu) -> db::AdjacentCuts {
    db::AdjacentCuts {
        spacing: f(a.spacing),
        center_to_center: a.center_to_center,
        cuts: a.cuts,
        within: f(a.within),
        except_same_pg: a.except_same_pg,
        enclosure: a.enclosure.map(|e| db::AdjacentEnclosure {
            side: e.side.map(side),
            enclosure: f(e.enclosure),
            any_cut: e.any_cut,
            except_same_metal: e.except_same_metal,
            mask: e.mask,
            width: e.width.map(&mut *f),
        }),
        cut_class: a.cut_class,
        to_all: a.to_all,
        prl: a.prl.map(|p| db::AdjacentPrl {
            prl: f(p.prl),
            horizontal: p.horizontal,
        }),
    }
}

fn cut_enclosure(e: &lef::CutEnclosure, f: &mut impl FnMut(f64) -> Dbu) -> db::CutEnclosure {
    db::CutEnclosure {
        cut_class: e.cut_class,
        side: e.side.map(side),
        kind: match e.kind {
            lef::CutEnclosureKind::Plain {
                overhang1,
                overhang2,
            } => db::CutEnclosureKind::Plain {
                overhang1: f(overhang1),
                overhang2: f(overhang2),
            },
            lef::CutEnclosureKind::EndSide { end, side } => db::CutEnclosureKind::EndSide {
                end: f(end),
                side: f(side),
            },
            lef::CutEnclosureKind::Eol {
                eol_width,
                min_length,
                eol_only,
                short_edge_on_eol,
                overhang1,
                overhang2,
            } => db::CutEnclosureKind::Eol {
                eol_width: f(eol_width),
                min_length: opt(min_length, f),
                eol_only,
                short_edge_on_eol,
                overhang1: f(overhang1),
                overhang2: f(overhang2),
            },
        },
        width: e.width.as_ref().map(|w| db::CutEnclosureWidth {
            width: f(w.width),
            except_extra_cut: opt(w.except_extra_cut, f),
            prl: w.prl,
        }),
    }
}
