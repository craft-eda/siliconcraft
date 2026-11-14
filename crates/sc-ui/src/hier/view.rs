//! The hierarchy dock (the left dock of the mock-up View 7) and the Hierarchy card of Properties.
//! It draws `Hier` with the kit and asks nothing: every click is a method of the model.

#![allow(
    clippy::many_single_char_names,
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss,
    reason = "screen points and small counts"
)]

use egui::text::{LayoutJob, TextFormat};
use egui::{Color32, Pos2, RichText, Ui, Vec2};

use super::wire::Sort;
use super::{Hier, TreeRow};
use crate::kit::controls::Swatch;
use crate::kit::table::{Col, DENSE_ROW_HEIGHT, KvValue, Opts, Width};
use crate::kit::tree::{PaletteAct, PaletteSpec, SlotKind};
use crate::kit::{self, axis::group, mono, tokens};
use crate::model::Connected;

/// The twelve hues of the active theme.
#[must_use]
pub fn hues(ctx: &egui::Context) -> [Color32; 12] {
    crate::view_style::overlay_style(ctx).series.hier
}

/// The positions `pos` (characters of `full`, ascending) as positions in `shown`, the text the row
/// shows: `full` itself, or `full` cut once with `…` (in its middle or at its end); a character
/// that was cut out has none.
fn shown_positions(full: &str, shown: &str, pos: &[u32]) -> Vec<u32> {
    if full == shown {
        return pos.to_vec();
    }
    let n = full.chars().count() as u32;
    let s: Vec<char> = shown.chars().collect();
    let Some(cut) = s.iter().position(|c| *c == '…') else {
        return Vec::new();
    };
    let (head, tail) = (cut as u32, (s.len() - cut - 1) as u32);
    pos.iter()
        .filter_map(|&p| {
            if p < head {
                Some(p)
            } else if p >= n.saturating_sub(tail) && tail > 0 {
                Some(p - (n - tail) + head + 1)
            } else {
                None
            }
        })
        .collect()
}

/// `text` as one line in the data font with the characters at `pos` (as the server matched them,
/// in characters) marked in the kit `.match` style.
fn marked(
    text: &str,
    pos: &[u32],
    font: &egui::FontId,
    base: Color32,
    hit: Color32,
    accent: Color32,
) -> LayoutJob {
    let mut job = LayoutJob::default();
    let plain = TextFormat::simple(font.clone(), base);
    // The kit `.match` style: the accent as a soft background, strong text, an accent underline.
    let mark = TextFormat {
        background: accent.gamma_multiply(0.22),
        underline: egui::Stroke::new(1.0, accent),
        ..TextFormat::simple(font.clone(), hit)
    };
    let mut at = 0;
    for (a, b) in sc_core::fuzzy::byte_ranges(text, pos) {
        if a > at {
            job.append(&text[at..a], 0.0, plain.clone());
        }
        job.append(&text[a..b], 0.0, mark.clone());
        at = b;
    }
    if at < text.len() || text.is_empty() {
        job.append(&text[at..], 0.0, plain);
    }
    job
}

/// What a click in the table asks of the model, applied after the table is drawn.
#[derive(Default)]
struct Acts {
    toggle: Option<u32>,
    palette: Option<(u32, Pos2)>,
    more_children: Option<u32>,
    more_matches: bool,
    more_matches_parent: Option<u32>,
    swallowed: bool,
}

/// The info line after the title: `cva6 · 11 levels`. The module shows once; no name is invented
/// for the top.
fn info_lines(h: &Hier) -> Vec<String> {
    match &h.top {
        Some(t) => vec![
            t.module.clone(),
            "·".to_owned(),
            format!("{} levels", t.levels),
        ],
        None => vec!["Reading the hierarchy".to_owned()],
    }
}

/// The head of the dock: the title, the info and the actions (Zoom to the selected hierarchies, More).
fn head(ui: &mut Ui, h: &mut Hier) {
    let mut zoom = false;
    let mut menu = None;
    let info = info_lines(h);
    let selected = !h.colours.selection.is_empty();
    kit::chip::panel_header(ui, "Hierarchy", None, &info, |ui| {
        let more = kit::controls::icon_button(ui, "menu", "More", false, true);
        menu = Some(more);
        if kit::controls::icon_button(
            ui,
            "maximize",
            "Zoom to the selected hierarchies",
            false,
            selected,
        )
        .clicked()
        {
            zoom = true;
        }
    });
    if zoom {
        h.zoom_to_selected();
    }
    if let Some(r) = menu {
        let levels = h.levels().unwrap_or(1);
        let mut act: Option<u32> = None;
        let mut collapse = false;
        let mut copy = false;
        let mut find = false;
        egui::Popup::menu(&r).show(|ui| {
            ui.set_min_width(190.0);
            if ui.button("Find instance or net…").clicked() {
                find = true;
            }
            ui.separator();
            for d in 1..levels.min(7) {
                if ui.button(format!("Expand to depth {d}")).clicked() {
                    act = Some(d);
                }
            }
            if ui.button("Collapse all").clicked() {
                collapse = true;
            }
            ui.separator();
            if ui.button("Copy hierarchy as text").clicked() {
                copy = true;
            }
        });
        if let Some(d) = act {
            h.expand_to(d);
        }
        if find {
            h.find_open = !h.find_open;
        }
        if collapse {
            h.collapse_all();
        }
        if copy {
            ui.ctx().copy_text(h.as_text());
        }
    }
}

/// The colour bar: `Colour by depth` with its number and Apply, `Clear colours`, `Legend`.
fn colour_bar(ui: &mut Ui, h: &mut Hier) {
    let t = tokens(ui.ctx());
    egui::Frame::NONE
        .inner_margin(egui::Margin::symmetric(10, 4))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                ui.label(RichText::new("Colour by depth").color(t.text).size(12.0));
                number_field(ui, "hier-depth", &mut h.depth_text);
                let valid = h
                    .depth_text
                    .trim()
                    .parse::<u32>()
                    .is_ok_and(|d| d > 0 && h.levels().is_none_or(|l| d < l));
                if kit::controls::button(ui, None, "Apply", valid).clicked() {
                    let text = h.depth_text.clone();
                    h.colour_depth_from(&text);
                }
                let (sep, _) = ui.allocate_exact_size(Vec2::new(1.0, 16.0), egui::Sense::hover());
                ui.painter().vline(
                    sep.center().x,
                    sep.y_range(),
                    egui::Stroke::new(1.0, t.divider),
                );
                if kit::controls::ghost_text_button(
                    ui,
                    "Clear colours",
                    !h.colours.colours.is_empty(),
                )
                .clicked()
                {
                    h.clear_all();
                }
                // Legend at the right edge of the line.
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let icon = if h.legend_on { "eye" } else { "eye-off" };
                    if kit::controls::ghost_button(ui, icon, "Legend", true)
                        .on_hover_text("Show or hide the legend on the canvas")
                        .clicked()
                    {
                        h.legend_on = !h.legend_on;
                    }
                });
            });
        });
}

/// A small number field: the kit field, the number centred.
pub fn number_field(ui: &mut Ui, id: &str, text: &mut String) -> egui::Response {
    let id = ui.scope_id().with(id);
    kit::field::text_field(
        ui,
        id,
        text,
        &kit::field::Field {
            width: 34.0,
            height: kit::field::SMALL_HEIGHT,
            size: 11.0,
            centred: true,
            ..kit::field::Field::default()
        },
    )
    .edit
}

