//! The Clock Tree panel and the parts of the other panels that show a clock tree node: the
//! properties, the layer rows and the selection text of the status bar.
//!
//! The panel is the header, the clock trees and the selected subtree on the left, and the timing
//! diagram (`diagram`) with the histogram of the sink arrivals on the right. It draws `ClockTree`
//! and asks nothing itself: `ClockTree::tick` says what to ask.

use egui::{Align2, FontId, Pos2, RichText, Sense, Ui, Vec2};

use crate::kit::{self, axis, mono, tokens};
use crate::model::Connected;

use super::diagram;
use super::layout;
use super::wire::{Edge, Side, TreeRep};
use super::{ClockTree, Mode};

/// The width of the left column.
pub const LEFT_WIDTH: f32 = 250.0;

/// The edge of the header control index.
fn edge_of(i: usize) -> Edge {
    if i == 1 { Edge::Fall } else { Edge::Rise }
}

/// What the header says of the clocks of a tree: propagated, ideal or mixed, from the data.
#[must_use]
pub fn clocks_info(t: &TreeRep) -> String {
    let with_sinks: Vec<_> = t.latency.iter().filter(|l| l.sinks > 0).collect();
    if with_sinks.is_empty() {
        return "no register sinks".to_owned();
    }
    let prop = with_sinks.iter().filter(|l| l.propagated).count();
    if prop == with_sinks.len() {
        "propagated clocks".to_owned()
    } else if prop == 0 {
        match &t.reason {
            Some(r) => format!("ideal clocks ({})", r.code),
            None => "ideal clocks".to_owned(),
        }
    } else {
        let ideal: Vec<&str> = with_sinks
            .iter()
            .filter(|l| !l.propagated)
            .map(|l| l.clock.as_str())
            .collect();
        format!("mixed clocks: {} ideal", ideal.join(", "))
    }
}

/// The period of a clock in ns, from the timing summary: `25.000 ns`.
#[must_use]
pub fn period_text(c: &Connected, clock: &str) -> Option<String> {
    let p = c
        .timing
        .summary
        .as_ref()?
        .clocks
        .iter()
        .find(|r| r.name == clock)?
        .period?;
    Some(format!("{} ns", axis::ns(p)))
}

/// The rows of the card of the selected tree: `(name, value)`.
#[must_use]
pub fn card_rows(t: &TreeRep, edge: Edge) -> Vec<(&'static str, String)> {
    let h = t.histogram.as_ref();
    let skew = |side: Side| -> String {
        h.and_then(|h| match side {
            Side::Early => h.skew.early.get(edge),
            Side::Late => h.skew.late.get(edge),
        })
        .map_or_else(|| "-".to_owned(), axis::ns)
    };
    let latency = h
        .and_then(|h| {
            let (a, b) = h.ends(Side::Late, edge);
            Some(format!(
                "{} \u{2013} {}",
                axis::ns(a?.arrival),
                axis::ns(b?.arrival)
            ))
        })
        .unwrap_or_else(|| "-".to_owned());
    vec![
        ("Root pin", t.root.clone()),
        ("Sinks", axis::group(t.sinks)),
        ("Levels", t.levels.to_string()),
        (
            "Buffers · inverters",
            format!("{} · {}", axis::group(t.buffers), axis::group(t.inverters)),
        ),
        ("Clock gates", axis::group(t.gates)),
        (
            "Target skew",
            // A target of zero (or none) is none set: the data says so, no number is made up.
            t.target_skew_ps
                .filter(|v| *v > 0.0)
                .map_or_else(|| "none".to_owned(), axis::ns),
        ),
        ("Skew early", skew(Side::Early)),
        ("Skew late", skew(Side::Late)),
        ("Latency late", latency),
    ]
}

/// The skew of a tree for the row of a tree that is not selected: the late spread of its first
/// clock, in ns.
#[must_use]
pub fn row_skew(t: &TreeRep, edge: Edge) -> Option<String> {
    let g = t.latency.first()?;
    let g = match edge {
        Edge::Rise => g.rise.as_ref()?,
        Edge::Fall => g.fall.as_ref()?,
    };
    Some(axis::ns(g.skew))
}

