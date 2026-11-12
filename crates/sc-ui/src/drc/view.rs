//! The DRC panel and the parts of the other panels that show a rule check: the Layers group, the
//! Properties of a picked marker, the status chip and the selection text.
//!
//! The panel is the header (title, state chip, the scope, the markers and the run time, the Scope
//! control and Run DRC), the tables By rule and By layer on the left, and on the right the active
//! filters with the count, the owner field and the marker list with its pager. It draws `Drc`
//! and asks nothing itself: `Drc::tick` says what to ask.

#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::many_single_char_names,
    reason = "screen points and DBU for display; c the connection, t the tokens, r a row"
)]

use egui::{Align, Layout, RichText, Sense, Ui, Vec2};

use crate::kit::controls::Swatch;
use crate::kit::table::{Col, KvValue, Width};
use crate::kit::{self, axis, mono, tokens};
use crate::model::Connected;

use super::Drc;
use super::wire::{Hit, Scope};

/// The width of each table on the left.
pub const SIDE_WIDTH: f32 = 200.0;

/// The colour family of a rule kind: the index in the DRC hues of the overlay tokens (short,
/// spacing, end of line, area and width, cut, enclosure).
#[must_use]
pub fn family(rule: &str) -> usize {
    match rule {
        "short" | "cut_short" => 0,
        "metal_spacing" | "ns_metal" | "corner_spacing" => 1,
        "eol_spacing" | "lef58_eol" | "eol_keepout" => 2,
        "cut_spacing" | "cut_class_spacing" | "minimum_cut" => 4,
        "enclosure" | "cut_class_enclosure" => 5,
        // Width, area, enclosed area, step, grid and rect only.
        _ => 3,
    }
}

/// The hue of a rule kind by its short name.
#[must_use]
pub fn rule_color(style: &crate::view_style::OverlayStyle, rule: &str) -> egui::Color32 {
    style.series.drc[family(rule)]
}

/// The short name of a rule kind from the name a viewer shows (`MetalSpacing`).
#[must_use]
pub fn rule_of_title(d: &Drc, title: &str) -> String {
    d.check
        .as_ref()
        .and_then(|c| c.1.rules.iter().find(|r| r.title == title))
        .map_or_else(
            || {
                // The title is the short name in upper camel case.
                let mut out = String::new();
                for (i, ch) in title.chars().enumerate() {
                    if ch.is_ascii_uppercase() && i > 0 {
                        out.push('_');
                    }
                    out.push(ch.to_ascii_lowercase());
                }
                out
            },
            |r| r.rule.clone(),
        )
}

/// A length in DBU as µm with three decimals and the thousands grouped: `1 284.215`.
#[must_use]
pub fn um(v: i64, dbu: f64) -> String {
    let t = format!("{:.3}", v as f64 / dbu.max(1.0));
    let (int, frac) = t.split_once('.').unwrap_or((&t, "000"));
    let (neg, digits) = int.strip_prefix('-').map_or((false, int), |d| (true, d));
    let grouped = axis::group(digits.parse::<u64>().unwrap_or(0));
    format!("{}{grouped}.{frac}", if neg { "-" } else { "" })
}

/// The DBU per µm of the view.
#[must_use]
pub fn dbu_of(c: &Connected) -> f64 {
    f64::from(c.core.meta().dbu_per_micron.unwrap_or(1000).max(1))
}

/// The colour and the kind (cut or fill) of a technology layer by name.
fn layer_swatch(c: &Connected, name: &str, kind: &str, ui: &Ui) -> Swatch {
    let style = sc_render::style_for(ui.ctx());
    let color = c
        .core
        .meta()
        .tech
        .iter()
        .position(|n| n == name)
        .map_or(style.unknown.stroke.color, |i| {
            style.technology(u32::try_from(i).unwrap_or(0)).stroke.color
        });
    if kind == "cut" {
        Swatch::Cut(color)
    } else {
        Swatch::Fill(color)
    }
}

/// The state of the DRC chip of the status bar and the header.
#[must_use]
pub fn status(c: &Connected) -> kit::analysis::AnalysisState {
    c.drc.analysis(c.clock)
}