/// The filter bar: the filter field, Sort with Name and Area, and the count.
fn filter_bar(ui: &mut Ui, h: &mut Hier, now: f64) {
    let t = tokens(ui.ctx());
    egui::Frame::NONE
        .inner_margin(egui::Margin::symmetric(10, 4))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                let had = kit::layers::filter_had_focus(ui.ctx());
                if kit::layers::filter_field(ui, &mut h.filter, "Filter by name", 150.0) {
                    h.filter_changed(now);
                }
                if had && ui.input(|i| i.key_pressed(egui::Key::Enter)) && h.filtering() {
                    h.select_matches();
                }
                ui.label(RichText::new("Sort").color(t.text_dim).size(12.0));
                let mut ix = usize::from(h.sort == Sort::Area);
                if kit::controls::segmented(ui, &["Name", "Area"], &mut ix).changed() {
                    h.set_sort(if ix == 0 { Sort::Name } else { Sort::Area });
                }
                let count = h.count_text();
                ui.add(
                    egui::Label::new(RichText::new(count).color(t.text_dim).size(12.0)).truncate(),
                );
            });
        });
}

/// The tree table.
#[allow(clippy::too_many_lines, reason = "one closure per column of the table")]
fn tree(ui: &mut Ui, h: &mut Hier, height: f32) {
    let t = tokens(ui.ctx());
    let hue = hues(ui.ctx());
    let rows = h.rows();
    let selection: std::collections::BTreeSet<u32> = h.colours.selection.iter().copied().collect();
    let sort_area = h.sort == Sort::Area;
    // Every column is shown. The number columns are as wide as the widest value of the loaded
    // rows (and their title), so no number is cut; the name column takes the rest.
    let cw = ui
        .painter()
        .layout_no_wrap("0".to_owned(), mono(11.0), t.text)
        .size()
        .x;
    let share_cw = ui
        .painter()
        .layout_no_wrap("0".to_owned(), mono(10.5), t.text)
        .size()
        .x;
    // A right-aligned column holds its text, the pad at its right and a point of the side
    // bearing of the last glyph.
    let pad = kit::table::RIGHT_PAD + 2.0;
    let title = |s: &str, sorted: bool| {
        ui.painter()
            .layout_no_wrap(s.to_owned(), egui::FontId::proportional(11.5), t.text)
            .size()
            .x
            + pad
            + if sorted {
                8.0 + ui.spacing().item_spacing.x
            } else {
                0.0
            }
    };
    let chars = h.number_chars();
    #[allow(clippy::cast_precision_loss, reason = "a few characters")]
    let num = |n: usize| n as f32 * cw + pad;
    #[allow(clippy::cast_precision_loss, reason = "a few characters")]
    let pct_w = chars[3] as f32 * share_cw + ui.spacing().item_spacing.x + kit::tree::SHARE_W + pad;
    let widths = [
        num(chars[0]).max(title("Cells", false)),
        num(chars[1]).max(title("Macros", false)),
        num(chars[2]).max(title("Area µm²", sort_area)),
        pct_w.max(title("%", false)),
    ];
    let kinds: Vec<usize> = (0..6).collect();
    let cols: Vec<Col> = vec![
        Col::new("", Width::Fixed(22.0)),
        {
            let c = Col::new("Instance · module", Width::Rest);
            if sort_area { c } else { c.sorted() }
        },
        Col::new("Cells", Width::Fixed(widths[0])).right(),
        Col::new("Macros", Width::Fixed(widths[1])).right(),
        {
            let c = Col::new("Area µm²", Width::Fixed(widths[2])).right();
            if sort_area { c.sorted() } else { c }
        },
        Col::new("%", Width::Fixed(widths[3])).right(),
    ];
    let mut acts = Acts::default();
    let is_sel = |i: usize| match rows.get(i) {
        Some(TreeRow::Node { id, .. }) => selection.contains(id),
        _ => false,
    };
    let palette_open = h.palette;
    let out = {
        let w = ui.available_width();
        ui.allocate_ui_with_layout(
            Vec2::new(w, height),
            egui::Layout::top_down(egui::Align::Min),
            |ui| {
                kit::table::table_with(
                    ui,
                    "hier-tree",
                    &cols,
                    rows.len(),
                    None,
                    DENSE_ROW_HEIGHT,
                    Opts {
                        multi: Some(&is_sel),
                        hover_tint: true,
                        fixed_columns: true,
                        // The number columns carry their padding, as the cells of the mockup.
                        column_gap: Some(2.0),
                        ..Opts::default()
                    },
                    |i, col, ui| {
                        let col = kinds[col];
                        let row = &rows[i];
                        match row {
                            TreeRow::Node {
                                id,
                                depth,
                                open,
                                matched,
                            } => {
                                let Some(n) = h.node(*id) else { return };
                                let selected = selection.contains(id);
                                match col {
                                    0 => {
                                        let shown = h.colour_of(*id);
                                        let kind = match shown {
                                            Some(s) if s.own(*id) => {
                                                SlotKind::Own(hue[usize::from(s.slot) % 12])
                                            }
                                            Some(s) => SlotKind::Inherited(
                                                hue[usize::from(s.slot) % 12],
                                                h.node(s.from)
                                                    .map_or_else(String::new, |f| f.name.clone()),
                                            ),
                                            None => SlotKind::Empty,
                                        };
                                        let hovered = ui
                                            .input(|inp| inp.pointer.hover_pos())
                                            .is_some_and(|p| {
                                                ui.max_rect().y_range().contains(p.y)
                                                    && ui.clip_rect().x_range().contains(p.x)
                                            });
                                        ui.add_space(4.0);
                                        let r = kit::tree::slot(
                                            ui,
                                            ui.scope_id().with(("slot", *id)),
                                            &kind,
                                            selected || hovered,
                                            palette_open == Some(*id),
                                        );
                                        if r.clicked() {
                                            acts.palette = Some((
                                                *id,
                                                r.rect.left_bottom() + Vec2::new(-4.0, 4.0),
                                            ));
                                            acts.swallowed = true;
                                        }
                                    }
                                    1 => {
                                        // Guides, twist and name touch, as in the mockup.
                                        ui.spacing_mut().item_spacing.x = 0.0;
                                        kit::tree::guides(ui, *depth);
                                        let tw = kit::tree::twist(
                                            ui,
                                            ui.scope_id().with(("twist", *id)),
                                            *open,
                                            n.children > 0,
                                        );
                                        if tw.clicked() {
                                            acts.toggle = Some(*id);
                                            acts.swallowed = true;
                                        }
                                        let dim = !*matched;
                                        let ink = if selected {
                                            t.text_strong
                                        } else if dim {
                                            t.text_dim
                                        } else {
                                            t.text
                                        };
                                        // One line, "instance  module": the module is cut
                                        // first, at its end; then the instance in its middle,
                                        // keeping its leaf.
                                        let measure = |s: &str, f: &egui::FontId| {
                                            ui.painter()
                                                .layout_no_wrap(s.to_owned(), f.clone(), ink)
                                                .size()
                                                .x
                                        };
                                        let (name_font, module_font) =
                                            (mono(11.0), egui::FontId::proportional(11.5));
                                        let (name, module) = fit_instance(
                                            &n.name,
                                            &n.module,
                                            ui.available_width() - 2.0,
                                            &|s| measure(s, &name_font),
                                            measure("  ", &name_font),
                                            &|s| measure(s, &module_font),
                                        );
                                        let hits = h.filter_hits(*id);
                                        let at = |k: usize, full: &str, shown: &str| {
                                            hits.map(|x| shown_positions(full, shown, &x[k]))
                                                .unwrap_or_default()
                                        };
                                        let mut job = marked(
                                            &name,
                                            &at(0, &n.name, &name),
                                            &name_font,
                                            ink,
                                            t.text_strong,
                                            t.accent,
                                        );
                                        if let Some(module) = module {
                                            let tail = marked(
                                                &module,
                                                &at(1, &n.module, &module),
                                                &module_font,
                                                t.text_dim,
                                                t.text,
                                                t.accent,
                                            );
                                            job.append(
                                                "  ",
                                                0.0,
                                                TextFormat::simple(name_font.clone(), t.text_dim),
                                            );
                                            for sec in &tail.sections {
                                                job.append(
                                                    &tail.text[sec.byte_range.start.0
                                                        ..sec.byte_range.end.0],
                                                    0.0,
                                                    sec.format.clone(),
                                                );
                                            }
                                        }
                                        ui.add(egui::Label::new(job).selectable(false))
                                            .on_hover_text(if n.path.is_empty() {
                                                n.name.clone()
                                            } else {
                                                n.path.clone()
                                            });
                                    }
                                    2 => ui_num(ui, &group(n.cells), dim_of(*matched, &t)),
                                    3 => {
                                        if n.macros == 0 {
                                            ui_num(ui, "·", t.text_dim);
                                        } else {
                                            ui_num(ui, &group(n.macros), dim_of(*matched, &t));
                                        }
                                    }
                                    4 => ui_num(
                                        ui,
                                        &group(n.area.round() as u64),
                                        dim_of(*matched, &t),
                                    ),
                                    _ => kit::tree::share(ui, n.share, selected),
                                }
                            }
                            TreeRow::More {
                                parent,
                                depth,
                                loaded,
                                total,
                            } => {
                                if col == 1 {
                                    kit::tree::guides(ui, *depth);
                                    ui.add_space(kit::tree::TWIST);
                                    ui.label(
                                        RichText::new(format!("{loaded} of {total} loaded"))
                                            .color(t.text_dim)
                                            .size(11.5),
                                    );
                                    ui.add_space(8.0);
                                    let n = (*total - *loaded).min(super::wire::PAGE);
                                    if kit::tree::link(
                                        ui,
                                        &format!("Show next {}", (*total - *loaded).min(n.max(1))),
                                    )
                                    .clicked()
                                    {
                                        acts.more_children = Some(*parent);
                                        acts.swallowed = true;
                                    }
                                }
                            }
                            TreeRow::Loading { parent, depth } => {
                                if col == 1 {
                                    kit::tree::guides(ui, *depth);
                                    ui.add_space(kit::tree::TWIST);
                                    let (r, _) = ui.allocate_exact_size(
                                        Vec2::splat(10.0),
                                        egui::Sense::hover(),
                                    );
                                    kit::layers::spinner(ui, r.center(), 4.0, t.text_dim);
                                    ui.add_space(6.0);
                                    let name = h.node(*parent).map_or("", |n| n.name.as_str());
                                    ui.label(
                                        RichText::new(format!("Loading children of {name}…"))
                                            .color(t.text_dim)
                                            .size(11.5),
                                    );
                                }
                            }
                            TreeRow::MoreMatches {
                                parent,
                                depth,
                                remaining,
                            } => {
                                if col == 1 {
                                    kit::tree::guides(ui, *depth);
                                    ui.add_space(kit::tree::TWIST);
                                    let text = match remaining {
                                        Some(n) if *n > 0 => format!("{} more matches", group(*n)),
                                        _ => "More matches".to_owned(),
                                    };
                                    ui.label(RichText::new(text).color(t.text_dim).size(11.5));
                                    ui.add_space(8.0);
                                    if kit::tree::link(
                                        ui,
                                        &format!("Show next {}", super::wire::PAGE),
                                    )
                                    .clicked()
                                    {
                                        acts.more_matches = true;
                                        acts.more_matches_parent = *parent;
                                        acts.swallowed = true;
                                    }
                                }
                            }
                        }
                    },
                )
            },
        )
        .inner
    };
    if let Some(id) = acts.toggle {
        h.toggle(id);
    }
    if let Some((id, at)) = acts.palette {
        if h.palette == Some(id) {
            h.palette = None;
        } else {
            h.palette = Some(id);
            h.palette_at = [at.x, at.y];
        }
    }
    if let Some(p) = acts.more_children {
        h.show_more(Some(p));
    }
    if acts.more_matches {
        h.show_more_matches(acts.more_matches_parent);
    }
    if !acts.swallowed {
        if let (Some(i), TreeRow::Node { id, .. }) = (
            out.double,
            out.double
                .and_then(|i| rows.get(i))
                .cloned()
                .unwrap_or(TreeRow::Loading {
                    parent: 0,
                    depth: 0,
                }),
        ) {
            let _ = i;
            h.double_click(id);
        } else if let Some(i) = out.clicked
            && let Some(TreeRow::Node { id, .. }) = rows.get(i)
        {
            h.click(*id, out.mods.command);
        }
    }
}