/// The header chip of the clock tree: the state of the timer that the numbers come from.
fn state(c: &Connected) -> kit::analysis::AnalysisState {
    c.timing.analysis(c.clock)
}

/// The state of the CTS chip of the status bar.
#[must_use]
pub fn status(c: &Connected) -> kit::analysis::AnalysisState {
    state(c)
}

/// The rows of a key and value table (`kit::table::key_values`): the cards, the gate card and the
/// properties of a node are all this one table.
#[derive(Default)]
struct Rows(Vec<(String, String)>);

impl Rows {
    fn add(&mut self, k: &str, v: &str) {
        self.0.push((k.to_owned(), v.to_owned()));
    }

    fn show(&self, ui: &mut Ui, id: &str) {
        let rows: Vec<(&str, &str)> = self
            .0
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        let _ = kit::table::key_values(ui, id, &rows, None);
    }
}

fn clock_icon(ui: &mut Ui) {
    let tok = tokens(ui.ctx());
    let (r, _) = ui.allocate_exact_size(Vec2::splat(13.0), Sense::hover());
    let p = ui.painter();
    p.circle_stroke(r.center(), 5.5, egui::Stroke::new(1.2, tok.icon));
    p.line_segment(
        [r.center(), r.center() + Vec2::new(0.0, -3.5)],
        egui::Stroke::new(1.2, tok.icon),
    );
    p.line_segment(
        [r.center(), r.center() + Vec2::new(2.5, 1.5)],
        egui::Stroke::new(1.2, tok.icon),
    );
}

/// The cards of the clock trees: the selected one with its figures, the others as one row with
/// their skew. Returns the tree to select, if a row was clicked.
fn tree_cards(ui: &mut Ui, c: &Connected) -> Option<u32> {
    let tok = tokens(ui.ctx());
    let ct = &c.ctree;
    let trees = ct.trees.as_ref()?;
    let mut picked = None;
    for t in trees {
        let name = t.clocks.first().cloned().unwrap_or_else(|| t.root.clone());
        let period = t.clocks.first().and_then(|n| period_text(c, n));
        let on = t.tree == ct.tree;
        // The selected clock has an outline, and no fill: the rows of its table carry the shading.
        let frame = egui::Frame::NONE
            .inner_margin(egui::Margin::symmetric(10, 6))
            .stroke(if on {
                egui::Stroke::new(1.0, tok.text_dim.gamma_multiply(0.7))
            } else {
                egui::Stroke::NONE
            });
        let resp = frame
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    clock_icon(ui);
                    ui.label(RichText::new(&name).size(12.5).color(tok.text_strong));
                    // Two clocks of one name are told apart by their source.
                    if trees
                        .iter()
                        .filter(|o| {
                            o.clocks.first().unwrap_or(&o.root)
                                == t.clocks.first().unwrap_or(&t.root)
                        })
                        .count()
                        > 1
                    {
                        ui.label(
                            RichText::new(diagram::trim_path(&t.root, 2))
                                .font(mono(11.0))
                                .color(tok.text_dim),
                        );
                    }
                    if let Some(p) = &period {
                        ui.label(RichText::new(p).font(mono(11.0)).color(tok.text_dim));
                    }
                    if !on && let Some(s) = row_skew(t, ct.edge) {
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.label(RichText::new(s).font(mono(11.0)).color(tok.text));
                            ui.label(RichText::new("skew").size(11.0).color(tok.text_dim));
                        });
                    }
                });
                if on {
                    let shown = ct.detail.as_ref().filter(|d| d.tree == t.tree).unwrap_or(t);
                    let mut rows = Rows::default();
                    for (k, v) in card_rows(shown, ct.edge) {
                        rows.add(k, &v);
                    }
                    rows.show(ui, &format!("ct-card-{}", t.tree));
                }
            })
            .response
            .interact(Sense::click());
        if resp.clicked() && !on {
            picked = Some(t.tree);
        }
    }
    picked
}