fn header(ui: &mut Ui, c: &mut Connected) {
    let st = status(c);
    let info: Vec<String> = c.drc.info().into_iter().collect();
    let mut scope = c.drc.scope.index();
    let running = c.drc.running();
    let mut run = false;
    let out = kit::chip::panel_header(ui, "DRC", Some(&st), &info, |ui| {
        // Right to left: Run DRC last, the Scope control before it, then its label.
        if kit::controls::ghost_button(ui, "play", "Run DRC", !running).clicked() {
            run = true;
        }
        kit::controls::segmented(ui, &Scope::ALL.map(Scope::label), &mut scope);
        ui.label(
            RichText::new("Scope")
                .color(tokens(ui.ctx()).text_dim)
                .size(11.5),
        );
    });
    c.drc.set_scope(Scope::ALL[scope.min(2)]);
    if run {
        c.drc.run();
    }
    if out.cancel {
        c.drc.cancel();
    }
}

fn section(ui: &mut Ui, text: &str) {
    let t = tokens(ui.ctx());
    ui.add_space(2.0);
    ui.label(RichText::new(text).size(11.0).color(t.text_dim));
}

/// The table By rule: a row per rule kind with markers, the most first, and All rules. A click
/// filters the list by the rule; on All rules, takes the filter off.
fn by_rule(ui: &mut Ui, c: &mut Connected) {
    let style = crate::view_style::overlay_style(ui.ctx());
    let t = tokens(ui.ctx());
    section(ui, "By rule");
    let Some((_, check)) = &c.drc.check else {
        return;
    };
    let mut rules = check.rules.clone();
    rules.sort_by(|a, b| b.count.cmp(&a.count).then(a.code.cmp(&b.code)));
    let total = check.violations;
    let selected = c
        .drc
        .filter
        .rule
        .as_ref()
        .and_then(|r| rules.iter().position(|x| &x.rule == r));
    let cols = [
        Col::new("Rule", Width::Rest),
        Col::new("Count", Width::Fixed(64.0)).right().sorted(),
    ];
    let n = rules.len();
    let out = kit::table::table_with(
        ui,
        "drc-by-rule",
        &cols,
        n + 1,
        selected,
        kit::table::DENSE_ROW_HEIGHT,
        kit::table::Opts {
            natural: true,
            ..Default::default()
        },
        |i, col, ui| {
            if i == n {
                if col == 0 {
                    ui.label(RichText::new("All rules").size(12.0).color(t.text_dim));
                } else {
                    kit::table::num_cell(ui, &axis::group(total));
                }
                return;
            }
            let r = &rules[i];
            if col == 0 {
                ui.spacing_mut().item_spacing.x = 6.0;
                let _ = kit::controls::swatch(ui, &Swatch::Mark(rule_color(&style, &r.rule)));
                ui.add(
                    egui::Label::new(RichText::new(&r.title).size(12.0).color(t.text)).truncate(),
                );
            } else {
                kit::table::num_cell(ui, &axis::group(r.count));
            }
        },
    );
    if let Some(i) = out.clicked {
        if i == n {
            c.drc.filter_rule(None);
        } else {
            let r = rules[i].rule.clone();
            c.drc.filter_rule(Some(&r));
        }
    }
}

/// The table By layer: a row per layer with markers, the most first. A click filters the list by
/// the layer.
fn by_layer(ui: &mut Ui, c: &mut Connected) {
    let t = tokens(ui.ctx());
    section(ui, "By layer");
    let Some((_, check)) = &c.drc.check else {
        return;
    };
    let mut layers = check.layers.clone();
    layers.sort_by(|a, b| b.count.cmp(&a.count).then(a.layer.cmp(&b.layer)));
    let swatches: Vec<Swatch> = layers
        .iter()
        .map(|l| layer_swatch(c, &l.layer, &l.kind, ui))
        .collect();
    let selected = c
        .drc
        .filter
        .layer
        .as_ref()
        .and_then(|r| layers.iter().position(|x| &x.layer == r));
    let cols = [
        Col::new("Layer", Width::Rest),
        Col::new("Count", Width::Fixed(64.0)).right().sorted(),
    ];
    let out = kit::table::table_with(
        ui,
        "drc-by-layer",
        &cols,
        layers.len(),
        selected,
        kit::table::DENSE_ROW_HEIGHT,
        kit::table::Opts {
            natural: true,
            ..Default::default()
        },
        |i, col, ui| {
            let l = &layers[i];
            if col == 0 {
                ui.spacing_mut().item_spacing.x = 6.0;
                let _ = kit::controls::swatch(ui, &swatches[i]);
                ui.add(
                    egui::Label::new(RichText::new(&l.layer).font(mono(11.0)).color(t.text))
                        .truncate(),
                );
            } else {
                kit::table::num_cell(ui, &axis::group(l.count));
            }
        },
    );
    if let Some(i) = out.clicked {
        let l = layers[i].layer.clone();
        c.drc.filter_layer(Some(&l));
    }
}