fn dim_of(matched: bool, t: &sc_craft_adapter::theme::Tokens) -> Color32 {
    if matched { t.text } else { t.text_dim }
}

/// The instance name and the module of a tree row in `width`: both whole when they fit; else the
/// module cut at its end (at least one character before the ellipsis); else the module left out
/// and the name cut in its middle, keeping its leaf (the part after the last `.`) and as much of
/// its start as fits (`gen_cache_wt…i_cache_subsystem`). `gap` is the width of the space between.
#[must_use]
pub fn fit_instance(
    name: &str,
    module: &str,
    width: f32,
    measure_name: &dyn Fn(&str) -> f32,
    gap: f32,
    measure_module: &dyn Fn(&str) -> f32,
) -> (String, Option<String>) {
    let name_w = measure_name(name);
    if name_w + gap + measure_module(module) <= width {
        return (name.to_owned(), Some(module.to_owned()));
    }
    let chars: Vec<(usize, char)> = module.char_indices().collect();
    let cut = |k: usize| format!("{}…", &module[..chars[k].0]);
    if let Some(k) = last_fit(1, chars.len(), |k| {
        name_w + gap + measure_module(&cut(k)) <= width
    }) {
        return (name.to_owned(), Some(cut(k)));
    }
    if name_w <= width {
        return (name.to_owned(), None);
    }
    (middle_cut(name, width, measure_name), None)
}

/// `name` cut in its middle to `width`: its leaf (after the last `.`, else its second half) kept
/// whole when it fits with the ellipsis, and as much of its start before the ellipsis as fits.
#[must_use]
pub fn middle_cut(name: &str, width: f32, measure: &dyn Fn(&str) -> f32) -> String {
    let chars: Vec<(usize, char)> = name.char_indices().collect();
    let leaf_at = name
        .rfind('.')
        .map_or_else(|| chars.get(chars.len() / 2).map_or(0, |c| c.0), |i| i + 1);
    let leaf = &name[leaf_at..];
    let tail = format!("…{leaf}");
    if measure(&tail) > width {
        // Not even the leaf: as much of its end as fits.
        let at: Vec<usize> = leaf.char_indices().map(|c| c.0).collect();
        let end = |k: usize| format!("…{}", &leaf[at[at.len() - k]..]);
        return last_fit(1, at.len() + 1, |k| measure(&end(k)) <= width)
            .map_or_else(|| "…".to_owned(), end);
    }
    // As many characters of the start before the leaf as fit.
    let before = chars.iter().take_while(|c| c.0 < leaf_at).count();
    let head = |k: usize| format!("{}…{leaf}", &name[..chars[k].0]);
    last_fit(1, before, |k| measure(&head(k)) <= width).map_or(tail, head)
}

/// The largest `k` in `lo..hi` with `fits(k)`, for a `fits` that holds up to some `k` and not
/// after it (a longer text is never narrower): a binary search, so a row measures a few texts in
/// a frame, not one per character. None when `fits(lo)` does not hold.
fn last_fit(lo: usize, hi: usize, fits: impl Fn(usize) -> bool) -> Option<usize> {
    if lo >= hi || !fits(lo) {
        return None;
    }
    let (mut good, mut bad) = (lo, hi);
    while bad - good > 1 {
        let mid = good + (bad - good) / 2;
        if fits(mid) {
            good = mid;
        } else {
            bad = mid;
        }
    }
    Some(good)
}