/// The rows of the hierarchy: the chain from the root to the selected node, then the nodes
/// directly below it (or below the root without a selection): `(node, depth)`.
#[must_use]
pub fn hierarchy_rows(ct: &ClockTree) -> Vec<(u32, usize)> {
    let Some(cut) = &ct.cut else {
        return Vec::new();
    };
    let at = ct.sel.unwrap_or(0);
    let chain = layout::path(cut, at);
    let mut rows: Vec<(u32, usize)> = chain.iter().enumerate().map(|(d, n)| (*n, d)).collect();
    let depth = chain.len();
    rows.extend(
        cut.nodes
            .iter()
            .filter(|n| n.parent == Some(at))
            .map(|n| (n.node, depth)),
    );
    rows
}

fn hierarchy(ui: &mut Ui, ct: &mut ClockTree) {
    let tok = tokens(ui.ctx());
    ui.add_space(6.0);
    ui.label(
        RichText::new("Selected subtree")
            .size(11.0)
            .color(tok.text_dim),
    );
    let rows = hierarchy_rows(ct);
    if ct.cut.as_ref().is_some_and(|c| c.over_budget) {
        ui.label(
            RichText::new(format!(
                "The nodes you opened are more than the budget ({}): all are shown, nothing else opens by itself.",
                super::wire::BUDGET
            ))
            .size(10.5)
            .color(tok.text_dim),
        );
    }
    // The rows are the table of every panel: the chevron opens or closes a node (the one state
    // the diagram uses), a click elsewhere selects it.
    let nodes: Vec<(super::wire::CutNode, usize)> = rows
        .into_iter()
        .filter_map(|(n, depth)| {
            ct.cut
                .as_ref()
                .and_then(|c| c.nodes.iter().find(|x| x.node == n))
                .cloned()
                .map(|x| (x, depth))
        })
        .collect();
    let on = |n: u32| ct.sel == Some(n) || (ct.sel.is_none() && n == 0);
    let selected = nodes.iter().position(|(n, _)| on(n.node));
    let cols = [
        kit::table::Col::new("", kit::table::Width::Rest),
        kit::table::Col::new("", kit::table::Width::Fixed(52.0)).right(),
    ];
    let mut toggle = None;
    let out = kit::table::table_with(
        ui,
        "ct-subtree-rows",
        &cols,
        nodes.len(),
        selected,
        kit::table::DENSE_ROW_HEIGHT,
        kit::table::Opts {
            fit_rows: None,
            band: None,
            natural: true,
            headerless: true,
            passive: false,
        },
        |i, c, ui| {
            let (node, depth) = &nodes[i];
            if c == 1 {
                // The second column is the sinks below the node, for every row: the rows are
                // two columns, never one with an empty block beside it.
                ui.label(
                    RichText::new(axis::group(node.agg.sinks))
                        .font(mono(10.5))
                        .color(tok.text_dim),
                );
                return;
            }
            ui.add_space(f32::from(u8::try_from(*depth).unwrap_or(u8::MAX)) * 10.0);
            // A node with nodes below it has a chevron; a leaf driver a blank of its width.
            if node.state == "open" || node.state == "collapsed" {
                let (r, resp) = ui.allocate_exact_size(Vec2::splat(12.0), Sense::click());
                let pts = kit::controls::disclosure_points(r.center(), node.state == "open");
                ui.painter().add(egui::Shape::convex_polygon(
                    pts.to_vec(),
                    tok.icon,
                    egui::Stroke::NONE,
                ));
                if resp.clicked() {
                    toggle = Some(node.node);
                }
            } else {
                ui.add_space(12.0);
            }
            ui.add(
                egui::Label::new(
                    RichText::new(diagram::short_name(node))
                        .font(mono(11.5))
                        .color(if selected == Some(i) {
                            tok.text_strong
                        } else {
                            tok.text
                        }),
                )
                .truncate(),
            );
        },
    );
    if let Some(n) = toggle {
        ct.toggle(n);
    } else if let Some(i) = out.clicked {
        ct.select(Some(nodes[i].0.node));
    }
}