/// The chips of the active filters; a click on one takes it off.
fn filter_bar(ui: &mut Ui, c: &mut Connected) {
    let t = tokens(ui.ctx());
    let dbu = dbu_of(c);
    let f = c.drc.filter.clone();
    let title = |r: &str| {
        c.drc
            .check
            .as_ref()
            .and_then(|x| x.1.rules.iter().find(|y| y.rule == r))
            .map_or_else(|| r.to_owned(), |y| y.title.clone())
    };
    let mut chips: Vec<(String, u8)> = Vec::new();
    if let Some(r) = &f.rule {
        chips.push((format!("rule {}", title(r)), 0));
    }
    if let Some(l) = &f.layer {
        chips.push((format!("layer {l}"), 1));
    }
    if f.owner.is_some() {
        chips.push((
            format!("owner {}", c.drc.owner_name.clone().unwrap_or_default()),
            2,
        ));
    }
    if let Some(b) = f.within {
        chips.push((
            format!(
                "x {}–{}, y {}–{} µm",
                um(i64::from(b[0]), dbu).trim_end_matches(".000"),
                um(i64::from(b[2]), dbu).trim_end_matches(".000"),
                um(i64::from(b[1]), dbu).trim_end_matches(".000"),
                um(i64::from(b[3]), dbu).trim_end_matches(".000"),
            ),
            3,
        ));
    }
    let mut off = None;
    egui::Frame::NONE
        .inner_margin(egui::Margin::symmetric(8, 4))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                for (text, k) in &chips {
                    let view = kit::analysis::ChipView {
                        kind: kit::analysis::ChipKind::Na,
                        text: text.clone(),
                        fraction: None,
                    };
                    if kit::chip::chip(ui, None, &view, Some("Click to take the filter off"))
                        .clicked()
                    {
                        off = Some(*k);
                    }
                }
                if let Some(n) = c.drc.count {
                    ui.label(
                        RichText::new(format!("{} markers", axis::group(n)))
                            .size(12.0)
                            .color(t.text_dim),
                    );
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    owner_field(ui, c);
                });
            });
        });
    match off {
        Some(0) => c.drc.filter_rule(None),
        Some(1) => c.drc.filter_layer(None),
        Some(2) => c.drc.filter_owner(None),
        Some(3) => c.drc.filter_within(None),
        _ => {}
    }
}

/// The owner field: the characters typed find nets and instances (a fuzzy search of the engine);
/// one picked from the offers filters the list by it.
fn owner_field(ui: &mut Ui, c: &mut Connected) {
    let t = tokens(ui.ctx());
    let resp = ui.add_sized(
        Vec2::new(220.0, 20.0),
        egui::TextEdit::singleline(&mut c.drc.owner_text)
            .hint_text("net or instance")
            .font(mono(11.0)),
    );
    // The filter icon before the field (the layout runs right to left).
    let (icon, _) = ui.allocate_exact_size(Vec2::splat(12.0), Sense::hover());
    sc_craft_adapter::icons::paint(ui, "funnel", icon, t.icon);
    let mut picked: Option<Hit> = None;
    let text = c.drc.owner_text.trim().to_owned();
    if !text.is_empty() && c.drc.hits.0 == text && !c.drc.hits.1.is_empty() {
        egui::Popup::from_response(&resp)
            .open(resp.has_focus() || resp.lost_focus())
            .show(|ui| {
                ui.set_min_width(220.0);
                for h in &c.drc.hits.1 {
                    let r = ui.horizontal(|ui| {
                        ui.label(RichText::new(&h.kind).size(11.0).color(t.text_dim));
                        kit::table::name_cell(ui, &h.name);
                    });
                    if r.response.interact(Sense::click()).clicked() {
                        picked = Some(h.clone());
                    }
                }
            });
    }
    if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) && picked.is_none() {
        picked = c.drc.hits.1.first().cloned();
    }
    if let Some(h) = picked {
        c.drc.filter_owner(Some(&h));
    }
}