/// The head line of Properties for one selected hierarchy in `width`: `Hierarchy · <name> ·
/// <cells> cells` when it fits; else without `Hierarchy · ` (the card has the title); else the
/// name cut in its middle, keeping its leaf, and the count whole.
#[must_use]
pub fn head_text(name: &str, cells: u64, width: f32, measure: &dyn Fn(&str) -> f32) -> String {
    let count = format!(" · {} cells", group(cells));
    let full = format!("Hierarchy · {name}{count}");
    if measure(&full) <= width {
        return full;
    }
    let short = format!("{name}{count}");
    if measure(&short) <= width {
        return short;
    }
    let room = (width - measure(&count)).max(0.0);
    format!("{}{count}", middle_cut(name, room, measure))
}

fn ui_num(ui: &mut Ui, text: &str, color: Color32) {
    ui.add(egui::Label::new(RichText::new(text).font(mono(11.0)).color(color)).selectable(false));
}

/// The pager line: what is selected and its actions.
fn pager(ui: &mut Ui, h: &mut Hier) {
    let t = tokens(ui.ctx());
    let n = h.colours.selection.len();
    let cells = group(h.selected_cells());
    let filtering = h.filtering();
    let mut act = 0;
    kit::tree::pager(
        ui,
        |ui| {
            if n == 0 {
                if filtering {
                    ui.label(
                        RichText::new("Enter selects every match")
                            .color(t.text_dim)
                            .size(12.0),
                    );
                } else {
                    ui.label(
                        RichText::new("Nothing selected")
                            .color(t.text_dim)
                            .size(12.0),
                    );
                }
            } else {
                ui.label(
                    RichText::new(format!("{n} selected ·"))
                        .color(t.text)
                        .size(12.0),
                );
                ui.add(egui::Label::new(
                    RichText::new(cells).font(mono(11.0)).color(t.text),
                ));
                ui.label(RichText::new("cells").color(t.text).size(12.0));
            }
        },
        |ui| match n {
            0 => {
                if !filtering {
                    ui.label(
                        RichText::new("Double-click to zoom to a hierarchy")
                            .color(t.text_dim)
                            .size(12.0),
                    );
                }
            }
            1 => {
                if kit::controls::ghost_text_button(ui, "Clear selection", true).clicked() {
                    act = 1;
                }
            }
            _ => {
                if kit::controls::ghost_button(ui, "maximize", "Zoom to", true).clicked() {
                    act = 2;
                }
            }
        },
    );
    match act {
        1 => h.clear_selection(),
        2 => h.zoom_to_selected(),
        _ => {}
    }
}

/// The palette popover of the open node.
/// Drawn from the frame of the app, so that it shows whether or not the dock is open.
pub fn palette(ctx: &egui::Context, h: &mut Hier) {
    let Some(id) = h.palette else { return };
    let Some(n) = h.node(id).cloned() else {
        h.palette = None;
        return;
    };
    let hue = hues(ctx);
    let used = h.used_slots();
    let mut depth = std::mem::take(&mut h.palette_depth);
    let act = kit::tree::palette(
        ctx,
        Pos2::new(h.palette_at[0], h.palette_at[1]),
        PaletteSpec {
            title: &n.name,
            current: h.own_slot(id),
            used: &used,
            children: n.children,
            depth: &mut depth,
            hues: &hue,
        },
    );
    let text = depth.clone();
    h.palette_depth = depth;
    match act {
        PaletteAct::None => return,
        PaletteAct::Pick(s) => h.set_colour(id, s),
        PaletteAct::Clear => h.clear_colour(id),
        PaletteAct::Children => h.colour_children(id),
        PaletteAct::DepthBelow => {
            if !h.colour_depth_below(id, &text) {
                return;
            }
        }
        PaletteAct::ClearBelow => h.clear_below(id),
        PaletteAct::Close => {}
    }
    h.palette = None;
}

/// The dock: head, colour bar, filter bar, tree and pager.
pub fn panel(ui: &mut Ui, c: &mut Connected) {
    let now = c.clock;
    if let Some(reference) = dock(ui, &mut c.hier, now) {
        c.select_ref(&reference);
    }
}

/// The search of instances and nets: a field and the hits. Returns the reference of the hit that
/// was clicked.
fn find_box(ui: &mut Ui, h: &mut Hier, now: f64) -> Option<String> {
    let t = tokens(ui.ctx());
    let mut picked = None;
    egui::Frame::NONE
        .inner_margin(egui::Margin::symmetric(10, 4))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.push_id("hier-find", |ui| {
                ui.horizontal(|ui| {
                    let w = ui.available_width() - 28.0;
                    if kit::layers::filter_field(ui, &mut h.find_text, "Find instance or net", w) {
                        h.find_changed(now);
                    }
                    if kit::controls::icon_button(ui, "x", "Close the search", false, true)
                        .clicked()
                    {
                        h.find_open = false;
                    }
                });
            });
            if h.find_text.trim().is_empty() {
                return;
            }
            if h.hits.is_empty() {
                ui.label(RichText::new("No match yet").color(t.text_dim).size(11.5));
            }
            // The hits in the kit table, as high as its rows (the request asks for at most a
            // dozen): no scroll area of its own.
            let cols = [
                Col::new("Name", Width::Rest),
                Col::new("Kind", Width::Fixed(60.0)),
            ];
            let hits = &h.hits;
            let out = kit::table::table_with(
                ui,
                "hier-hits",
                &cols,
                hits.len(),
                None,
                DENSE_ROW_HEIGHT,
                Opts {
                    natural: true,
                    hover_tint: true,
                    ..Opts::default()
                },
                |i, col, ui| {
                    let hit = &hits[i];
                    if col == 0 {
                        kit::table::name_cell(ui, &hit.name);
                    } else {
                        ui.label(RichText::new(&hit.kind).color(t.text_dim).size(11.5));
                    }
                },
            );
            if let Some(i) = out.clicked {
                picked = Some(hits[i].reference.clone());
            }
        });
    picked
}

/// The dock of a model at `now`. Returns the reference of a search hit that was clicked.
pub fn dock(ui: &mut Ui, h: &mut Hier, now: f64) -> Option<String> {
    h.touch(now);
    head(ui, h);
    let picked = if h.find_open {
        find_box(ui, h, now)
    } else {
        None
    };
    if let Some(e) = h.error.clone() {
        ui.label(RichText::new(e).color(tokens(ui.ctx()).text_dim).size(11.5));
    }
    colour_bar(ui, h);
    filter_bar(ui, h, now);
    let pager_h = 36.0;
    let height = (ui.available_height() - pager_h).max(60.0);
    tree(ui, h, height);
    pager(ui, h);
    picked
}

// ---- Properties ----

/// The text of an area: `72 800 µm²`.
fn area_text(a: f64) -> String {
    format!("{} µm²", group(a.round() as u64))
}

/// A length in µm with one decimal and grouped thousands.
fn um(v: f64) -> String {
    let neg = v < 0.0;
    let whole = v.abs().trunc() as u64;
    let tenth = ((v.abs() - v.abs().trunc()) * 10.0).round() as u64;
    let (whole, tenth) = if tenth == 10 {
        (whole + 1, 0)
    } else {
        (whole, tenth)
    };
    format!("{}{}.{}", if neg { "-" } else { "" }, group(whole), tenth)
}

fn section(ui: &mut Ui, title: &str, right: &str) {
    let t = tokens(ui.ctx());
    ui.add_space(8.0);
    ui.horizontal(|ui| {
        ui.label(RichText::new(title).color(t.text_strong).size(12.0));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.label(RichText::new(right).color(t.text_dim).font(mono(11.0)));
        });
    });
}