fn gate_card(ui: &mut Ui, ct: &ClockTree) {
    // The gate under the pointer in the diagram, else the selected one.
    let Some(n) = ct.gate_shown() else {
        return;
    };
    let tok = tokens(ui.ctx());
    ui.add_space(8.0);
    egui::Frame::NONE
        .inner_margin(egui::Margin::symmetric(10, 4))
        .show(ui, |ui| {
            ui.label(RichText::new("Clock gate").size(11.0).color(tok.text_dim));
            let mut rows = Rows::default();
            rows.add("Cell", n.cell.as_deref().unwrap_or("-"));
            rows.add("Name", n.instance().unwrap_or("-"));
            rows.add("Input pin", n.pin.as_deref().unwrap_or("-"));
            rows.add("Output pin", n.out_pin.as_deref().unwrap_or("-"));
            match ct.enables.get(&n.node) {
                Some(Some(e)) => {
                    rows.add("Enable net", e.net.as_deref().unwrap_or("not connected"));
                    if let Some(t) = &e.test_net {
                        rows.add("Test enable net", t);
                    }
                }
                Some(None) => rows.add("Enable net", "not a clock gate"),
                None => rows.add("Enable net", "..."),
            }
            let t = n.arrival.as_ref().and_then(|a| a.get(Side::Late, ct.edge));
            rows.add(
                "Arrival",
                &t.map_or_else(|| "-".to_owned(), |t| format!("{} ns", axis::ns(t))),
            );
            rows.add("Sinks", &axis::group(n.agg.sinks));
            rows.show(ui, "ct-gate");
        });
}

fn left_column(ui: &mut Ui, c: &mut Connected) {
    let picked = egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            let p = tree_cards(ui, c);
            hierarchy(ui, &mut c.ctree);
            gate_card(ui, &c.ctree);
            p
        })
        .inner;
    if let Some(k) = picked {
        c.ctree.select_tree(k);
    }
}

fn header(ui: &mut Ui, c: &mut Connected) {
    let st = state(c);
    let info: Vec<String> = c
        .ctree
        .detail
        .as_ref()
        .map(clocks_info)
        .into_iter()
        .collect();
    let mut mode = c.ctree.mode.index();
    let mut edge = usize::from(c.ctree.edge == Edge::Fall);
    let corner = c
        .timing
        .summary
        .as_ref()
        .map(|s| s.corner.clone())
        .filter(|n| !n.is_empty());
    let (mut fit, mut rerun) = (false, false);
    // A ready timer is the answer of its content id: Rerun is for a failed or cancelled one.
    let running = matches!(
        st,
        kit::analysis::AnalysisState::Running(_) | kit::analysis::AnalysisState::Ready { .. }
    );
    kit::chip::panel_header(ui, "Clock Tree", Some(&st), &info, |ui| {
        // Laid out right to left: Rerun is last, Fit before it, then the corner, as in the design.
        if kit::controls::ghost_button(ui, "rotate-cw", "Rerun", !running).clicked() {
            rerun = true;
        }
        if kit::controls::ghost_button(ui, "maximize-2", "Fit", true).clicked() {
            fit = true;
        }
        if let Some(name) = &corner {
            let view = kit::analysis::ChipView {
                kind: kit::analysis::ChipKind::Na,
                text: name.clone(),
                fraction: None,
            };
            kit::chip::chip(
                ui,
                None,
                &view,
                Some("The corner of the library set of the timer"),
            );
            ui.label(
                RichText::new("Corner")
                    .color(tokens(ui.ctx()).text_dim)
                    .size(11.5),
            );
        }
        kit::controls::segmented(ui, &["Rise", "Fall"], &mut edge);
        kit::controls::segmented(ui, &["Early", "Late", "Both"], &mut mode);
    });
    c.ctree.mode = Mode::of_index(mode);
    c.ctree.edge = edge_of(edge);
    if fit {
        c.ctree.camera.fit = true;
    }
    if rerun && let Some(a) = c.timing.rerun() {
        c.send_timing(a);
    }
}