/// The marker list and its pager.
fn list(ui: &mut Ui, c: &mut Connected) {
    let style = crate::view_style::overlay_style(ui.ctx());
    let t = tokens(ui.ctx());
    let dbu = dbu_of(c);
    let rows = c.drc.page.as_ref().map(|p| p.0.clone()).unwrap_or_default();
    let first = c.drc.first_index();
    let picked = c.drc.pick.as_ref().map(|p| p.id);
    let selected = rows.iter().position(|r| Some(r.id) == picked);
    let cols = [
        Col::new("#", Width::Fixed(44.0)).right(),
        Col::new("Rule", Width::Fixed(130.0)),
        Col::new("Layer", Width::Fixed(52.0)),
        Col::new("Location (µm)", Width::Fixed(150.0)),
        Col::new("Owners", Width::Rest),
        Col::new("", Width::Fixed(22.0)),
    ];
    let pager_h = 26.0;
    let avail = ui.available_height() - pager_h;
    let mut zoom = None;
    ui.allocate_ui(Vec2::new(ui.available_width(), avail.max(0.0)), |ui| {
        let out = kit::table::table_with(
            ui,
            "drc-markers",
            &cols,
            rows.len(),
            selected,
            kit::table::ROW_HEIGHT,
            kit::table::Opts::default(),
            |i, col, ui| {
                let r = &rows[i];
                match col {
                    0 => kit::table::num_cell(ui, &axis::group(first + i as u64)),
                    1 => {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        let rule = rule_of_title(&c.drc, &r.rule);
                        let _ = kit::controls::swatch(ui, &Swatch::Mark(rule_color(&style, &rule)));
                        ui.add(
                            egui::Label::new(RichText::new(&r.rule).size(12.0).color(t.text))
                                .truncate(),
                        );
                    }
                    2 => {
                        ui.label(RichText::new(&r.layer).font(mono(11.0)).color(t.text));
                    }
                    3 => {
                        let x = i64::midpoint(i64::from(r.rect[0]), i64::from(r.rect[2]));
                        let y = i64::midpoint(i64::from(r.rect[1]), i64::from(r.rect[3]));
                        ui.label(
                            RichText::new(format!("{}, {}", um(x, dbu), um(y, dbu)))
                                .font(mono(11.0))
                                .color(t.text),
                        );
                    }
                    4 => kit::table::name_cell(ui, &r.owners),
                    _ => {
                        if kit::controls::icon_button(
                            ui,
                            "locate",
                            "Zoom to the marker",
                            false,
                            true,
                        )
                        .clicked()
                        {
                            zoom = Some(i);
                        }
                    }
                }
            },
        );
        if let Some(i) = out.clicked.or(zoom) {
            let r = rows[i].clone();
            let index = first + i as u64;
            c.drc.pick(r.id, Some(r), Some(index));
            if zoom.is_some() {
                c.drc.zoom_to(rows[i].rect);
            }
        }
    });
    pager(ui, c, rows.len());
}

fn pager(ui: &mut Ui, c: &mut Connected, shown: usize) {
    let t = tokens(ui.ctx());
    let first = c.drc.first_index();
    let total = c.drc.count.unwrap_or(0);
    let last = if shown == 0 {
        first.saturating_sub(1)
    } else {
        first + shown as u64 - 1
    };
    let has_next = c.drc.page.as_ref().is_some_and(|p| p.1.is_some());
    let (mut prev, mut next) = (false, false);
    egui::Frame::NONE
        .inner_margin(egui::Margin::symmetric(8, 2))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                ui.label(
                    RichText::new(format!(
                        "{}–{}",
                        axis::group(first.min(last.max(1))),
                        axis::group(last)
                    ))
                    .font(mono(11.0))
                    .color(t.text_strong),
                );
                ui.label(RichText::new("of").size(12.0).color(t.text_dim));
                ui.label(
                    RichText::new(axis::group(total))
                        .font(mono(11.0))
                        .color(t.text),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui
                        .add_enabled(
                            has_next,
                            egui::Button::new(format!("Next {}", super::wire::PAGE)).small(),
                        )
                        .clicked()
                    {
                        next = true;
                    }
                    if kit::controls::ghost_button(
                        ui,
                        "chevron-left",
                        "Previous",
                        c.drc.cursors.len() > 1,
                    )
                    .clicked()
                    {
                        prev = true;
                    }
                });
            });
        });
    if prev {
        c.drc.prev_page();
    }
    if next {
        c.drc.next_page();
    }
}