/// The Hierarchy card of the Properties dock for the selected hierarchy; false when no hierarchy
/// is selected.
#[allow(
    clippy::too_many_lines,
    reason = "one card: the rows, the timing, the areas, the actions"
)]
pub fn properties(ui: &mut Ui, c: &mut Connected) -> bool {
    if c.hier.colours.selection.is_empty() {
        return false;
    }
    let t = tokens(ui.ctx());
    let hue = hues(ui.ctx());
    let dbu = crate::drc::view::dbu_of(c);
    let Some(d) = c.hier.selected_one().and(c.hier.details.clone()) else {
        ui.horizontal(|ui| {
            ui.label(RichText::new("Hierarchy").strong().color(t.text_strong));
        });
        if c.hier.colours.selection.len() > 1 {
            ui.label(
                RichText::new(format!(
                    "{} hierarchies selected, {} cells",
                    c.hier.colours.selection.len(),
                    group(c.hier.selected_cells())
                ))
                .color(t.text),
            );
        } else {
            ui.weak("Loading the hierarchy...");
        }
        return true;
    };
    let n = &d.node;
    ui.horizontal(|ui| {
        ui.label(RichText::new("Hierarchy").strong().color(t.text_strong));
        ui.label(RichText::new(&n.module).font(mono(11.0)).color(t.text_dim));
    });
    let levels = c.hier.levels().unwrap_or(0);
    let _ = levels;
    let shown = c.hier.colour_of(n.id);
    let colour = match shown {
        Some(s) => {
            let from = c
                .hier
                .node(s.from)
                .map_or_else(String::new, |f| f.name.clone());
            KvValue::Swatch(
                Swatch::Fill(hue[usize::from(s.slot) % 12]),
                if s.own(n.id) {
                    "own colour".to_owned()
                } else {
                    format!("inherited from {from}")
                },
            )
        }
        None => KvValue::Text("none".to_owned()),
    };
    let full = super::shown_path(&n.path);
    let mut rows: Vec<(&str, KvValue)> = vec![
        ("Path", KvValue::Text(full.clone())),
        ("Module", KvValue::Text(n.module.clone())),
        (
            "Depth",
            KvValue::Text(if n.children == 0 {
                format!("{} · leaf module", n.depth)
            } else {
                n.depth.to_string()
            }),
        ),
        ("Cells", KvValue::Text(group(n.cells))),
        ("Macros", KvValue::Text(group(n.macros))),
        (
            "Area",
            KvValue::Text(format!(
                "{} · {}% of the design",
                area_text(n.area),
                kit::tree::share_text(n.share)
            )),
        ),
    ];
    if let Some(b) = n.bbox {
        let (w, h) = (f64::from(b[2] - b[0]) / dbu, f64::from(b[3] - b[1]) / dbu);
        rows.push((
            "Bounding box",
            KvValue::Text(format!("{} × {} µm", um(w), um(h))),
        ));
        rows.push((
            "Origin · µm",
            KvValue::Text(format!(
                "{}, {}",
                um(f64::from(b[0]) / dbu),
                um(f64::from(b[1]) / dbu)
            )),
        ));
    }
    if let Some(u) = n.utilisation {
        rows.push((
            "Utilisation",
            KvValue::Text(format!("{u:.1}% of the bounding box")),
        ));
    }
    rows.push(("Colour", colour));
    let _ = kit::table::key_values_rich(ui, "hier-card", &rows, None);
    // Timing.
    let version = c
        .timing
        .state
        .as_ref()
        .filter(|s| s.state == "ready")
        .and_then(|s| s.version)
        .map_or_else(String::new, |v| format!(" · v{v}"));
    // The timing of the subtree is read only from a ready timer: while timing has not run (or
    // runs, or failed) the section says so, as the status bar chip does, and nothing is asked.
    let timer_word = match c.timing.state.as_ref().map(|s| s.state.as_str()) {
        Some("running") => "running",
        Some("failed" | "unavailable") => "failed",
        _ => "not run",
    };
    match c.hier.slack {
        _ if c.hier.timer.is_none() => {
            section(ui, "Timing in this hierarchy", timer_word);
            let _ = kit::table::key_values(
                ui,
                "hier-timing",
                &[("Worst slack", timer_word), ("Failing", timer_word)],
                None,
            );
        }
        Some((id, Some(s))) if id == n.id => {
            section(ui, "Timing in this hierarchy", &format!("setup{version}"));
            let alert = crate::view_style::overlay_style(ui.ctx()).alert;
            let worst = s.setup.worst.map_or_else(
                || KvValue::Text("none".to_owned()),
                |w| {
                    if w < 0.0 {
                        KvValue::Bad(format!("{:.3} ns", w / 1000.0), String::new())
                    } else {
                        KvValue::Text(format!("{:.3} ns", w / 1000.0))
                    }
                },
            );
            let _ = alert;
            let t_rows = [
                ("Worst slack", worst),
                (
                    "Failing",
                    KvValue::Text(format!(
                        "{} endpoint{} of {}",
                        group(s.setup.failing),
                        if s.setup.failing == 1 { "" } else { "s" },
                        group(s.setup.timed)
                    )),
                ),
            ];
            let _ = kit::table::key_values_rich(ui, "hier-timing", &t_rows, None);
        }
        Some((id, None)) if id == n.id => {
            section(ui, "Timing in this hierarchy", "");
            let _ = kit::table::key_values(ui, "hier-timing", &[("Worst slack", "not run")], None);
        }
        _ => {
            section(ui, "Timing in this hierarchy", "");
            ui.weak("Reading the timing...");
        }
    }
    // Area by function.
    section(ui, "Cell area by function", "µm²");
    let total: f64 = n.by_function.iter().sum();
    let fr = |v: f64| if total > 0.0 { (v / total) as f32 } else { 0.0 };
    let bars = [
        kit::bars::BarRow {
            label: "seq".to_owned(),
            value: group(n.by_function[0].round() as u64),
            fraction: fr(n.by_function[0]),
            color: t.text,
            off: false,
        },
        kit::bars::BarRow {
            label: "comb".to_owned(),
            value: group(n.by_function[2].round() as u64),
            fraction: fr(n.by_function[2]),
            color: t.text,
            off: false,
        },
        kit::bars::BarRow {
            label: "buf".to_owned(),
            value: group(n.by_function[1].round() as u64),
            fraction: fr(n.by_function[1]),
            color: t.text_dim,
            off: true,
        },
    ];
    kit::bars::bar_list(ui, &bars);
    ui.add_space(8.0);
    let (mut zoom, mut colour, mut copy) = (false, None, false);
    ui.horizontal(|ui| {
        if kit::controls::button(ui, Some("maximize"), "Zoom to", true).clicked() {
            zoom = true;
        }
        let r = kit::controls::button(ui, None, "Colour…", true);
        if r.clicked() {
            colour = Some(r.rect.left_bottom());
        }
        if kit::controls::button(ui, Some("copy"), "Copy path", true).clicked() {
            copy = true;
        }
    });
    if zoom {
        c.hier.zoom_to_selected();
    }
    if let Some(at) = colour {
        c.hier.palette = Some(n.id);
        c.hier.palette_at = [at.x, at.y + 4.0];
    }
    if copy {
        ui.ctx().copy_text(full);
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_length_has_one_decimal_and_grouped_thousands() {
        assert_eq!(um(296.44), "296.4");
        assert_eq!(um(1042.64), format!("{}.6", group(1042)));
        assert_eq!(um(9.96), "10.0");
    }

    #[test]
    fn the_characters_the_server_matched_are_marked() {
        let font = egui::FontId::monospace(11.0);
        let job = marked(
            "gen_sram[0]",
            &[4, 5, 6, 7],
            &font,
            Color32::GRAY,
            Color32::WHITE,
            Color32::RED,
        );
        assert_eq!(job.text, "gen_sram[0]");
        assert_eq!(job.sections.len(), 3);
        assert!(
            job.sections[1].format.underline.width > 0.0,
            "the match is underlined"
        );
        assert_eq!(job.sections[1].format.underline.color, Color32::RED);
        assert_ne!(
            job.sections[1].format.background,
            Color32::TRANSPARENT,
            "the match has the soft accent background"
        );
        assert_eq!(job.sections[0].format.background, Color32::TRANSPARENT);
        assert!(job.sections[0].format.underline.width.abs() < f32::EPSILON);
        let none = marked(
            "alu",
            &[],
            &font,
            Color32::GRAY,
            Color32::WHITE,
            Color32::RED,
        );
        assert_eq!(none.sections.len(), 1);
    }

    /// A row cuts its name with a few measurements (a binary search), not one per character, and
    /// gives the cut a search of every length gives.
    #[test]
    fn a_cut_name_takes_a_few_measurements() {
        let name = format!("gen_{}.leaf_i", "x".repeat(200));
        let calls = std::cell::Cell::new(0usize);
        let measure = |s: &str| {
            calls.set(calls.get() + 1);
            s.chars().count() as f32
        };
        let cut = middle_cut(&name, 40.0, &measure);
        assert_eq!(cut.chars().count(), 40, "{cut}");
        assert!(
            cut.ends_with("…leaf_i") && cut.starts_with("gen_x"),
            "{cut}"
        );
        assert!(calls.get() <= 12, "{} measurements", calls.get());
        calls.set(0);
        let (n, m) = fit_instance(
            "ex_stage_i",
            &"m".repeat(300),
            100.0,
            &measure,
            2.0,
            &measure,
        );
        assert_eq!(n, "ex_stage_i");
        assert_eq!(m.map(|m| m.chars().count()), Some(88));
        assert!(calls.get() <= 14, "{} measurements", calls.get());
        assert_eq!(middle_cut("abcdef.ghijkl", 4.0, &measure), "…jkl");
    }

    /// F1: the positions of the server are marked where the characters are on the row, also in a
    /// name cut in its middle or at its end; a cut-out character is not marked.
    #[test]
    fn the_matched_characters_follow_a_cut_name() {
        let full = "gen_cache_wt.i_cache_subsystem";
        assert_eq!(shown_positions(full, full, &[0, 4]), vec![0, 4]);
        // "gen_cache…subsystem": 9 characters, the cut, the last 9.
        let shown = "gen_cache…subsystem";
        assert_eq!(
            shown_positions(full, shown, &[0, 10, 21, 29]),
            vec![0, 10, 18],
            "the head stays, the middle is cut, the tail moves"
        );
        assert_eq!(
            shown_positions("ex_stage", "ex_st…", &[0, 3, 6]),
            vec![0, 3]
        );
        let job = marked(
            "ex_stage_i",
            &[0, 1, 3, 4],
            &egui::FontId::monospace(11.0),
            Color32::GRAY,
            Color32::WHITE,
            Color32::RED,
        );
        let marked_text: Vec<&str> = job
            .sections
            .iter()
            .filter(|s| s.format.underline.width > 0.0)
            .map(|s| &job.text[s.byte_range.start.0..s.byte_range.end.0])
            .collect();
        assert_eq!(marked_text, ["ex", "st"]);
    }

    fn painted_texts(shape: &egui::Shape, out: &mut Vec<(String, f32)>) {
        match shape {
            egui::Shape::Text(t) => {
                let shown: String = t.galley.rows.iter().map(|r| r.text()).collect();
                out.push((shown, t.pos.y));
            }
            egui::Shape::Vec(v) => v.iter().for_each(|s| painted_texts(s, out)),
            _ => {}
        }
    }

    use super::super::wire::{ColourRow, ColourWire, Node};
    use super::super::{Answer, Ask, Reply};

    fn n(
        id: u32,
        name: &str,
        module: &str,
        parent: Option<u32>,
        depth: u32,
        kids: u32,
        cells: u64,
    ) -> Node {
        Node {
            id,
            name: name.to_owned(),
            module: module.to_owned(),
            depth,
            parent,
            children: kids,
            cells,
            macros: if cells > 100_000 { 132 } else { 0 },
            area: cells as f64 * 11.8,
            share: 100.0 * cells as f64 / 412_386.0,
            levels: 7,
            ..Node::default()
        }
    }

    /// The dock at 400 points with the names and the numbers of the hierarchy of a CVA6 core and
    /// an Ibex core: nothing is wider than the dock, and the head, the bars, the table and the pager
    /// all fit a height of 700 points.
    #[test]
    #[allow(
        clippy::too_many_lines,
        clippy::type_complexity,
        reason = "two designs written out as data, one frame loop"
    )]
    fn the_dock_fits_400_points_with_the_names_of_real_designs() {
        let designs: [(&str, &str, &[(&str, &str, u64)]); 2] = [
            (
                "i_cva6",
                "cva6",
                &[
                    (
                        "gen_cache_wt.i_cache_subsystem",
                        "wt_cache_subsystem",
                        62_018,
                    ),
                    ("ex_stage_i", "ex_stage", 168_530),
                    ("issue_stage_i", "issue_stage", 72_840),
                    ("i_frontend", "frontend", 41_260),
                    ("csr_regfile_i", "csr_regfile", 28_930),
                ],
            ),
            (
                "ibex_top",
                "ibex_top",
                &[
                    ("u_ibex_core", "ibex_core", 21_004),
                    (
                        "gen_regfile_ff.register_file_i",
                        "ibex_register_file_ff",
                        9_120,
                    ),
                    (
                        "u_ibex_core.if_stage_i.gen_prefetch_buffer.prefetch_buffer_i",
                        "ibex_prefetch_buffer",
                        1_188,
                    ),
                ],
            ),
        ];
        for (top, module, kids) in designs {
            let ctx = egui::Context::default();
            sc_craft_adapter::theme::install_fonts(&ctx);
            sc_craft_adapter::icons::install(&ctx);
            let mut h = Hier::new("c1");
            let asks = h.tick(0.0);
            h.apply(
                0.1,
                "c1",
                Answer {
                    ask: asks[0].clone(),
                    reply: Reply::Top(Box::new(n(
                        0,
                        top,
                        module,
                        None,
                        0,
                        kids.len() as u32,
                        412_386,
                    ))),
                },
            );
            h.tick(1.0);
            h.apply(
                1.1,
                "c1",
                Answer {
                    ask: Ask::Children {
                        cid: "c1".into(),
                        node: 0,
                        sort: Sort::Area,
                        after: 0,
                    },
                    reply: Reply::Children(
                        kids.iter()
                            .enumerate()
                            .map(|(i, (name, m, cells))| {
                                n(i as u32 + 1, name, m, Some(0), 1, 2, *cells)
                            })
                            .collect(),
                        None,
                    ),
                },
            );
            h.apply(
                1.2,
                "c1",
                Answer {
                    ask: Ask::Colour {
                        cid: "c1".into(),
                        params: serde_json::json!({}),
                    },
                    reply: Reply::Colour(ColourWire {
                        version: 1,
                        digest: "d".into(),
                        colours: vec![ColourRow {
                            node: 1,
                            slot: 4,
                            cells: 9,
                            ..ColourRow::default()
                        }],
                        selection: vec![2],
                        ..ColourWire::default()
                    }),
                },
            );
            let mut width: f32 = 0.0;
            let mut height: f32 = 0.0;
            let mut painted: Vec<(String, f32)> = Vec::new();
            for frame in 0..3 {
                let mut out = ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            Pos2::ZERO,
                            Vec2::new(400.0, 700.0),
                        )),
                        ..Default::default()
                    },
                    |ui| {
                        dock(ui, &mut h, 2.0 + f64::from(frame));
                        width = width.max(ui.min_rect().width());
                        height = ui.min_rect().height();
                    },
                );
                painted.clear();
                for clipped in &out.shapes {
                    painted_texts(&clipped.shape, &mut painted);
                }
                out.textures_delta.clear();
            }
            // The colour bar is one line with Legend at the right edge.
            let y_of = |text: &str| {
                painted
                    .iter()
                    .find_map(|(t, y)| t.contains(text).then_some(*y))
                    .unwrap_or_else(|| panic!("{top}: no `{text}` in {painted:?}"))
            };
            let bar = y_of("Colour by depth");
            for other in ["Apply", "Clear colours", "Legend"] {
                assert!(
                    (y_of(other) - bar).abs() < 4.0,
                    "{top}: `{other}` is on another line than the colour bar"
                );
            }
            // The first child shows its module next to its name.
            let (name, module) = kids
                .iter()
                .find(|k| k.0.len() < 14)
                .map_or(("", ""), |k| (k.0, k.1));
            // With every column shown the module is cut before the name: the name is whole, and
            // what is shown of the module is its start.
            let line = format!("{name}  {module}");
            assert!(
                painted.iter().any(|(t, _)| *t == line
                    || t.strip_suffix('…')
                        .is_some_and(|cut| line.starts_with(cut) && cut.len() > name.len() + 2)),
                "{top}: `{name}` with its module is cut or missing: {painted:?}"
            );
            assert!(width <= 400.5, "{top}: the dock is {width} wide");
            assert!(height <= 700.5, "{top}: the dock is {height} high");
            assert!(
                h.rows().len() > kids.len(),
                "{top}: the top and its children are rows"
            );
        }
    }

    /// The texts of a frame with the rectangle of their glyphs and their clip.
    fn painted_rects(
        shape: &egui::Shape,
        clip: egui::Rect,
        out: &mut Vec<(String, egui::Rect, egui::Rect)>,
    ) {
        match shape {
            egui::Shape::Text(t) => {
                let shown: String = t.galley.rows.iter().map(|r| r.text()).collect();
                out.push((shown, t.galley.mesh_bounds.translate(t.pos.to_vec2()), clip));
            }
            egui::Shape::Vec(v) => v.iter().for_each(|s| painted_rects(s, clip, out)),
            _ => {}
        }
    }

    /// Name, module, cells, macros, area in square microns, share (CVA6, depth 1).
    const CVA6_DEPTH1: [(&str, &str, u64, u64, f64, f64); 10] = [
        (
            "gen_cache_wt.i_cache_subsystem",
            "wt_cache_subsystem",
            32_097,
            36,
            12_198_734.0,
            83.5,
        ),
        ("ex_stage_i", "ex_stage", 148_407, 0, 997_040.0, 6.8),
        ("issue_stage_i", "issue_stage", 65_769, 0, 499_230.0, 3.4),
        ("csr_regfile_i", "csr_regfile", 29_388, 0, 210_851.0, 1.4),
        ("i_frontend", "frontend", 19_049, 0, 187_206.0, 1.3),
        (
            "gen_perf_counter.perf_counters_i",
            "perf_counters",
            3_498,
            0,
            28_450.0,
            0.2,
        ),
        ("id_stage_i", "id_stage", 3_227, 0, 22_934.0, 0.2),
        ("controller_i", "controller", 850, 0, 6_754.0, 0.0),
        ("commit_stage_i", "commit_stage", 673, 0, 3_966.0, 0.0),
        ("i_cva6_rvfi_probes", "cva6_rvfi_probes", 3, 0, 18.0, 0.0),
    ];

    /// The texts the dock paints, `width` points wide and 700 high, with the top of CVA6 and its
    /// children of depth 1: each with the rectangle of its glyphs and its clip.
    #[allow(
        clippy::too_many_lines,
        reason = "the answers of a real design, one frame loop"
    )]
    fn cva6_depth1_painted(width: f32) -> Vec<(String, egui::Rect, egui::Rect)> {
        let kids = CVA6_DEPTH1;
        let node = |id: u32,
                    name: &str,
                    module: &str,
                    parent,
                    depth,
                    children,
                    cells,
                    macros,
                    area,
                    share| Node {
            id,
            name: name.to_owned(),
            module: module.to_owned(),
            depth,
            parent,
            children,
            cells,
            macros,
            area,
            share,
            levels: 11,
            ..Node::default()
        };
        let ctx = egui::Context::default();
        sc_craft_adapter::theme::install_fonts(&ctx);
        sc_craft_adapter::icons::install(&ctx);
        let mut h = Hier::new("c1");
        let asks = h.tick(0.0);
        h.apply(
            0.1,
            "c1",
            Answer {
                ask: asks[0].clone(),
                reply: Reply::Top(Box::new(node(
                    0,
                    "cva6",
                    "cva6",
                    None,
                    0,
                    10,
                    559_656,
                    36,
                    14_610_612.0,
                    100.0,
                ))),
            },
        );
        h.tick(1.0);
        h.apply(
            1.1,
            "c1",
            Answer {
                ask: Ask::Children {
                    cid: "c1".into(),
                    node: 0,
                    sort: Sort::Area,
                    after: 0,
                },
                reply: Reply::Children(
                    kids.iter()
                        .enumerate()
                        .map(|(i, k)| {
                            node(i as u32 + 1, k.0, k.1, Some(0), 1, 2, k.2, k.3, k.4, k.5)
                        })
                        .collect(),
                    None,
                ),
            },
        );
        let mut painted = Vec::new();
        for frame in 0..3 {
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        Pos2::ZERO,
                        Vec2::new(width, 700.0),
                    )),
                    ..Default::default()
                },
                |ui| {
                    dock(ui, &mut h, 2.0 + f64::from(frame));
                },
            );
            painted.clear();
            for clipped in &out.shapes {
                painted_rects(&clipped.shape, clipped.clip_rect, &mut painted);
            }
            out.textures_delta.clear();
        }
        painted
    }

    /// Checks that the CVA6 tree at depth 1 painted in `painted`, `width` points wide, shows all
    /// six columns and cuts no number by its column.
    fn every_column_and_no_number_cut(painted: &[(String, egui::Rect, egui::Rect)], width: f32) {
        let whole = |text: &str| {
            let (_, r, clip) = painted
                .iter()
                .find(|(t, ..)| t == text)
                .unwrap_or_else(|| panic!("`{text}` is not painted whole at {width}: {painted:?}"));
            assert!(
                clip.contains_rect(*r) && r.right() <= width + 0.5,
                "`{text}` is cut at {width}: glyphs {r:?}, clip {clip:?}"
            );
        };
        for title in ["Cells", "Macros", "Area µm²", "%"] {
            whole(title);
        }
        whole(&group(559_656));
        whole(&group(14_610_612));
        for k in &CVA6_DEPTH1 {
            whole(&group(k.2));
            #[allow(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                reason = "test areas"
            )]
            whole(&group(k.4 as u64));
            whole(&kit::tree::share_text(k.5));
        }
        whole(&group(36));
    }

    /// The rows of depth 1 that the mockup's tree shows besides the cache subsystem (view 7a):
    /// their module names are whole at the default width.
    const MOCKUP_ROWS: [&str; 7] = [
        "ex_stage_i",
        "issue_stage_i",
        "csr_regfile_i",
        "i_frontend",
        "id_stage_i",
        "controller_i",
        "commit_stage_i",
    ];

    /// The rows of [`MOCKUP_ROWS`] whose `instance  module` is not painted whole.
    fn cut_mockup_rows(painted: &[(String, egui::Rect, egui::Rect)]) -> Vec<String> {
        MOCKUP_ROWS
            .iter()
            .filter_map(|name| {
                let k = CVA6_DEPTH1.iter().find(|k| k.0 == *name)?;
                let text = format!("{}  {}", k.0, k.1);
                let whole = painted
                    .iter()
                    .any(|(t, r, c)| *t == text && c.contains_rect(*r));
                (!whole).then_some(text)
            })
            .collect()
    }

    /// The painted text that holds the leaf `i_cache_subsystem`.
    fn cache_row(painted: &[(String, egui::Rect, egui::Rect)]) -> String {
        let cut = painted
            .iter()
            .find(|(t, ..)| t.contains("i_cache_subsystem"))
            .unwrap_or_else(|| panic!("the leaf is kept: {painted:?}"));
        assert!(cut.2.contains_rect(cut.1), "{cut:?} is cut by its column");
        cut.0.clone()
    }

    /// The start before the leaf `gen_cache_wt` is shown whole: the mockup form
    /// `gen_cache_wt…i_cache_subsystem` or the whole name, which is as wide in the mono font (the
    /// ellipsis takes the place of the dot).
    fn mockup_form(text: &str) -> bool {
        text == "gen_cache_wt…i_cache_subsystem" || text == "gen_cache_wt.i_cache_subsystem"
    }

    /// W2 (owner ruling): the dock at its default width shows the CVA6 rows of depth 1 in the form
    /// of the mockup: `gen_cache_wt…i_cache_subsystem` (the start before the dot whole and the
    /// leaf) and the module names of the other rows of the mockup whole, with all six columns and
    /// no number cut.
    #[test]
    fn the_dock_at_its_default_width_shows_the_rows_of_depth_1_as_the_mockup() {
        let width = sc_craft_adapter::docking::HIERARCHY_WIDTH;
        let painted = cva6_depth1_painted(width);
        every_column_and_no_number_cut(&painted, width);
        let text = cache_row(&painted);
        assert!(mockup_form(&text), "the mockup form at {width}: {text:?}");
        let cut = cut_mockup_rows(&painted);
        assert!(cut.is_empty(), "rows cut at {width}: {cut:?}");
    }

    /// The dock made narrower (400 points): all six columns and no number cut; the long name falls
    /// back to the cut in its middle that keeps the leaf, with less of its start.
    #[test]
    fn the_tree_at_400_points_shows_every_column_and_cuts_no_number() {
        let painted = cva6_depth1_painted(400.0);
        every_column_and_no_number_cut(&painted, 400.0);
        let text = cache_row(&painted);
        let (head, leaf) = text.split_once('…').expect("a cut in the middle at 400");
        assert_eq!(leaf, "i_cache_subsystem", "the leaf is whole");
        assert!(CVA6_DEPTH1[0].0.starts_with(head), "{head:?}");
        assert!(
            head.len() < "gen_cache_wt".len(),
            "less of the start at 400: {head:?}"
        );
    }

    /// Prints the narrowest dock width (whole points) that shows the rows of depth 1 as the
    /// mockup: run by hand to set `HIERARCHY_WIDTH`.
    #[test]
    #[ignore = "a measurement, run by hand"]
    fn measure_the_default_width_of_the_dock() {
        for w in 400..700 {
            let width = f32::from(u16::try_from(w).unwrap());
            let painted = cva6_depth1_painted(width);
            let text = cache_row(&painted);
            let cut = cut_mockup_rows(&painted);
            if mockup_form(&text) && cut.is_empty() {
                println!("narrowest width: {w}");
                return;
            }
        }
        panic!("no width up to 700");
    }

    /// H7: the head line of Properties keeps the leaf and the count: whole when it fits, then
    /// without `Hierarchy · `, then the name cut in its middle with the count whole.
    #[test]
    fn the_head_of_properties_keeps_the_leaf_and_the_count() {
        let m = |s: &str| s.chars().count() as f32;
        let full = "Hierarchy · ex_stage_i · 148\u{202F}407 cells";
        assert_eq!(head_text("ex_stage_i", 148_407, 60.0, &m), full);
        assert_eq!(
            head_text("ex_stage_i", 148_407, 30.0, &m),
            "ex_stage_i · 148\u{202F}407 cells"
        );
        let long = "gen_cache_wt.i_cache_subsystem";
        let cut = head_text(long, 32_097, 40.0, &m);
        assert!(
            cut.ends_with("…i_cache_subsystem · 32\u{202F}097 cells"),
            "{cut}"
        );
        assert!(m(&cut) <= 40.0, "{cut}");
    }

    #[test]
    fn the_module_is_cut_before_the_instance_and_the_instance_keeps_its_leaf() {
        // One unit per character.
        let m = |s: &str| s.chars().count() as f32;
        let (n, md) = fit_instance("ex_stage_i", "ex_stage", 30.0, &m, 2.0, &m);
        assert_eq!(
            (n.as_str(), md.as_deref()),
            ("ex_stage_i", Some("ex_stage"))
        );
        let (n, md) = fit_instance("ex_stage_i", "ex_stage", 17.0, &m, 2.0, &m);
        assert_eq!((n.as_str(), md.as_deref()), ("ex_stage_i", Some("ex_s…")));
        let (n, md) = fit_instance("ex_stage_i", "ex_stage", 11.0, &m, 2.0, &m);
        assert_eq!((n.as_str(), md), ("ex_stage_i", None));
        let long = "gen_cache_wt.i_cache_subsystem";
        let (n, md) = fit_instance(long, "wt_cache_subsystem", 30.0, &m, 2.0, &m);
        assert_eq!(
            (n.as_str(), md),
            (long, None),
            "the name fits, the module goes"
        );
        let (n, md) = fit_instance(long, "wt_cache_subsystem", 29.0, &m, 2.0, &m);
        assert_eq!((n.as_str(), md), ("gen_cache_w…i_cache_subsystem", None));
        let (n, _) = fit_instance(long, "x", 22.0, &m, 2.0, &m);
        assert_eq!(n, "gen_…i_cache_subsystem");
        assert_eq!(
            middle_cut("gen_cache_wt.i_cache_subsystem", 10.0, &m),
            "…subsystem"
        );
    }

    /// Counts the fills of `zebra` and the texts of a hit in `s`.
    fn walk(s: &egui::Shape, zebra: Color32, fills: &mut usize, names: &mut usize) {
        match s {
            egui::Shape::Rect(r) if r.fill == zebra => *fills += 1,
            egui::Shape::Text(t) if t.galley.job.text.contains("alu_") => *names += 1,
            egui::Shape::Vec(v) => v.iter().for_each(|x| walk(x, zebra, fills, names)),
            _ => {}
        }
    }

    /// The hits of the search are rows of the kit table (the full-row zebra), not buttons in a
    /// scroll area of their own.
    #[test]
    fn the_hits_of_the_search_are_rows_of_the_kit_table() {
        let ctx = egui::Context::default();
        sc_craft_adapter::theme::install_fonts(&ctx);
        sc_craft_adapter::icons::install(&ctx);
        let mut h = Hier::new("c1");
        h.find_open = true;
        h.find_text = "alu".into();
        h.hits = ["u_core/alu_a", "u_core/alu_b", "u_core/alu_c"]
            .iter()
            .map(|n| super::super::wire::Hit {
                kind: "instance".into(),
                name: (*n).to_owned(),
                reference: format!("inst:{n}"),
            })
            .collect();
        let zebra = kit::table::zebra(&tokens(&ctx));
        let mut fills = 0;
        let mut names = 0;
        for _ in 0..2 {
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        Pos2::ZERO,
                        Vec2::new(400.0, 400.0),
                    )),
                    ..Default::default()
                },
                |ui| {
                    let _ = find_box(ui, &mut h, 1.0);
                },
            );
            fills = 0;
            names = 0;
            for c in &out.shapes {
                walk(&c.shape, zebra, &mut fills, &mut names);
            }
            out.textures_delta.clear();
        }
        assert!(names >= 3, "the hits are drawn: {names}");
        assert!(fills >= 1, "the second hit has the zebra of the kit table");
    }
}