/// The Clock Tree panel.
pub fn panel(ui: &mut Ui, c: &mut Connected) {
    c.ctree.touch(c.clock);
    c.timing.touch(c.clock);
    header(ui, c);
    let tok = tokens(ui.ctx());
    let ready = c.timing.state.as_ref().is_some_and(|s| s.state == "ready");
    let avail = ui.available_rect_before_wrap();
    if !ready || c.ctree.trees.is_none() {
        let msg = if ready {
            c.ctree
                .error
                .clone()
                .unwrap_or_else(|| "Loading the clock trees...".to_owned())
        } else {
            "The clock trees are read from the timer: it is not ready.".to_owned()
        };
        ui.painter().text(
            avail.center(),
            Align2::CENTER_CENTER,
            msg,
            FontId::proportional(12.5),
            tok.text_dim,
        );
        ui.allocate_rect(avail, Sense::hover());
        return;
    }
    if c.ctree.trees.as_ref().is_some_and(Vec::is_empty) {
        ui.painter().text(
            avail.center(),
            Align2::CENTER_CENTER,
            "The design has no clock tree record (cts.adopt or cts.build makes one).",
            FontId::proportional(12.5),
            tok.text_dim,
        );
        ui.allocate_rect(avail, Sense::hover());
        return;
    }
    let left = egui::Rect::from_min_size(avail.min, Vec2::new(LEFT_WIDTH, avail.height()));
    let mid = egui::Rect::from_min_max(Pos2::new(left.right() + 1.0, avail.top()), avail.max);
    ui.painter().rect_filled(left, 0.0, tok.panel);
    ui.painter().vline(
        left.right(),
        avail.y_range(),
        egui::Stroke::new(1.0, tok.divider),
    );
    ui.scope_builder(egui::UiBuilder::new().max_rect(left), |ui| {
        left_column(ui, c);
    });
    let style = crate::view_style::overlay_style(ui.ctx());
    let out = ui
        .scope_builder(egui::UiBuilder::new().max_rect(mid), |ui| {
            diagram::show(ui, &mut c.ctree, &style)
        })
        .inner;
    if out.clicked {
        c.ctree.select(out.picked);
    }
    if let Some(n) = out.toggle {
        c.ctree.toggle(n);
    }
    ui.allocate_rect(avail, Sense::hover());
}

/// The text of the selection in the status bar: `Subtree · 2 914 sinks`. The caller asks only
/// when the node is the last thing selected.
#[must_use]
pub fn selection_text(ct: &ClockTree) -> Option<String> {
    if ct.selected_at == 0 {
        return None;
    }
    let n = ct.selected()?;
    Some(format!("Subtree · {} sinks", axis::group(n.agg.sinks)))
}