/// The DRC panel.
pub fn panel(ui: &mut Ui, c: &mut Connected) {
    c.drc.touch(c.clock);
    header(ui, c);
    let tok = tokens(ui.ctx());
    let avail = ui.available_rect_before_wrap();
    let msg = match c.drc.state().map(|s| s.state.as_str()) {
        None => Some("Reading the state of the rule check..."),
        Some("not_run") => Some("No rule check of this scope has run: Run DRC starts it."),
        Some("running") => Some("The rule check is running."),
        Some("failed" | "unavailable") => Some("The rule check has no result: see the chip."),
        _ => c
            .drc
            .check
            .is_none()
            .then_some("Loading the counts of the check..."),
    };
    if let Some(m) = msg {
        ui.painter().text(
            avail.center(),
            egui::Align2::CENTER_CENTER,
            c.drc.error.as_deref().unwrap_or(m),
            egui::FontId::proportional(12.5),
            tok.text_dim,
        );
        ui.allocate_rect(avail, Sense::hover());
        return;
    }
    let col = |x: f32, w: f32| {
        egui::Rect::from_min_size(egui::pos2(x, avail.top()), Vec2::new(w, avail.height()))
    };
    let a = col(avail.left(), SIDE_WIDTH);
    let b = col(a.right(), SIDE_WIDTH);
    let rest = egui::Rect::from_min_max(egui::pos2(b.right(), avail.top()), avail.max);
    for r in [a, b] {
        ui.painter().rect_filled(r, 0.0, tok.panel);
        ui.painter().vline(
            r.right(),
            avail.y_range(),
            egui::Stroke::new(1.0, tok.divider),
        );
    }
    let inner = |r: egui::Rect| r.shrink2(Vec2::new(10.0, 4.0));
    ui.scope_builder(egui::UiBuilder::new().max_rect(inner(a)), |ui| {
        egui::ScrollArea::vertical()
            .id_salt("drc-rules")
            .auto_shrink([false, false])
            .show(ui, |ui| by_rule(ui, c));
    });
    ui.scope_builder(egui::UiBuilder::new().max_rect(inner(b)), |ui| {
        egui::ScrollArea::vertical()
            .id_salt("drc-layers")
            .auto_shrink([false, false])
            .show(ui, |ui| by_layer(ui, c));
    });
    ui.scope_builder(egui::UiBuilder::new().max_rect(rest), |ui| {
        filter_bar(ui, c);
        list(ui, c);
    });
    ui.allocate_rect(avail, Sense::hover());
}

/// The text of the selection in the status bar: `Marker · MetalSpacing`. The caller asks only when
/// the marker is the last thing selected.
#[must_use]
pub fn selection_text(d: &Drc) -> Option<String> {
    let p = d.pick.as_ref()?;
    let rule = p
        .marker
        .as_ref()
        .map(|m| m.rule.clone())
        .or_else(|| p.row.as_ref().map(|r| r.rule.clone()))?;
    Some(format!("Marker · {rule}"))
}

/// The title of the Properties dock for the picked marker: `3 of 412 · met2`.
#[must_use]
pub fn props_title(d: &Drc) -> Option<String> {
    let p = d.pick.as_ref()?;
    let layer = p
        .marker
        .as_ref()
        .map(|m| m.layer.clone())
        .or_else(|| p.row.as_ref().map(|r| r.layer.clone()))?;
    Some(match (p.index, d.count) {
        (Some(i), Some(n)) => format!("{} of {} · {layer}", axis::group(i), axis::group(n)),
        _ => format!("#{} · {layer}", p.id),
    })
}

/// The rows of the Properties of a marker.
#[must_use]
pub fn props_rows(
    d: &Drc,
    dbu: f64,
    style: &crate::view_style::OverlayStyle,
) -> Vec<(&'static str, KvValue)> {
    let Some(m) = d.pick.as_ref().and_then(|p| p.marker.as_ref()) else {
        return Vec::new();
    };
    let r = m.rect;
    let rule = rule_of_title(d, &m.rule);
    let mut rows = vec![
        (
            "Rule",
            KvValue::Swatch(Swatch::Mark(rule_color(style, &rule)), m.rule.clone()),
        ),
        ("Layer", KvValue::Text(m.layer.clone())),
        (
            "Rectangle",
            KvValue::Text(format!(
                "{}, {}",
                um(i64::from(r[0]), dbu),
                um(i64::from(r[1]), dbu)
            )),
        ),
        (
            "",
            KvValue::Text(format!(
                "{}, {}",
                um(i64::from(r[2]), dbu),
                um(i64::from(r[3]), dbu)
            )),
        ),
        (
            "Size",
            KvValue::Text(format!(
                "{} × {} µm",
                um(i64::from(r[2]) - i64::from(r[0]), dbu),
                um(i64::from(r[3]) - i64::from(r[1]), dbu)
            )),
        ),
    ];
    if let (Some((v, req)), Some(word)) = (super::measured(m, dbu), super::measure_word(m)) {
        let unit = if word == "Area" { "µm²" } else { "µm" };
        rows.push((word, KvValue::Bad(v, format!("of {req} {unit} required"))));
    }
    rows
}

/// The properties of the picked marker, drawn in the Properties panel. False when no marker is
/// picked (the panel then shows its object).
pub fn properties(ui: &mut Ui, c: &mut Connected) -> bool {
    let Some(p) = c.drc.pick.clone() else {
        return false;
    };
    let tok = tokens(ui.ctx());
    let style = crate::view_style::overlay_style(ui.ctx());
    let dbu = dbu_of(c);
    ui.horizontal(|ui| {
        ui.label(RichText::new("DRC marker").strong().color(tok.text_strong));
        if let Some(t) = props_title(&c.drc) {
            ui.label(RichText::new(t).font(mono(11.0)).color(tok.text_dim));
        }
    });
    let Some(m) = p.marker.clone() else {
        ui.weak("Loading the marker...");
        return true;
    };
    let rows = props_rows(&c.drc, dbu, &style);
    let _ = kit::table::key_values_rich(ui, "drc-marker", &rows, None);
    ui.add_space(6.0);
    ui.label(RichText::new("Owners").size(11.0).color(tok.text_dim));
    let cols = [
        Col::new("", Width::Fixed(58.0)),
        Col::new("", Width::Rest),
        Col::new("", Width::Fixed(22.0)),
    ];
    let mut target = None;
    let _ = kit::table::table_with(
        ui,
        "drc-owners",
        &cols,
        m.owners.len(),
        None,
        kit::table::DENSE_ROW_HEIGHT,
        kit::table::Opts {
            natural: true,
            headerless: true,
            passive: true,
            ..Default::default()
        },
        |i, col, ui| {
            let o = &m.owners[i];
            match col {
                0 => {
                    ui.label(RichText::new(&o.kind).size(11.5).color(tok.text_dim));
                }
                1 => kit::table::name_cell(ui, &o.name),
                _ => {
                    if o.reference.is_some()
                        && kit::controls::icon_button(ui, "locate", "Select it", false, true)
                            .clicked()
                    {
                        target = Some(i);
                    }
                }
            }
        },
    );
    ui.add_space(6.0);
    let (mut zoom, mut owners) = (false, false);
    ui.horizontal(|ui| {
        if kit::controls::ghost_button(ui, "maximize-2", "Zoom to marker", true).clicked() {
            zoom = true;
        }
        if ui.button("Select owners").clicked() {
            owners = true;
        }
    });
    if zoom {
        c.drc.zoom_to_pick();
    }
    if let Some(r) = target.and_then(|i| m.owners[i].reference.as_ref()) {
        c.select_ref(r);
    }
    if owners {
        // The first owner that is an object is selected; a net owner is drawn on every layer.
        for o in &m.owners {
            if let Some(r) = &o.reference {
                if o.kind == "net" {
                    c.show_net(&o.name);
                }
                c.select_ref(r);
                break;
            }
        }
    }
    true
}