/// The properties of the selected clock tree node, drawn at the top of the Properties panel.
/// False when no node is selected (the panel then shows its object).
#[allow(
    clippy::too_many_lines,
    clippy::cast_precision_loss,
    reason = "one list of rows in order, and a length in DBU for display"
)]
pub fn properties(ui: &mut Ui, c: &mut Connected) -> bool {
    let Some(n) = c.ctree.selected().cloned() else {
        return false;
    };
    let tok = tokens(ui.ctx());
    let edge = c.ctree.edge;
    let total = c.ctree.detail.as_ref().map_or(0, |d| d.levels);
    let kind = match n.role.as_str() {
        "gate" => "Clock gate",
        "inverter" => "Clock inverter",
        "root" => "Clock root",
        _ => "Clock buffer",
    };
    ui.horizontal(|ui| {
        ui.label(RichText::new(kind).strong().color(tok.text_strong));
        ui.label(
            RichText::new(format!("level {} of {total}", n.level))
                .font(mono(11.0))
                .color(tok.text_dim),
        );
    });
    let dbu = f64::from(c.core.meta().dbu_per_micron.unwrap_or(1).max(1));
    let um = |v: i32| {
        let t = format!("{:.2}", f64::from(v) / dbu);
        let (int, frac) = t.split_once('.').unwrap_or((&t, ""));
        let (neg, digits) = int.strip_prefix('-').map_or((false, int), |d| (true, d));
        let grouped = axis::group(digits.parse::<u64>().unwrap_or(0));
        format!("{}{grouped}.{frac}", if neg { "-" } else { "" })
    };
    let arrival = |side: Side| {
        n.arrival
            .as_ref()
            .and_then(|a| a.get(side, edge))
            .map(axis::ns)
    };
    let mut rows = Rows::default();
    rows.add(
        "Name",
        n.instance()
            .unwrap_or_else(|| n.pin.as_deref().unwrap_or("-")),
    );
    if let Some(out) = &n.out_pin {
        // A clock gate is one node with two pins.
        rows.add("Input pin", n.pin.as_deref().unwrap_or("-"));
        rows.add("Output pin", out);
    }
    rows.add("Master", n.cell.as_deref().unwrap_or("-"));
    rows.add(
        "Location · µm",
        &format!("{}, {}", um(n.at[0]), um(n.at[1])),
    );
    rows.add(
        "Arrival",
        &format!(
            "late {} · early {} ns",
            arrival(Side::Late).unwrap_or_else(|| "-".into()),
            arrival(Side::Early).unwrap_or_else(|| "-".into())
        ),
    );
    rows.add(
        "Input slew",
        &n.slew
            .as_ref()
            .and_then(|s| s.get(Side::Late, edge))
            .map_or_else(|| "-".into(), |s| format!("{} ns", axis::ns(s))),
    );
    rows.add("Fanout", &n.children.to_string());
    rows.show(ui, "ct-node");
    ui.add_space(6.0);
    ui.label(RichText::new("Subtree").size(11.0).color(tok.text_dim));
    let mut rows = Rows::default();
    rows.add("Sinks", &axis::group(n.agg.sinks));
    let range = super::diagram::range_of(&n.agg, Side::Late, edge).map_or_else(
        || "-".into(),
        |(a, b)| format!("{} \u{2013} {} ns", axis::ns(a), axis::ns(b)),
    );
    rows.add("Arrival late", &range);
    let sub = c.ctree.sub.as_ref().filter(|s| s.0 == n.node).map(|s| &s.1);
    let h = sub.and_then(|s| s.histogram.as_ref());
    rows.add(
        "Skew late",
        &h.and_then(|h| h.skew.late.get(edge))
            .map_or_else(|| "...".into(), |s| format!("{} ns", axis::ns(s))),
    );
    rows.add(
        "Worst late sink",
        &h.and_then(|h| h.worst_of(Side::Late, edge))
            .map_or_else(|| "...".into(), |w| w.pin.clone()),
    );
    rows.add(
        "Wire length",
        &sub.map_or_else(
            || "...".into(),
            |s| format!("{:.1} µm", s.wire_dbu as f64 / dbu),
        ),
    );
    rows.show(ui, "ct-subtree");
    ui.add_space(6.0);
    ui.horizontal(|ui| {
        if kit::controls::ghost_button(ui, "maximize-2", "Zoom to subtree", true).clicked() {
            c.ctree.zoom_to_selection();
        }
        let open = n.state == "open";
        if (open || n.state == "collapsed")
            && kit::controls::ghost_button(
                ui,
                "chevron-right",
                if open { "Collapse" } else { "Expand" },
                true,
            )
            .clicked()
        {
            if open {
                c.ctree.collapse(n.node);
            } else {
                c.ctree.expand(n.node);
            }
        }
    });
    true
}

/// The camera that frames a box of `[x0, y0, x1, y1]` DBU in a canvas of `canvas_px`, with a
/// margin: the box fills 85% of the smaller side.
#[must_use]
pub fn camera_for(bbox: [i32; 4], canvas_px: [f32; 2]) -> crate::tiles::Camera {
    let w = f64::from(bbox[2] - bbox[0]).max(1.0);
    let h = f64::from(bbox[3] - bbox[1]).max(1.0);
    let sx = f64::from(canvas_px[0].max(50.0)) * 0.85 / w;
    let sy = f64::from(canvas_px[1].max(50.0)) * 0.85 / h;
    crate::tiles::Camera {
        center: [
            f64::midpoint(f64::from(bbox[0]), f64::from(bbox[2])),
            f64::midpoint(f64::from(bbox[1]), f64::from(bbox[3])),
        ],
        scale: sx.min(sy),
    }
}