/// The rows of the Layers panel for the rule check: the group with its switch and the version, a
/// row per rule kind with its count and toggle, and the line of the density raster.
pub fn layer_rows(ui: &mut Ui, c: &mut Connected) {
    let Some((_, check)) = c.drc.check.clone() else {
        return;
    };
    let tok = tokens(ui.ctx());
    let style = crate::view_style::overlay_style(ui.ctx());
    ui.separator();
    ui.horizontal(|ui| {
        ui.strong("DRC markers");
        if let Some(v) = c.drc.state().and_then(|s| s.version) {
            ui.label(
                RichText::new(format!("v{v}"))
                    .font(mono(11.0))
                    .color(tok.text_dim),
            );
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let _ = kit::controls::switch(ui, &mut c.drc.layer_on);
        });
    });
    for r in &check.rules {
        let mut on = !c.drc.hidden.contains(&r.rule);
        ui.allocate_ui_with_layout(
            egui::vec2(ui.available_width(), 24.0),
            Layout::left_to_right(Align::Center),
            |ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                ui.checkbox(&mut on, "");
                let _ = kit::controls::swatch(ui, &Swatch::Mark(rule_color(&style, &r.rule)));
                ui.label(&r.title);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.label(
                        RichText::new(axis::group(r.count))
                            .font(mono(11.0))
                            .color(tok.text_dim),
                    );
                });
            },
        );
        if on {
            c.drc.hidden.remove(&r.rule);
        } else {
            c.drc.hidden.insert(r.rule.clone());
        }
    }
    ui.horizontal(|ui| {
        ui.add_space(21.0);
        ui.label(
            RichText::new(format!(
                "Density raster below {} px per µm",
                super::tilelayer::RASTER_BELOW_PX_PER_UM
            ))
            .size(11.0)
            .color(tok.text_dim),
        );
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_length_is_um_with_three_decimals_and_grouped_thousands() {
        assert_eq!(um(1_284_215, 1000.0), "1 284.215");
        assert_eq!(um(118, 1000.0), "0.118");
        assert_eq!(um(-2500, 1000.0), "-2.500");
    }

    #[test]
    fn every_rule_kind_has_a_family_and_the_short_ones_are_red() {
        for r in sc_tiles::drc::RULES {
            assert!(family(r) < 6, "{r}");
        }
        assert_eq!(family("short"), 0);
        assert_eq!(family("cut_short"), 0);
        assert_eq!(family("metal_spacing"), 1);
        assert_eq!(family("eol_spacing"), 2);
        assert_eq!(family("min_area"), 3);
        assert_eq!(family("cut_spacing"), 4);
        assert_eq!(family("enclosure"), 5);
    }

    #[test]
    fn the_title_of_a_rule_gives_its_short_name() {
        let d = Drc::new("c");
        assert_eq!(rule_of_title(&d, "MetalSpacing"), "metal_spacing");
        assert_eq!(rule_of_title(&d, "Short"), "short");
    }

    #[test]
    fn the_properties_have_the_rows_of_the_design() {
        let mut d = Drc::new("c");
        d.count = Some(412);
        d.pick(17, None, Some(3));
        d.pick.as_mut().unwrap().marker = Some(super::super::wire::Marker {
            id: 17,
            rule: "MetalSpacing".into(),
            layer: "met2".into(),
            rect: [1_284_215, 902_180, 1_284_355, 902_910],
            measure: Some("spacing".into()),
            required: Some(140),
            value: Some(118),
            ..Default::default()
        });
        assert_eq!(props_title(&d).as_deref(), Some("3 of 412 · met2"));
        assert_eq!(selection_text(&d).as_deref(), Some("Marker · MetalSpacing"));
        let style = crate::view_style::overlay_style(&egui::Context::default());
        let rows = props_rows(&d, 1000.0, &style);
        let keys: Vec<&str> = rows.iter().map(|r| r.0).collect();
        assert_eq!(keys, ["Rule", "Layer", "Rectangle", "", "Size", "Spacing"]);
        assert_eq!(rows[2].1.text(), "1 284.215, 902.180");
        assert_eq!(rows[3].1.text(), "1 284.355, 902.910");
        assert_eq!(rows[4].1.text(), "0.140 × 0.730 µm");
        assert_eq!(
            rows[5].1,
            KvValue::Bad("0.118".into(), "of 0.140 µm required".into())
        );
    }
}