/// The rows of the Layers panel for the clock trees: the edges by arrival of each tree, the
/// sinks, and one toggle for each other tree.
pub fn layer_rows(ui: &mut Ui, c: &mut Connected) {
    let Some(trees) = c.ctree.trees.clone() else {
        return;
    };
    if trees.is_empty() {
        return;
    }
    let style = crate::view_style::overlay_style(ui.ctx());
    ui.separator();
    ui.strong("Clock tree");
    let row = |ui: &mut Ui, on: &mut bool, sw: kit::controls::Swatch, label: &str| {
        crate::panels::swatch_row(ui, on, &sw, label);
    };
    let sel = c.ctree.tree;
    let name = |t: &TreeRep| t.clocks.first().cloned().unwrap_or_else(|| t.root.clone());
    if let Some(t) = trees.iter().find(|t| t.tree == sel) {
        let mut on = !c.ctree.hidden.contains(&sel);
        row(
            ui,
            &mut on,
            kit::controls::Swatch::Scale(style.series.arrival),
            &format!("{} edges by arrival", name(t)),
        );
        if on {
            c.ctree.hidden.remove(&sel);
        } else {
            c.ctree.hidden.insert(sel);
        }
    }
    let mut sinks = c.ctree.show_sinks;
    row(
        ui,
        &mut sinks,
        kit::controls::Swatch::Fill(style.series.arrival[2]),
        "Sinks",
    );
    c.ctree.show_sinks = sinks;
    for t in trees.iter().filter(|t| t.tree != sel) {
        let mut on = !c.ctree.hidden.contains(&t.tree);
        row(
            ui,
            &mut on,
            kit::controls::Swatch::Line(style.text),
            &name(t),
        );
        if on {
            c.ctree.hidden.remove(&t.tree);
        } else {
            c.ctree.hidden.insert(t.tree);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ctree::wire::{Report, TreeRep};
    use serde_json::json;

    fn tree(propagated: &[bool], with_hist: bool) -> TreeRep {
        let lat: Vec<_> = propagated
            .iter()
            .enumerate()
            .map(|(i, p)| {
                json!({"clock": format!("c{i}"), "propagated": p, "sinks": 4,
                       "rise": {"min_latency": 700.0, "min_pin": "a", "max_latency": 934.0, "max_pin": "b", "skew": 234.0},
                       "fall": null})
            })
            .collect();
        let mut v = json!({"trees": [{"tree": 0, "root": "clk_i", "clocks": ["c0"], "levels": 5,
            "sinks": 31822, "gates": 38, "buffers": 1176, "inverters": 38, "target_skew_ps": 150.0,
            "latency": lat}]});
        if with_hist {
            v["trees"][0]["histogram"] = json!({"sinks": 4, "lo": 761.0, "hi": 934.0,
                "early_rise": [1], "early_fall": [], "late_rise": [1], "late_fall": [],
                "worst": {"early_rise": null, "early_fall": null,
                          "late_first_rise": {"node": 1, "pin": "p/q", "arrival": 792.0},
                          "late_rise": {"node": 2, "pin": "r/s", "arrival": 934.0}},
                "skew": {"rise": 173.0, "fall": null, "early": {"rise": 118.0}, "late": {"rise": 142.0}}});
        }
        serde_json::from_value::<Report>(v).unwrap().trees.remove(0)
    }

    #[test]
    fn the_header_says_from_the_data_whether_the_clocks_are_propagated_ideal_or_mixed() {
        assert_eq!(clocks_info(&tree(&[true], false)), "propagated clocks");
        assert_eq!(clocks_info(&tree(&[false], false)), "ideal clocks");
        assert_eq!(
            clocks_info(&tree(&[true, false], false)),
            "mixed clocks: c1 ideal"
        );
        let mut t = tree(&[false], false);
        t.reason = Some(crate::ctree::wire::Reason {
            code: "CTR0310".into(),
            message: "m".into(),
        });
        assert_eq!(clocks_info(&t), "ideal clocks (CTR0310)");
        let mut none = tree(&[true], false);
        none.latency[0].sinks = 0;
        assert_eq!(clocks_info(&none), "no register sinks");
    }

    #[test]
    fn the_card_has_the_rows_of_the_design_with_both_skews_apart() {
        let rows = card_rows(&tree(&[true], true), Edge::Rise);
        let get = |k: &str| rows.iter().find(|r| r.0 == k).unwrap().1.clone();
        assert_eq!(get("Root pin"), "clk_i");
        assert_eq!(get("Sinks"), "31 822");
        assert_eq!(get("Levels"), "5");
        assert_eq!(get("Buffers · inverters"), "1 176 · 38");
        assert_eq!(get("Clock gates"), "38");
        assert_eq!(get("Target skew"), "0.150");
        assert_eq!(get("Skew early"), "0.118");
        assert_eq!(get("Skew late"), "0.142");
        assert_eq!(get("Latency late"), "0.792 \u{2013} 0.934");
        assert_eq!(rows.len(), 9);
        // The falling edge has no value here; a tree with no target (none, or a target of zero)
        // says none, and never a number.
        let mut t = tree(&[true], true);
        t.target_skew_ps = None;
        let fall = card_rows(&t, Edge::Fall);
        assert_eq!(fall.iter().find(|r| r.0 == "Skew late").unwrap().1, "-");
        assert_eq!(
            fall.iter().find(|r| r.0 == "Target skew").unwrap().1,
            "none"
        );
        t.target_skew_ps = Some(0.0);
        let zero = card_rows(&t, Edge::Rise);
        assert_eq!(
            zero.iter().find(|r| r.0 == "Target skew").unwrap().1,
            "none"
        );
        // Without a histogram the skews are unknown, not zero.
        let none = card_rows(&tree(&[true], false), Edge::Rise);
        assert_eq!(none.iter().find(|r| r.0 == "Skew early").unwrap().1, "-");
    }

    #[test]
    fn a_collapsed_row_shows_the_skew_of_its_clock() {
        assert_eq!(
            row_skew(&tree(&[true], false), Edge::Rise).as_deref(),
            Some("0.234")
        );
        assert_eq!(row_skew(&tree(&[true], false), Edge::Fall), None);
    }

    fn cut_model() -> ClockTree {
        let node = |n: u32, parent: Option<u32>, state: &str, sinks: u64| {
            json!({"node": n, "parent": parent, "role": "buffer", "level": 0, "at": [0, 0],
                   "pin": format!("u/n{n}/A"), "instance": format!("u/n{n}"), "cell": null, "state": state, "children": 2,
                   "arrival": null, "slew": null,
                   "agg": {"sinks": sinks, "buffers": 0, "inverters": 0, "gates": 0, "min": {}, "max": {}},
                   "ticks": null})
        };
        let mut ct = ClockTree::new("c");
        ct.cut = Some(
            serde_json::from_value(json!({"total": 6, "nodes": [
            node(0, None, "open", 9), node(1, Some(0), "open", 5), node(2, Some(0), "collapsed", 4),
            node(3, Some(1), "driver", 3), node(4, Some(1), "collapsed", 2)]}))
            .unwrap(),
        );
        ct
    }

    #[test]
    fn the_hierarchy_is_the_chain_to_the_selection_then_the_nodes_below_it() {
        let mut ct = cut_model();
        // Without a selection: the root and its children.
        assert_eq!(hierarchy_rows(&ct), vec![(0, 0), (1, 1), (2, 1)]);
        ct.sel = Some(1);
        assert_eq!(hierarchy_rows(&ct), vec![(0, 0), (1, 1), (3, 2), (4, 2)]);
        ct.sel = Some(4);
        assert_eq!(hierarchy_rows(&ct), vec![(0, 0), (1, 1), (4, 2)]);
        assert_eq!(hierarchy_rows(&ClockTree::new("c")), vec![]);
    }

    #[test]
    fn the_status_text_names_the_subtree_and_its_sinks() {
        let mut ct = cut_model();
        assert_eq!(selection_text(&ct), None);
        ct.select(Some(2));
        assert_eq!(selection_text(&ct).as_deref(), Some("Subtree · 4 sinks"));
        // An object picked on the canvas takes the selection over.
        ct.selected_at = 0;
        assert_eq!(selection_text(&ct), None);
        ct.select(Some(99));
        assert_eq!(selection_text(&ct), None);
    }

    #[test]
    fn the_camera_for_a_box_centres_it_and_fits_the_smaller_side() {
        let c = camera_for([0, 0, 1000, 500], [800.0, 600.0]);
        assert_eq!(c.center, [500.0, 250.0]);
        // The width is the limit: 85% of 800 over 1000 DBU.
        assert!((c.scale - 0.68).abs() < 1e-9, "{}", c.scale);
        let tall = camera_for([0, 0, 100, 1000], [800.0, 600.0]);
        assert!((tall.scale - 0.51).abs() < 1e-9);
        // A point has a size of one DBU and a canvas that is not laid out yet is not zero.
        let p = camera_for([5, 5, 5, 5], [0.0, 0.0]);
        assert!(p.scale.is_finite() && p.scale > 0.0);
    }
}
