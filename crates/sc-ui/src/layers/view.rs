//! The panel of the Layers tab: it draws [`LayerState`] with the parts of `kit::layers` and
//! `kit::pattern` and hands back what the user did as [`Act`]s, which it applies after the frame
//! has been drawn. The mock-up `view6-layers.html` is the spec.

#![allow(
    clippy::too_many_lines,
    clippy::many_single_char_names,
    reason = "row drawing: one function per row kind, short names for the tokens and the cells"
)]

use egui::{Color32, Pos2, Rect, RichText, Sense, Stroke, Ui, UiBuilder, Vec2};

use super::filter::{self, Shown};
use super::{Col, Count, Fill, GroupId, Item, LayerState, Mods2, SavedPresets, Sub, What};
use crate::kit::axis::group;
use crate::kit::controls::{self, Swatch};
use crate::kit::layers::{self as kl, Pick, Vis};
use crate::kit::pattern::{self, Pattern};
use crate::kit::{mono, tokens};
use crate::model::Connected;

/// What the user did in one frame.
#[derive(Debug, PartialEq)]
pub enum Act {
    Click(String, Col, Mods2),
    Sub(String, usize, Col),
    Group(GroupId, Col),
    Twist(String),
    GroupTwist(GroupId),
    Class(usize),
    Fill(String, Fill),
    Opacity(String, u8),
    Preset(String),
    Save(String),
    Delete(String),
    ShowAll(bool),
    Restore,
    ResetSaved,
    /// The colour of a hierarchy: show it (`true`) or hide it.
    HierVisible(u32, bool),
    /// Every colour of the hierarchy shown or hidden.
    HierAll(bool),
    /// The opacity of the fill of the coloured cells.
    HierOpacity(u8),
    /// The uncoloured cells dimmed (`true`) or as placement.
    HierUncoloured(bool),
    /// The next page of coloured rows.
    HierMore,
}

/// The colours the rows are drawn with.
struct Look {
    style: std::sync::Arc<sc_render::RenderStyle>,
    overlay: crate::view_style::OverlayStyle,
}

impl Look {
    fn place_color(&self, kind: sc_tiles::Kind) -> Color32 {
        self.style
            .object(crate::view_style::placement_role(kind))
            .stroke
            .color
    }

    /// The colour of a row.
    fn color(&self, it: &Item) -> Color32 {
        match &it.what {
            What::Place(k) => self.place_color(*k),
            What::Labels => self.style.object(sc_render::ObjectRole::Text).stroke.color,
            What::Tech(g) => self.style.technology(u32::from(*g)).stroke.color,
            _ => self.overlay.text,
        }
    }
}

/// How a row is drawn in its swatch cell.
enum Sw {
    /// A square with the arrival scale inside (the swatch of the clock tree).
    Grad([Color32; 3]),
    Pat(Pattern, u8, Color32),
    Ctl(Swatch),
}

fn row_swatch(it: &Item, look: &Look) -> Sw {
    let c = look.color(it);
    match &it.what {
        What::Place(k) => Sw::Pat(
            match k {
                sc_tiles::Kind::Rows => Pattern::Row,
                sc_tiles::Kind::Blockages => Pattern::HatchBackward,
                sc_tiles::Kind::Macros | sc_tiles::Kind::IoCells => Pattern::Dots,
                sc_tiles::Kind::Instances => Pattern::Cell,
                _ => Pattern::Solid,
            },
            1,
            c,
        ),
        What::Labels => Sw::Pat(Pattern::Text, 1, c),
        What::Tech(_) => Sw::Pat(
            if it.cut {
                Pattern::Cut
            } else {
                match it.horizontal {
                    Some(false) => Pattern::HatchBackward,
                    Some(true) => Pattern::HatchForward,
                    None => Pattern::Cell,
                }
            },
            it.tier,
            c,
        ),
        What::Drc => Sw::Ctl(Swatch::Mark(look.overlay.alert)),
        What::Path => Sw::Ctl(Swatch::Line(look.overlay.selection)),
        What::ClockTree => Sw::Grad(look.overlay.series.arrival),
        What::FlyLines => Sw::Ctl(Swatch::Line(look.overlay.highlight)),
        What::RouteMap => Sw::Ctl(Swatch::Fill(look.overlay.series.heat[0])),
    }
}

fn kind_swatch(it: &Item, s: &Sub, look: &Look) -> Sw {
    let c = look.color(it);
    match (&it.what, s.kind) {
        (What::Tech(_), Some(sc_tiles::Kind::Pins)) => Sw::Pat(Pattern::Solid, 1, c),
        (What::Tech(_), Some(sc_tiles::Kind::Obstructions)) => Sw::Pat(Pattern::Cross, 1, c),
        (What::Tech(_), Some(sc_tiles::Kind::Vias)) => Sw::Pat(Pattern::Cut, 1, c),
        (What::Tech(_), _) => match row_swatch(it, look) {
            Sw::Pat(p, t, c) if p != Pattern::Cut => Sw::Pat(p, t, c),
            _ => Sw::Pat(Pattern::HatchForward, it.tier, c),
        },
        (What::Labels, _) => Sw::Pat(
            Pattern::Text,
            1,
            if s.name.starts_with("Macro") {
                look.place_color(sc_tiles::Kind::Macros)
            } else {
                c
            },
        ),
        (What::Drc, _) => Sw::Ctl(Swatch::Mark(crate::drc::view::rule_color(
            &look.overlay,
            &s.key,
        ))),
        (What::ClockTree, _) if s.key == "sinks" => {
            Sw::Ctl(Swatch::Fill(look.overlay.series.arrival[2]))
        }
        (What::ClockTree, _) => Sw::Ctl(Swatch::Line(look.overlay.text)),
        (What::RouteMap, _) if s.key == "mode:overflow" => {
            Sw::Ctl(Swatch::Fill(look.overlay.series.heat[1]))
        }
        (What::RouteMap, _) => Sw::Ctl(Swatch::Fill(look.overlay.series.heat[0])),
        _ => Sw::Pat(Pattern::Solid, 1, c),
    }
}

fn draw_sw(ui: &mut Ui, cell: Rect, side: f32, sw: &Sw) {
    match sw {
        Sw::Grad(stops) => {
            let r = Rect::from_center_size(cell.center(), Vec2::splat(side));
            let n = 8u8;
            for k in 0..n {
                let (k, n) = (f32::from(k), f32::from(n));
                let x0 = r.left() + r.width() * k / n;
                let x1 = r.left() + r.width() * (k + 1.0) / n;
                let color = crate::view_style::arrival_color(stops, (k + 0.5) / n);
                ui.painter().rect_filled(
                    Rect::from_min_max(Pos2::new(x0, r.top()), Pos2::new(x1, r.bottom())),
                    0.0,
                    color,
                );
            }
        }
        Sw::Pat(p, tier, c) => {
            let r = Rect::from_center_size(cell.center(), Vec2::splat(side));
            if ui.is_rect_visible(r) {
                pattern::paint(ui, r, *p, *c, *tier);
            }
        }
        Sw::Ctl(s) => {
            let r = Rect::from_center_size(cell.center(), s.size());
            kl::in_cell(ui, r, |ui: &mut Ui| controls::swatch(ui, s));
        }
    }
}

/// A name with the matches of the filter marked, cut to the cell.
fn name_label(
    ui: &mut Ui,
    cell: Rect,
    text: &str,
    terms: &filter::Terms,
    color: Color32,
    mono_font: bool,
) {
    let t = tokens(ui.ctx());
    let font = if mono_font {
        mono(11.5)
    } else {
        egui::FontId::proportional(12.0)
    };
    let mut job = egui::text::LayoutJob::default();
    let normal = egui::TextFormat::simple(font.clone(), color);
    let mark = egui::TextFormat {
        background: t.accent.gamma_multiply(0.16),
        underline: Stroke::new(1.0, t.accent),
        ..egui::TextFormat::simple(font, t.text_strong)
    };
    let mut at = 0;
    for (a, b) in terms.ranges(text) {
        job.append(&text[at..a], 0.0, normal.clone());
        job.append(&text[a..b], 0.0, mark.clone());
        at = b;
    }
    job.append(&text[at..], 0.0, normal);
    ui.scope_builder(
        UiBuilder::new()
            .max_rect(cell)
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
        |ui| {
            ui.add(egui::Label::new(job).truncate().selectable(false))
                .on_hover_text(text);
        },
    );
}

fn count_cell(ui: &Ui, cell: Rect, count: &Count, hidden: bool) {
    let t = tokens(ui.ctx());
    let (text, font, color) = match count {
        Count::None => return,
        Count::N(n) => (
            kl::count_text(*n),
            mono(11.0),
            if hidden { t.text_disabled } else { t.text_dim },
        ),
        Count::NotRun => (
            "not run".to_owned(),
            egui::FontId::proportional(11.5),
            t.text_disabled,
        ),
        Count::Text(s) => (s.clone(), egui::FontId::proportional(11.5), t.text_disabled),
    };
    ui.painter().text(
        Pos2::new(cell.right(), cell.center().y),
        egui::Align2::RIGHT_CENTER,
        text,
        font,
        color,
    );
}

struct Frame<'a> {
    st: &'a LayerState,
    hier: &'a crate::hier::Hier,
    hues: [Color32; 12],
    look: &'a Look,
    terms: &'a filter::Terms,
    wide: bool,
    acts: &'a mut Vec<Act>,
    idx: usize,
}

fn mods(ui: &Ui) -> Mods2 {
    ui.input(|i| Mods2 {
        shift: i.modifiers.shift,
        alt: i.modifiers.alt,
    })
}

fn vis_state(st: &LayerState, it: &Item) -> Vis {
    match &st.solo {
        Some(s) if s.id == it.id => Vis::Solo,
        Some(_) if it.v => Vis::Suspended,
        None if it.v_mixed => Vis::Mixed,
        None if it.v => Vis::On,
        _ => Vis::Off,
    }
}

fn pick_state(st: &LayerState, it: &Item) -> Pick {
    if !it.pick {
        Pick::None
    } else if !st.drawn(it) {
        Pick::Na
    } else if it.s_mixed {
        Pick::Mixed
    } else if it.s {
        Pick::On
    } else {
        Pick::Off
    }
}

fn expandable(it: &Item) -> bool {
    !it.subs.is_empty() || matches!(it.what, What::Tech(_))
}

impl Frame<'_> {
    /// The state of the toggle of the Hierarchy colours group: every colour shown, none, or some.
    fn hier_vis(&self) -> Vis {
        let c = &self.hier.colours;
        if c.colours_total == 0 || c.visible_total == 0 {
            Vis::Off
        } else if c.visible_total == c.colours_total {
            Vis::On
        } else {
            Vis::Mixed
        }
    }

    /// The rows of the Hierarchy colours group: a row per coloured hierarchy in tree order (a toggle,
    /// the colour, the path with its leaf kept, the cells), the cells without a colour, the opacity
    /// of the fill and what happens to the uncoloured cells.
    #[allow(
        clippy::too_many_lines,
        reason = "the rows of one group in the grid of the panel"
    )]
    fn hierarchy(&mut self, ui: &mut Ui) {
        let t = tokens(ui.ctx());
        let hier = self.hier;
        let rows = hier.colour_rows();
        for r in &rows {
            let idx = self.next();
            let rect = kl::row(ui, kl::ROW, idx, false);
            let c = kl::cells(rect, self.wide, 0.0);
            let id = ui.scope_id().with(("hier", r.node));
            let state = if r.hidden { Vis::Off } else { Vis::On };
            if kl::vis_button(ui, c.vis, id.with("vis"), state, "Visible").clicked() {
                self.acts.push(Act::HierVisible(r.node, r.hidden));
            }
            let nested = craft_core::hier_name::has_sep(&r.path);
            let indent = if nested { 14.0 } else { 0.0 };
            let swatch = Rect::from_min_max(
                Pos2::new(c.swatch.min.x + indent, c.swatch.min.y),
                c.swatch.max,
            );
            let sw = Sw::Ctl(controls::Swatch::Fill(self.hues[usize::from(r.slot) % 12]));
            draw_sw_dim(ui, swatch, pattern::SIDE, &sw, r.hidden);
            let name =
                Rect::from_min_max(Pos2::new(c.name.min.x + indent, c.name.min.y), c.name.max);
            let shown = crate::kit::table::fit_name(
                &craft_core::hier_name::rooted(&r.path),
                name.width(),
                |s| {
                    ui.painter()
                        .layout_no_wrap(s.to_owned(), mono(11.0), t.text)
                        .size()
                        .x
                },
            );
            let (dim, bright) = crate::kit::table::split_leaf(&shown);
            let (dim_col, main_col) = if r.hidden {
                (t.text_dim, t.text_dim)
            } else {
                (t.text_dim, t.text)
            };
            let mut x = name.left();
            for (part, col) in [(dim, dim_col), (bright, main_col)] {
                if part.is_empty() {
                    continue;
                }
                let g = ui
                    .painter()
                    .layout_no_wrap(part.to_owned(), mono(11.0), col);
                let w = g.size().x;
                ui.painter()
                    .galley(Pos2::new(x, name.center().y - g.size().y / 2.0), g, col);
                x += w;
            }
            count_cell(ui, c.count, &Count::N(r.cells), r.hidden);
        }
        // More coloured rows than shown: `50 of 604 shown · Show next 50`, a page at a time.
        let total = hier.colours.colours_total as usize;
        if rows.len() < total {
            let idx = self.next();
            let rect = kl::row(ui, kl::ROW, idx, false);
            let c = kl::cells(rect, self.wide, 0.0);
            let text = format!(
                "{} of {} shown",
                group(rows.len() as u64),
                group(total as u64)
            );
            let g = ui
                .painter()
                .layout_no_wrap(text, egui::FontId::proportional(11.5), t.text_dim);
            let at = Pos2::new(c.swatch.min.x, rect.center().y - g.size().y / 2.0);
            let w = g.size().x;
            ui.painter().galley(at, g, t.text_dim);
            let n = (total - rows.len()).min(crate::hier::wire::PAGE as usize);
            let link = Rect::from_min_max(
                Pos2::new(at.x + w + 8.0, rect.top()),
                Pos2::new(c.count.right(), rect.bottom()),
            );
            let clicked = kl::in_cell(ui, link, |ui: &mut Ui| {
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    crate::kit::tree::link(ui, &format!("Show next {n}")).clicked()
                })
                .inner
            });
            if clicked {
                self.acts.push(Act::HierMore);
            }
        }
        // The cells no colour reaches, counted by the server. The segmented control below decides
        // what they look like, so the row has no eye.
        let as_placement = hier.uncoloured == crate::hier::Uncoloured::AsPlacement;
        let idx = self.next();
        let rect = kl::row(ui, kl::ROW, idx, false);
        let c = kl::cells(rect, self.wide, 0.0);
        let sw = Sw::Ctl(controls::Swatch::Outline(t.text_dim));
        draw_sw_dim(ui, c.swatch, pattern::SIDE, &sw, false);
        name_label(ui, c.name, "Uncoloured cells", self.terms, t.text, false);
        count_cell(ui, c.count, &Count::N(hier.colours.uncoloured_cells), false);
        // Fill opacity.
        let idx = self.next();
        let rect = kl::row(ui, kl::ROW, idx, false);
        let c = kl::cells(rect, self.wide, 0.0);
        let label = Rect::from_min_max(
            c.swatch.min,
            Pos2::new(c.swatch.min.x + 76.0, rect.bottom()),
        );
        ui.painter().text(
            Pos2::new(label.left(), label.center().y),
            egui::Align2::LEFT_CENTER,
            "Fill opacity",
            egui::FontId::proportional(11.5),
            t.text_dim,
        );
        let value_w = 34.0;
        let slider = Rect::from_min_max(
            Pos2::new(label.right() + 4.0, rect.top()),
            Pos2::new(c.count.right() - value_w - 4.0, rect.bottom()),
        );
        let mut v = hier.opacity;
        if kl::slider(ui, slider, ui.scope_id().with("hier-opacity"), &mut v) {
            self.acts.push(Act::HierOpacity(v));
        }
        kl::percent(
            ui,
            Rect::from_min_max(
                Pos2::new(slider.right() + 4.0, rect.top()),
                Pos2::new(c.count.right(), rect.bottom()),
            ),
            hier.opacity,
        );
        // What happens to the uncoloured cells: next to its label, or under it when the panel is
        // too narrow for both.
        let idx = self.next();
        let stacked = ui.available_width() < 330.0;
        let rect = kl::row(
            ui,
            if stacked {
                kl::ROW_OPT * 2.0
            } else {
                kl::ROW_OPT
            },
            idx,
            false,
        );
        let c = kl::cells(rect, self.wide, 0.0);
        let label_y = if stacked {
            rect.top() + kl::ROW_OPT / 2.0
        } else {
            rect.center().y
        };
        ui.painter().text(
            Pos2::new(c.swatch.left(), label_y),
            egui::Align2::LEFT_CENTER,
            "Uncoloured",
            egui::FontId::proportional(11.5),
            t.text_dim,
        );
        let seg = if stacked {
            Rect::from_min_max(
                Pos2::new(c.swatch.left(), rect.top() + kl::ROW_OPT),
                Pos2::new(rect.right() - kl::PAD_R, rect.bottom()),
            )
        } else {
            Rect::from_min_max(
                Pos2::new(c.swatch.left() + 80.0, rect.top()),
                Pos2::new(rect.right() - kl::PAD_R, rect.bottom()),
            )
        };
        let mut child = ui.new_child(
            UiBuilder::new()
                .max_rect(seg)
                .layout(egui::Layout::left_to_right(egui::Align::Center)),
        );
        if let Some(i) = kl::toggle_segments(
            &mut child,
            &[("As placement", as_placement), ("Dimmed", !as_placement)],
        ) {
            self.acts.push(Act::HierUncoloured(i == 1));
        }
    }

    fn next(&mut self) -> usize {
        self.idx += 1;
        self.idx - 1
    }

    fn item(&mut self, ui: &mut Ui, it: &Item, forced_open: bool) {
        let t = tokens(ui.ctx());
        let h = if it.cut { kl::ROW_CUT } else { kl::ROW };
        let idx = self.next();
        let rect = kl::row(ui, h, idx, self.st.cur.as_deref() == Some(it.id.as_str()));
        let drawn = self.st.drawn(it);
        let load_w = if !self.wide && it.load.is_some() {
            kl::LOAD_W
        } else {
            0.0
        };
        let c = kl::cells(rect, self.wide, load_w);
        let id = ui.scope_id().with(&it.id);
        if kl::vis_button(
            ui,
            c.vis,
            id.with("vis"),
            vis_state(self.st, it),
            "Visible · Alt-click: solo · Shift-click: range",
        )
        .clicked()
        {
            let m = mods(ui);
            self.acts.push(Act::Click(it.id.clone(), Col::Visible, m));
        }
        let tip = if !it.pick {
            ""
        } else if !drawn {
            "Hidden layers are not selectable"
        } else {
            "Selectable: picking and snapping"
        };
        if kl::pick_button(ui, c.pick, id.with("pick"), pick_state(self.st, it), tip).clicked() {
            self.acts
                .push(Act::Click(it.id.clone(), Col::Selectable, Mods2::default()));
        }
        // The twist stays in the wide variant too (its rows have no detail to open).
        if expandable(it) && !self.st.filtering() {
            if kl::twist(ui, c.twist, id.with("twist"), it.open).clicked() {
                self.acts.push(Act::Twist(it.id.clone()));
            }
        } else if expandable(it) {
            craft_ui_adapter::icons::paint(
                ui,
                if forced_open {
                    "chevron-down"
                } else {
                    "chevron-right"
                },
                Rect::from_center_size(c.twist.center(), Vec2::splat(12.0)),
                t.text_dim,
            );
        }
        let side = if it.cut {
            pattern::SIDE_CUT
        } else {
            pattern::SIDE
        };
        let sw = row_swatch(it, self.look);
        if it.cut {
            // The thin spine between the metals a cut joins.
            let x = c.swatch.center().x;
            ui.painter().vline(
                x,
                rect.top() - 4.0..=rect.bottom() + 4.0,
                Stroke::new(1.0, t.input_border),
            );
        }
        draw_sw_dim(ui, c.swatch, side, &sw, !drawn);
        let solo = self.st.solo.as_ref().is_some_and(|s| s.id == it.id);
        let color = if solo {
            t.text_strong
        } else if drawn {
            t.text
        } else {
            t.text_dim
        };
        name_label(ui, c.name, &it.name, self.terms, color, false);
        if let Some(k) = it.key {
            kl::key_hint(ui, c.key, k, !drawn);
        }
        count_cell(ui, c.count, &it.count, !drawn);
        if !it.tag.is_empty() {
            ui.interact(c.count, id.with("tag"), Sense::hover())
                .on_hover_text(&it.tag);
        }
        if self.wide {
            self.wide_cells(ui, it, &c, &sw);
        } else if let Some(p) = it.load {
            kl::load_cell(ui, c.load, p);
        }
    }

    fn wide_cells(&mut self, ui: &mut Ui, it: &Item, c: &kl::Cells, sw: &Sw) {
        let t = tokens(ui.ctx());
        let id = ui.scope_id().with(&it.id);
        if let What::Tech(_) = it.what {
            if !it.cut {
                let color = self.look.color(it);
                let pat = match sw {
                    Sw::Pat(p, ..) => *p,
                    Sw::Ctl(_) | Sw::Grad(_) => Pattern::HatchForward,
                };
                let mut x = c.fill.left();
                for (n, (p, tip, f)) in [
                    (pat, "Pattern from the scheme", Fill::Pattern),
                    (Pattern::Dense, "Dense dots", Fill::Dots),
                ]
                .into_iter()
                .enumerate()
                {
                    let r = Rect::from_min_size(
                        Pos2::new(x, c.fill.center().y - 9.0),
                        Vec2::new(22.0, 18.0),
                    );
                    if kl::fill_option(
                        ui,
                        id.with(("fill", n)),
                        r,
                        p,
                        color,
                        it.tier,
                        "",
                        it.fill == f,
                        tip,
                    )
                    .clicked()
                    {
                        self.acts.push(Act::Fill(it.id.clone(), f));
                    }
                    x += 25.0;
                }
            }
            let mut v = it.opacity;
            let track = Rect::from_min_max(
                c.opacity.min + Vec2::new(0.0, 0.0),
                Pos2::new(c.opacity.right() - 34.0, c.opacity.max.y),
            );
            if kl::slider(ui, track, id.with("op"), &mut v) {
                self.acts.push(Act::Opacity(it.id.clone(), v));
            }
            kl::percent(ui, c.opacity, it.opacity);
            // The tiles column.
            if let Some(p) = it.load {
                kl::load_cell(ui, c.tiles, p);
            } else if it.cached {
                ui.painter().text(
                    Pos2::new(c.tiles.right(), c.tiles.center().y),
                    egui::Align2::RIGHT_CENTER,
                    "cached",
                    mono(11.0),
                    t.text_dim,
                );
            } else if let Some(b) = it.bytes {
                ui.painter().text(
                    Pos2::new(c.tiles.right(), c.tiles.center().y),
                    egui::Align2::RIGHT_CENTER,
                    kl::bytes_text(b),
                    mono(11.0),
                    t.text_disabled,
                );
                ui.interact(c.tiles, id.with("download"), Sense::hover())
                    .on_hover_text("Download when switched on");
            }
        }
    }

    fn group(&mut self, ui: &mut Ui, g: GroupId, first: bool) {
        let t = tokens(ui.ctx());
        if !first {
            ui.add_space(4.0);
        }
        let idx = self.next();
        let rect = kl::row(ui, kl::ROW_GROUP, idx, false);
        if !first {
            ui.painter()
                .hline(rect.x_range(), rect.top(), Stroke::new(1.0, t.divider));
        }
        let c = kl::cells(rect, self.wide, 0.0);
        let id = ui.scope_id().with(("group", g as u8));
        let grp = self.st.group(g);
        let vs = if g == GroupId::Hierarchy {
            self.hier_vis()
        } else if self.st.solo.is_some() {
            Vis::Suspended
        } else {
            match self.st.tri(g, Col::Visible) {
                super::Tri::On => Vis::On,
                super::Tri::Off => Vis::Off,
                super::Tri::Mixed => Vis::Mixed,
            }
        };
        if kl::vis_button(ui, c.vis, id.with("vis"), vs, "Group visible").clicked() {
            if g == GroupId::Hierarchy {
                self.acts.push(Act::HierAll(vs != Vis::On));
            } else {
                self.acts.push(Act::Group(g, Col::Visible));
            }
        }
        let pickable: Vec<&Item> = grp
            .items
            .iter()
            .filter(|i| i.pick && self.st.drawn(i))
            .collect();
        let ps = if pickable.is_empty() {
            Pick::Na
        } else if pickable.iter().all(|i| i.s) {
            Pick::On
        } else if pickable.iter().any(|i| i.s) {
            Pick::Mixed
        } else {
            Pick::Off
        };
        if g == GroupId::Hierarchy || grp.items.iter().all(|i| !i.pick) {
            // A group of rows that cannot be picked has no pointer.
            let _ = kl::pick_button(ui, c.pick, id.with("pick"), Pick::None, "");
        } else if kl::pick_button(ui, c.pick, id.with("pick"), ps, "Group selectable").clicked() {
            self.acts.push(Act::Group(g, Col::Selectable));
        }
        let open = grp.open || self.st.filtering();
        if kl::twist(ui, c.twist, id.with("twist"), open).clicked() {
            self.acts.push(Act::GroupTwist(g));
        }
        let name = Rect::from_min_max(c.swatch.min, Pos2::new(c.count.left() - 4.0, rect.bottom()));
        let r = ui.interact(name, id.with("name"), Sense::click());
        ui.painter().text(
            Pos2::new(name.left(), name.center().y),
            egui::Align2::LEFT_CENTER,
            g.title(),
            egui::FontId::proportional(12.0),
            t.text_strong,
        );
        if r.clicked() {
            self.acts.push(Act::GroupTwist(g));
        }
        let (shown_n, all_n) = if g == GroupId::Hierarchy {
            (
                self.hier.colours.visible_total as usize,
                self.hier.colours.colours_total as usize,
            )
        } else {
            (
                grp.items.iter().filter(|i| self.st.drawn(i)).count(),
                grp.items.len(),
            )
        };
        if all_n > 0 {
            ui.painter().text(
                Pos2::new(c.count.right(), c.count.center().y),
                egui::Align2::RIGHT_CENTER,
                format!("{shown_n} of {all_n}"),
                mono(11.0),
                t.text_dim,
            );
        }
    }

    fn kind(&mut self, ui: &mut Ui, it: &Item, i: usize) {
        let t = tokens(ui.ctx());
        let s = &it.subs[i];
        let idx = self.next();
        let drawn = self.st.drawn(it) && s.v;
        let rect = kl::row(ui, kl::ROW, idx, false);
        let c = kl::cells(rect, self.wide, 0.0);
        let id = ui.scope_id().with((&it.id, "kind", i));
        let vs = if s.v { Vis::On } else { Vis::Off };
        if kl::vis_button(ui, c.vis, id.with("vis"), vs, "Visible").clicked() {
            self.acts.push(Act::Sub(it.id.clone(), i, Col::Visible));
        }
        let ps = if !s.pick {
            Pick::None
        } else if !drawn {
            Pick::Na
        } else if s.s {
            Pick::On
        } else {
            Pick::Off
        };
        if kl::pick_button(ui, c.pick, id.with("pick"), ps, "Selectable").clicked() {
            self.acts.push(Act::Sub(it.id.clone(), i, Col::Selectable));
        }
        // The tick that joins the kind to its row.
        let m = c.swatch.center();
        ui.painter().add(egui::Shape::line(
            vec![
                Pos2::new(m.x - 1.0, m.y - 9.0),
                Pos2::new(m.x - 1.0, m.y + 1.0),
                Pos2::new(m.x + 5.0, m.y + 1.0),
            ],
            Stroke::new(1.0, t.input_border),
        ));
        // The swatch and the name sit in the name column, as in the mock-up.
        let sw = kind_swatch(it, s, self.look);
        let cell = Rect::from_min_size(c.name.min, Vec2::new(pattern::SIDE_KIND, rect.height()));
        draw_sw_dim(ui, cell, pattern::SIDE_KIND, &sw, !drawn);
        let name = Rect::from_min_max(
            Pos2::new(c.name.left() + pattern::SIDE_KIND + 7.0, rect.top()),
            Pos2::new(c.count.left() - 4.0, rect.bottom()),
        );
        name_label(
            ui,
            name,
            &s.name,
            self.terms,
            if drawn { t.text } else { t.text_dim },
            false,
        );
        count_cell(ui, c.count, &s.count, !drawn);
    }

    fn options(&mut self, ui: &mut Ui, it: &Item) {
        // Fill and opacity are per technology layer.
        if !matches!(it.what, What::Tech(_)) {
            return;
        }
        let t = tokens(ui.ctx());
        let id = ui.scope_id().with((&it.id, "opt"));
        let color = self.look.color(it);
        if !it.cut {
            let idx = self.next();
            let rect = kl::row(ui, kl::ROW_OPT, idx, false);
            let x0 = rect.left() + kl::OPT_INDENT;
            ui.painter().text(
                Pos2::new(x0, rect.center().y),
                egui::Align2::LEFT_CENTER,
                "Fill",
                egui::FontId::proportional(11.5),
                t.text_dim,
            );
            let pat = match row_swatch(it, self.look) {
                Sw::Pat(p, ..) => p,
                Sw::Ctl(_) | Sw::Grad(_) => Pattern::HatchForward,
            };
            let hatch = if it.horizontal == Some(false) {
                "Hatch \\"
            } else {
                "Hatch /"
            };
            let mut x = x0 + 62.0 + 8.0;
            for (n, (p, label, f)) in [
                (pat, hatch, Fill::Pattern),
                (Pattern::Dense, "Dense dots", Fill::Dots),
            ]
            .into_iter()
            .enumerate()
            {
                let w = kl::fill_option_width(ui, label);
                let r =
                    Rect::from_min_size(Pos2::new(x, rect.center().y - 10.0), Vec2::new(w, 20.0));
                if kl::fill_option(
                    ui,
                    id.with(("fill", n)),
                    r,
                    p,
                    color,
                    it.tier,
                    label,
                    it.fill == f,
                    label,
                )
                .clicked()
                {
                    self.acts.push(Act::Fill(it.id.clone(), f));
                }
                x += w + 4.0;
            }
        }
        let idx = self.next();
        let rect = kl::row(ui, kl::ROW_OPT, idx, false);
        let x0 = rect.left() + kl::OPT_INDENT;
        ui.painter().text(
            Pos2::new(x0, rect.center().y),
            egui::Align2::LEFT_CENTER,
            "Opacity",
            egui::FontId::proportional(11.5),
            t.text_dim,
        );
        let left = x0 + 62.0 + 8.0;
        let right = rect.right() - kl::PAD_R;
        let track = Rect::from_min_max(
            Pos2::new(left, rect.top()),
            Pos2::new((right - 38.0).max(left + 40.0), rect.bottom()),
        );
        let mut v = it.opacity;
        if kl::slider(ui, track, id.with("op"), &mut v) {
            self.acts.push(Act::Opacity(it.id.clone(), v));
        }
        kl::percent(
            ui,
            Rect::from_min_max(
                Pos2::new(track.right(), rect.top()),
                Pos2::new(right, rect.bottom()),
            ),
            it.opacity,
        );
    }

    fn classes(&mut self, ui: &mut Ui) {
        // Not a table row: no zebra step.
        let rect = kl::row(ui, 27.0, 0, false);
        let c = self.st.classes;
        let items = [
            ("Signal", c.signal),
            ("Power", c.power),
            ("Obstructions", c.obstructions),
        ];
        let r = Rect::from_min_size(
            Pos2::new(rect.left() + kl::OPT_INDENT, rect.top() + 3.0),
            Vec2::new(rect.width() - kl::OPT_INDENT - 10.0, 20.0),
        );
        let hit = ui
            .scope_builder(UiBuilder::new().max_rect(r), |ui| {
                kl::toggle_segments(ui, &items)
            })
            .inner;
        if let Some(i) = hit {
            self.acts.push(Act::Class(i));
        }
    }

    fn empty(&mut self, ui: &mut Ui, text: &str) {
        let t = tokens(ui.ctx());
        let idx = self.next();
        let w = ui.available_width() - kl::OPT_INDENT - 10.0;
        let galley = ui.painter().layout(
            text.to_owned(),
            egui::FontId::proportional(11.5),
            t.text_dim,
            w.max(40.0),
        );
        let rect = kl::row(ui, galley.size().y + 6.0, idx, false);
        ui.painter().galley(
            Pos2::new(rect.left() + kl::OPT_INDENT, rect.top() + 1.0),
            galley,
            t.text_dim,
        );
    }
}

/// The swatch at half strength: a hidden row is drawn dimmed.
fn dimmed(sw: &Sw) -> Sw {
    let d = |c: Color32| c.gamma_multiply(0.5);
    match sw {
        Sw::Grad(s) => Sw::Grad(s.map(d)),
        Sw::Pat(p, t, c) => Sw::Pat(*p, *t, d(*c)),
        Sw::Ctl(s) => Sw::Ctl(match *s {
            Swatch::Fill(c) => Swatch::Fill(d(c)),
            Swatch::Outline(c) => Swatch::Outline(d(c)),
            Swatch::Cut(c) => Swatch::Cut(d(c)),
            Swatch::Mark(c) => Swatch::Mark(d(c)),
            Swatch::Line(c) => Swatch::Line(d(c)),
            Swatch::Dash(c) => Swatch::Dash(d(c)),
            Swatch::Diamond(c) => Swatch::Diamond(d(c)),
            Swatch::Ramp(a, b) => Swatch::Ramp(d(a), d(b)),
            Swatch::Scale(s) => Swatch::Scale(s.map(d)),
            Swatch::Pattern(g) => Swatch::Pattern(g),
        }),
    }
}

fn draw_sw_dim(ui: &mut Ui, cell: Rect, side: f32, sw: &Sw, dim: bool) {
    if dim {
        draw_sw(ui, cell, side, &dimmed(sw));
    } else {
        draw_sw(ui, cell, side, sw);
    }
}

/// The fill a group of presets row needs when the saved presets cannot be read.
fn head(ui: &mut Ui, c: &mut Connected, presets: &SavedPresets, wide: bool, acts: &mut Vec<Act>) {
    let t = tokens(ui.ctx());
    egui::Frame::NONE
        .inner_margin(egui::Margin {
            left: 10,
            right: 10,
            top: 8,
            bottom: 7,
        })
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing = Vec2::new(4.0, 6.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                let w =
                    (ui.available_width() - crate::view_style::SCHEME_SELECT_WIDTH - 6.0).max(80.0);
                kl::filter_field(ui, &mut c.layers.q, "Filter: met, via, pins", w);
                crate::view_style::scheme_select(ui);
            });
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
                for name in super::presets::BUILTIN {
                    if kl::chip(
                        ui,
                        None,
                        name,
                        c.layers.active_preset() == Some(name),
                        false,
                        true,
                    )
                    .clicked()
                    {
                        acts.push(Act::Preset(name.to_owned()));
                    }
                }
            });
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
                ui.label(RichText::new("Saved").size(11.5).color(t.text_dim));
                if let Some(why) = presets.problem() {
                    ui.label(
                        RichText::new("Saved presets cannot be read")
                            .size(11.5)
                            .color(crate::view_style::alert_color(ui.ctx())),
                    )
                    .on_hover_text(why);
                    if controls::ghost_text_button(ui, "Reset", true)
                        .on_hover_text("Drop the saved presets that cannot be read")
                        .clicked()
                    {
                        acts.push(Act::ResetSaved);
                    }
                } else {
                    for name in presets.names() {
                        let r = kl::chip(
                            ui,
                            Some("bookmark"),
                            name,
                            c.layers.preset.as_deref() == Some(name),
                            false,
                            true,
                        );
                        if r.clicked() {
                            acts.push(Act::Preset(name.to_owned()));
                        }
                        r.context_menu(|ui| {
                            if ui.button("Delete").clicked() {
                                acts.push(Act::Delete(name.to_owned()));
                                ui.close();
                            }
                        });
                    }
                    save_chip(ui, acts);
                }
                if wide {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let q = c.layers.filtering();
                        let n = c.layers.matching().len();
                        if kl::ghost_dim(
                            ui,
                            &if q {
                                format!("Hide {n}")
                            } else {
                                "Hide all".into()
                            },
                        )
                        .clicked()
                        {
                            acts.push(Act::ShowAll(false));
                        }
                        if kl::ghost_dim(
                            ui,
                            &if q {
                                format!("Show {n}")
                            } else {
                                "Show all".into()
                            },
                        )
                        .clicked()
                        {
                            acts.push(Act::ShowAll(true));
                        }
                    });
                }
            });
        });
    controls::rule(ui);
}

/// The Save chip: a click turns it into a name field; Enter saves, Escape cancels.
fn save_chip(ui: &mut Ui, acts: &mut Vec<Act>) {
    let key = ui.scope_id().with("save-name");
    let mut name: Option<String> = ui.data(|d| d.get_temp(key));
    match &mut name {
        None => {
            if kl::chip(ui, Some("plus"), "Save", false, true, true)
                .on_hover_text("Save the current state as a preset")
                .clicked()
            {
                ui.data_mut(|d| d.insert_temp(key, String::new()));
            }
        }
        Some(text) => {
            let r = crate::kit::field::text_field(
                ui,
                key.with("field"),
                text,
                &crate::kit::field::Field {
                    width: 110.0,
                    size: 11.5,
                    hint: "Name",
                    ..crate::kit::field::Field::default()
                },
            )
            .edit;
            r.request_focus();
            let enter = ui.input(|i| i.key_pressed(egui::Key::Enter));
            let esc = ui.input(|i| i.key_pressed(egui::Key::Escape));
            if enter && !text.trim().is_empty() {
                acts.push(Act::Save(text.trim().to_owned()));
                ui.data_mut(|d| d.remove::<String>(key));
            } else if esc || r.lost_focus() {
                ui.data_mut(|d| d.remove::<String>(key));
            } else {
                ui.data_mut(|d| d.insert_temp(key, text.clone()));
            }
        }
    }
}

fn colhead(ui: &mut Ui, st: &LayerState, wide: bool, acts: &mut Vec<Act>) {
    let t = tokens(ui.ctx());
    let (rect, _) = ui.allocate_exact_size(
        Vec2::new(ui.available_width(), kl::ROW_COLS),
        Sense::hover(),
    );
    let c = kl::cells(rect, wide, 0.0);
    craft_ui_adapter::icons::paint(
        ui,
        "eye",
        Rect::from_center_size(c.vis.center(), Vec2::splat(13.0)),
        t.text_dim,
    );
    craft_ui_adapter::icons::paint(
        ui,
        "pointer",
        Rect::from_center_size(c.pick.center(), Vec2::splat(12.0)),
        t.text_dim,
    );
    let q = st.filtering();
    let n = st.matching().len();
    let total: usize = st.groups.iter().map(|g| g.items.len()).sum();
    let font = egui::FontId::proportional(11.5);
    let label = if q {
        format!("{n} of {total} match")
    } else {
        "Layer".to_owned()
    };
    let lab = Rect::from_min_max(
        c.twist.min,
        Pos2::new(
            if wide {
                c.name.right()
            } else {
                c.key.left() - 60.0
            },
            rect.bottom(),
        ),
    );
    ui.painter().text(
        Pos2::new(lab.left() + 16.0, rect.center().y),
        egui::Align2::LEFT_CENTER,
        label,
        font.clone(),
        t.text_dim,
    );
    if wide {
        for (r, text, left) in [
            (c.fill, "Fill", true),
            (c.opacity, "Opacity", true),
            (c.key, "Key", false),
            (c.count, "Shapes", false),
            (c.tiles, "Tiles", false),
        ] {
            let (pos, al) = if left {
                (
                    Pos2::new(r.left(), rect.center().y),
                    egui::Align2::LEFT_CENTER,
                )
            } else {
                (
                    Pos2::new(r.right(), rect.center().y),
                    egui::Align2::RIGHT_CENTER,
                )
            };
            ui.painter().text(pos, al, text, font.clone(), t.text_dim);
        }
    } else {
        let mut right = rect.right() - 10.0;
        let hide = if q {
            format!("Hide {n}")
        } else {
            "Hide all".into()
        };
        let show = if q {
            format!("Show {n}")
        } else {
            "Show all".into()
        };
        for (text, on) in [(hide, false), (show, true)] {
            let w = 14.0
                + ui.painter()
                    .layout_no_wrap(text.clone(), font.clone(), t.text)
                    .size()
                    .x;
            let r = Rect::from_min_size(
                Pos2::new(right - w, rect.center().y - 11.0),
                Vec2::new(w, 22.0),
            );
            if ui
                .scope_builder(UiBuilder::new().max_rect(r), |ui| kl::ghost_dim(ui, &text))
                .inner
                .clicked()
            {
                acts.push(Act::ShowAll(on));
            }
            right -= w + 2.0;
        }
    }
    controls::rule(ui);
}

fn footer(ui: &mut Ui, st: &LayerState) {
    let t = tokens(ui.ctx());
    ui.painter().hline(
        ui.max_rect().x_range(),
        ui.cursor().top(),
        Stroke::new(1.0, t.divider),
    );
    egui::Frame::NONE
        .inner_margin(egui::Margin {
            left: 10,
            right: 10,
            top: 6,
            bottom: 7,
        })
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 3.0;
            // Lines of the height of their text, so the footer keeps the room it is given.
            ui.spacing_mut().interact_size.y = 14.0;
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                ui.label(
                    RichText::new("Alt-click solo · Shift-click range")
                        .size(11.5)
                        .color(t.text_dim),
                );
                let n = st.key_count();
                if n > 0 {
                    ui.label(RichText::new("·").size(11.5).color(t.text_dim));
                    let (r, _) = ui.allocate_exact_size(Vec2::splat(14.0), Sense::hover());
                    kl::key_hint(ui, r, 1, false);
                    ui.label(RichText::new("to").size(11.5).color(t.text_dim));
                    let (r, _) = ui.allocate_exact_size(Vec2::splat(14.0), Sense::hover());
                    kl::key_hint(ui, r, u8::try_from(n).unwrap_or(10), false);
                    ui.label(RichText::new("metals").size(11.5).color(t.text_dim));
                }
            });
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 5.0;
                if st
                    .group(GroupId::Technology)
                    .items
                    .iter()
                    .any(|i| i.load.is_some())
                {
                    let (r, _) = ui.allocate_exact_size(Vec2::splat(8.0), Sense::hover());
                    kl::spinner(ui, r.center(), 3.5, t.text_dim);
                }
                ui.label(RichText::new(tile_summary(st)).size(11.5).color(t.text_dim));
            });
        });
}

/// The tile summary of the footer: what is arriving and what is cached.
#[must_use]
pub fn tile_summary(st: &LayerState) -> String {
    let tech = &st.group(GroupId::Technology).items;
    let loading: Vec<&Item> = tech.iter().filter(|i| i.load.is_some()).collect();
    let cached: Vec<&Item> = tech
        .iter()
        .filter(|i| i.cached && i.load.is_none())
        .collect();
    let mb: u64 = cached.iter().map(|i| i.held).sum();
    let mb = kl::bytes_text(mb);
    if let Some(first) = loading.first() {
        let names: Vec<&str> = loading.iter().map(|i| i.name.as_str()).collect();
        format!(
            "{} tiles {}% · {mb} cached",
            names.join(", "),
            first.load.unwrap_or(0)
        )
    } else if cached.is_empty() {
        "Placement tiles only · nothing to download".to_owned()
    } else {
        format!("{} layers cached · {mb}", cached.len())
    }
}

/// The Layers panel.
pub fn panel(ui: &mut Ui, c: &mut Connected, presets: &mut SavedPresets) {
    // The clock tree row counts the trees: the list of the trees is asked once for each build of
    // the timer. The rule check loads its counts once for each build without the panel.
    c.ctree.want_count(c.clock);
    let wide = ui.available_width() >= kl::WIDE_FROM;
    c.layers.wide = wide;
    let look = Look {
        style: sc_render::style_for(ui.ctx()),
        overlay: crate::view_style::overlay_style(ui.ctx()),
    };
    let mut acts = Vec::new();
    head(ui, c, presets, wide, &mut acts);
    if let Some(s) = c.layers.solo.clone()
        && let Some(name) = c.layers.item(&s.id).map(|i| i.name.clone())
        && kl::solo_banner(ui, &name)
    {
        acts.push(Act::Restore);
    }
    colhead(ui, &c.layers, wide, &mut acts);
    let foot = if wide { 0.0 } else { 46.0 };
    let terms = c.layers.terms();
    let list_h = (ui.available_height() - foot).max(40.0);
    list_area(
        ui, &c.layers, &c.hier, &look, &terms, wide, &mut acts, list_h,
    );
    if !wide {
        footer(ui, &c.layers);
    }
    apply(c, presets, acts);
    c.apply_layers();
}

/// The list of the panel, `height` high: a scroll area with no space between the rows, every
/// group and its rows.
#[allow(
    clippy::too_many_arguments,
    reason = "what a frame of the list draws from"
)]
fn list_area(
    ui: &mut Ui,
    st: &LayerState,
    hier: &crate::hier::Hier,
    look: &Look,
    terms: &filter::Terms,
    wide: bool,
    acts: &mut Vec<Act>,
    height: f32,
) {
    egui::ScrollArea::vertical()
        .id_salt("layers-list")
        .max_height(height)
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing = Vec2::ZERO;
            let mut f = Frame {
                st,
                hier,
                hues: crate::hier::view::hues(ui.ctx()),
                look,
                terms,
                wide,
                acts,
                idx: 0,
            };
            list(ui, &mut f);
        });
}

fn list(ui: &mut Ui, f: &mut Frame<'_>) {
    let shown = f.st.shown();
    let filtering = f.st.filtering();
    let mut first = true;
    for g in GroupId::ALL {
        let rows: Vec<&Shown> = shown.iter().filter(|s| s.group == g).collect();
        if filtering && rows.is_empty() {
            continue;
        }
        f.group(ui, g, first);
        first = false;
        let grp = f.st.group(g);
        if grp.open && !filtering && g == GroupId::Technology {
            f.classes(ui);
        }
        for s in rows {
            let Some(it) = f.st.item(&s.id) else { continue };
            f.item(ui, it, s.forced_open());
            let open = if filtering {
                s.forced_open() || (s.name_match && it.open)
            } else {
                it.open
            };
            if open && !f.wide && expandable(it) {
                let before = ui.cursor().top();
                let bg = ui.painter().add(egui::Shape::Noop);
                let kinds: Vec<usize> = if s.forced_open() {
                    s.kinds.clone()
                } else {
                    (0..it.subs.len()).collect()
                };
                for i in kinds {
                    f.kind(ui, it, i);
                }
                if !filtering {
                    f.options(ui, it);
                }
                let after = ui.cursor().top();
                let t = tokens(ui.ctx());
                let x = ui.max_rect().x_range();
                // The detail block has the darker panel of the mock-up (`panel-2`).
                ui.painter().set(
                    bg,
                    egui::Shape::rect_filled(
                        Rect::from_x_y_ranges(x, before..=after),
                        0.0,
                        t.panel_darker,
                    ),
                );
                ui.painter().hline(x, before, Stroke::new(1.0, t.divider));
                ui.painter().hline(x, after, Stroke::new(1.0, t.divider));
            }
        }
        if g == GroupId::Hierarchy && grp.open && !filtering {
            if f.hier.colours.colours_total == 0 {
                f.empty(
                    ui,
                    "Colour a module in the Hierarchy tab and it is listed here.",
                );
            } else {
                f.hierarchy(ui);
            }
        }
    }
    ui.add_space(10.0);
}

/// Applies what the user did.
fn apply(c: &mut Connected, presets: &mut SavedPresets, acts: Vec<Act>) {
    for a in acts {
        match a {
            Act::Click(id, col, m) => c.layers.click(&id, col, m),
            Act::Sub(id, i, col) => c.layers.click_sub(&id, i, col),
            Act::Group(g, col) => c.layers.click_group(g, col),
            Act::Twist(id) => {
                if let Some(i) = c.layers.item_mut(&id) {
                    i.open = !i.open;
                }
                c.layers.cur = Some(id);
            }
            Act::GroupTwist(g) => c.layers.toggle_open(g),
            Act::Class(i) => {
                let cl = c.layers.classes;
                let (name, on) = [
                    ("signal", cl.signal),
                    ("power", cl.power),
                    ("obstructions", cl.obstructions),
                ][i];
                c.layers.set_class(name, !on);
            }
            Act::Fill(id, f) => c.layers.set_fill(&id, f),
            Act::Opacity(id, v) => c.layers.set_opacity(&id, v),
            Act::Preset(name) => {
                if let Some(notes) = c.layers.apply_preset(&name, presets) {
                    c.output.extend(notes);
                }
            }
            Act::Save(name) => {
                if let Err(e) = presets.save(c.layers.to_saved(&name)) {
                    c.output.push(format!("preset not saved: {e}"));
                } else {
                    c.layers.preset = Some(name);
                }
            }
            Act::Delete(name) => presets.remove(&name),
            Act::ShowAll(on) => c.layers.show_all(on),
            Act::Restore => c.layers.restore(),
            Act::ResetSaved => presets.reset(),
            Act::HierVisible(node, on) => c.hier.set_visible(node, on),
            Act::HierAll(on) => c.hier.set_visible_all(on),
            Act::HierOpacity(v) => c.hier.opacity = v,
            Act::HierMore => c.hier.show_more_colours(),
            Act::HierUncoloured(dimmed) => {
                c.hier.uncoloured = if dimmed {
                    crate::hier::Uncoloured::Dimmed
                } else {
                    crate::hier::Uncoloured::AsPlacement
                };
            }
        }
    }
}

/// The text of the selection slot of the status bar: what is selected, then what the pointer can
/// pick now (`Picks: met2, via2, markers`), always.
#[must_use]
pub fn selection_slot(selected: &str, picks: &[String]) -> String {
    let picks = if picks.is_empty() {
        String::new()
    } else {
        format!("Picks: {}", picks.join(", "))
    };
    match (selected.is_empty(), picks.is_empty()) {
        (true, _) => picks,
        (false, true) => selected.to_owned(),
        (false, false) => format!("{selected} · {picks}"),
    }
}

/// The Tiles chip of the status bar: the layers whose tiles arrive, with the percent of the first
/// (`met3 41%`). `None` when nothing is arriving.
#[must_use]
pub fn status(c: &Connected) -> Option<crate::kit::analysis::AnalysisState> {
    use crate::kit::analysis::{AnalysisState, Progress, Run};
    let tech = &c.layers.group(GroupId::Technology).items;
    let loading: Vec<&Item> = tech.iter().filter(|i| i.load.is_some()).collect();
    let first = loading.first()?;
    Some(AnalysisState::Running(Run {
        step: loading
            .iter()
            .map(|i| i.name.as_str())
            .collect::<Vec<_>>()
            .join(", "),
        elapsed_secs: 0.0,
        progress: Progress::from_fraction(f32::from(first.load.unwrap_or(0)) / 100.0),
        cancellable: false,
    }))
}

#[cfg(test)]
mod hier_rows {
    /// A text on the canvas: the text, its colour, its top and its right edge.
    type Painted = (String, Color32, f32, f32);

    use super::*;
    use crate::hier::wire::{ColourRow, ColourWire};
    use crate::hier::{Answer, Ask, Hier, Reply, Uncoloured};

    fn texts_of(h: &Hier, width: f32) -> (Vec<Painted>, Vec<Act>) {
        let ctx = egui::Context::default();
        craft_ui_adapter::theme::install_fonts(&ctx);
        craft_ui_adapter::icons::install(&ctx);
        let st = LayerState::new(&super::super::Inputs {
            tech: Vec::new(),
            place: Vec::new(),
        });
        let mut acts = Vec::new();
        let mut found = Vec::new();
        for _ in 0..2 {
            found.clear();
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(width, 600.0))),
                    ..Default::default()
                },
                |ui| {
                    let look = Look {
                        style: sc_render::style_for(ui.ctx()),
                        overlay: crate::view_style::overlay_style(ui.ctx()),
                    };
                    let none = filter::Terms::default();
                    let mut f = Frame {
                        st: &st,
                        hier: h,
                        hues: crate::hier::view::hues(ui.ctx()),
                        look: &look,
                        terms: &none,
                        wide: false,
                        acts: &mut acts,
                        idx: 0,
                    };
                    f.hierarchy(ui);
                },
            );
            for clipped in &out.shapes {
                collect(&clipped.shape, &mut found);
            }
            out.textures_delta.clear();
        }
        (found, acts)
    }

    fn collect(shape: &egui::Shape, out: &mut Vec<Painted>) {
        match shape {
            egui::Shape::Text(t) => {
                let color = t
                    .galley
                    .job
                    .sections
                    .first()
                    .map_or(t.fallback_color, |s| s.format.color);
                let color = if color == Color32::PLACEHOLDER {
                    t.fallback_color
                } else {
                    color
                };
                out.push((
                    t.galley.job.text.clone(),
                    color,
                    t.pos.y,
                    t.pos.x + t.galley.size().x,
                ));
            }
            egui::Shape::Vec(v) => v.iter().for_each(|s| collect(s, out)),
            _ => {}
        }
    }

    fn state(h: &mut Hier) {
        let row = |node, path: &str, slot, cells| ColourRow {
            node,
            name: path.rsplit('/').next().unwrap().to_owned(),
            path: path.to_owned(),
            slot,
            cells,
            ..ColourRow::default()
        };
        h.apply(
            0.0,
            "c",
            Answer {
                ask: Ask::Colour {
                    cid: "c".into(),
                    params: serde_json::json!({}),
                },
                reply: Reply::Colour(ColourWire {
                    version: 1,
                    digest: "d".into(),
                    colours: vec![
                        row(1, "ex_stage_i", 0, 168_530),
                        row(2, "ex_stage_i/i_mult", 1, 12_000),
                    ],
                    colours_total: 2,
                    uncoloured_cells: 40_123,
                    ..ColourWire::default()
                }),
            },
        );
    }

    /// N4: more than 500 coloured hierarchies. The header counts are the server's ("600 of 604"),
    /// the group shows a page of rows and "Show next 50", and the rows past the 500 of the state
    /// are asked a page at a time (`after` the last row the state had).
    #[test]
    fn more_than_500_colours_page_in_the_group_with_the_counts_of_the_server() {
        let mut h = Hier::new("c");
        let rows: Vec<ColourRow> = (0..500)
            .map(|i| ColourRow {
                node: i + 1,
                name: format!("m{i}"),
                path: format!("m{i}"),
                slot: u8::try_from(i % 12).unwrap(),
                cells: 10,
                ..ColourRow::default()
            })
            .collect();
        h.apply(
            0.0,
            "c",
            Answer {
                ask: Ask::Colour {
                    cid: "c".into(),
                    params: serde_json::json!({}),
                },
                reply: Reply::Colour(ColourWire {
                    version: 1,
                    digest: "d".into(),
                    colours: rows,
                    colours_total: 604,
                    visible_total: 600,
                    next: Some(500),
                    ..ColourWire::default()
                }),
            },
        );
        let (shapes, _) = shapes_at(&h, 1.0, Pos2::new(-10.0, -10.0));
        let texts: Vec<String> = shapes
            .iter()
            .filter_map(|(s, _)| match s {
                egui::Shape::Text(t) => Some(t.galley.job.text.clone()),
                _ => None,
            })
            .collect();
        assert!(texts.iter().any(|t| t == "600 of 604"), "{texts:?}");
        assert!(texts.iter().any(|t| t == "50 of 604 shown"), "{texts:?}");
        assert!(texts.iter().any(|t| t == "Show next 50"), "{texts:?}");
        assert_eq!(h.colour_rows().len(), 50);
        // The model asks for pages once the top is known.
        let top = h.tick(0.5).remove(0);
        h.apply(
            0.6,
            "c",
            Answer {
                ask: top,
                reply: Reply::Top(Box::default()),
            },
        );
        assert!(
            !h.tick(1.0)
                .iter()
                .any(|a| matches!(a, Ask::ColourPage { .. })),
            "the state holds the rows shown"
        );
        for _ in 0..10 {
            h.show_more_colours();
        }
        let asks = h.tick(2.0);
        assert!(
            asks.contains(&Ask::ColourPage {
                cid: "c".into(),
                after: 500
            }),
            "{asks:?}"
        );
        let page: Vec<ColourRow> = (500..550)
            .map(|i| ColourRow {
                node: i + 1,
                name: format!("m{i}"),
                path: format!("m{i}"),
                ..ColourRow::default()
            })
            .collect();
        h.apply(
            2.1,
            "c",
            Answer {
                ask: Ask::ColourPage {
                    cid: "c".into(),
                    after: 500,
                },
                reply: Reply::Colour(ColourWire {
                    version: 1,
                    colours: page,
                    colours_total: 604,
                    next: Some(550),
                    ..ColourWire::default()
                }),
            },
        );
        let shown = h.colour_rows();
        assert_eq!(shown.len(), 550);
        assert_eq!(shown[549].node, 550);
    }

    #[test]
    fn the_group_shows_the_rows_in_order_with_the_server_counts_and_dimmed_by_default() {
        let mut h = Hier::new("c");
        assert_eq!(h.uncoloured, Uncoloured::Dimmed, "the default is Dimmed");
        state(&mut h);
        let (found, acts) = texts_of(&h, 400.0);
        let at = |needle: &str| found.iter().find(|(t, ..)| t.contains(needle));
        // The path prefix is dimmed and the leaf is not.
        let dim = at("/ex_stage_i/").expect("the prefix of the nested path");
        let leaf = at("i_mult").expect("the leaf of the nested path");
        assert_ne!(dim.1, leaf.1, "prefix and leaf have two colours");
        assert!(at("/").is_some() && at("ex_stage_i").is_some());
        // The rows keep their order: the two colours, the uncoloured cells, the opacity.
        let y = |needle: &str| at(needle).map(|t| t.2).expect(needle);
        assert!(y("ex_stage_i") < y("i_mult"));
        assert!(y("i_mult") < y("Uncoloured cells"));
        assert!(y("Uncoloured cells") < y("Fill opacity"));
        assert!(y("Fill opacity") < y("Dimmed") || at("Dimmed").is_none());
        // The count of the uncoloured cells is the server's number.
        assert!(at("40.1 k").is_some(), "{found:?}");
        assert!(at("169 k").is_some() && at("12.0 k").is_some());
        // Drawing the rows asks for nothing.
        assert_eq!(acts.len(), 0, "drawing the rows asks for nothing");
    }

    #[test]
    fn the_uncoloured_control_fits_a_narrow_panel() {
        let mut h = Hier::new("c");
        state(&mut h);
        for width in [340.0_f32, 300.0, 260.0] {
            let (found, _) = texts_of(&h, width);
            for (t, _, _, right) in &found {
                assert!(
                    *right <= width,
                    "{t:?} ends at {right} in a panel of {width}"
                );
            }
            let seg = found
                .iter()
                .find(|(t, ..)| t.contains("Dimmed"))
                .unwrap_or_else(|| panic!("the control is drawn at {width}: {found:?}"));
            let label = found
                .iter()
                .find(|(t, ..)| t == "Uncoloured")
                .expect("label");
            if width < 330.0 {
                assert!(seg.2 > label.2, "the control is under its label at {width}");
            }
        }
    }

    /// The shapes of `s` with their clip, nested lists flattened.
    fn flat(s: &egui::Shape, clip: Rect, out: &mut Vec<(egui::Shape, Rect)>) {
        match s {
            egui::Shape::Vec(v) => v.iter().for_each(|x| flat(x, clip, out)),
            other => out.push((other.clone(), clip)),
        }
    }

    /// The shapes of the group drawn at `density` with the pointer at `pointer`, in paint order,
    /// each with its clip rectangle.
    fn shapes_at(h: &Hier, density: f32, pointer: Pos2) -> (Vec<(egui::Shape, Rect)>, f32) {
        let ctx = egui::Context::default();
        craft_ui_adapter::theme::install_fonts(&ctx);
        craft_ui_adapter::icons::install(&ctx);
        ctx.set_pixels_per_point(density);
        let st = LayerState::new(&super::super::Inputs {
            tech: Vec::new(),
            place: Vec::new(),
        });
        let mut acts = Vec::new();
        let mut shapes = Vec::new();
        let mut pitch = kl::ROW;
        for _ in 0..3 {
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(400.0, 600.0))),
                    events: vec![egui::Event::PointerMoved(pointer)],
                    ..Default::default()
                },
                |ui| {
                    let look = Look {
                        style: sc_render::style_for(ui.ctx()),
                        overlay: crate::view_style::overlay_style(ui.ctx()),
                    };
                    // The list of the panel itself (its scroll area, its spacing and every group
                    // above the hierarchy colours), under a head of an uneven height.
                    ui.allocate_exact_size(Vec2::new(10.0, 37.3), egui::Sense::hover());
                    pitch = kl::ROW;
                    let none = filter::Terms::default();
                    list_area(ui, &st, h, &look, &none, false, &mut acts, 560.0);
                },
            );
            shapes.clear();
            for c in &out.shapes {
                flat(&c.shape, c.clip_rect, &mut shapes);
            }
            out.textures_delta.clear();
        }
        (shapes, pitch)
    }

    /// The low part of the glyphs of a row (an underscore, the tail of a g) is inside the row and
    /// its clip, and no fill is painted over it: the hover and the zebra are under the text. At
    /// density 1 and 2, the pointer on the row and off it.
    #[test]
    fn the_whole_glyphs_of_a_row_stay_visible_under_the_hover() {
        let mut h = Hier::new("c");
        let row = |node, path: &str, slot, cells| ColourRow {
            node,
            name: path.rsplit('/').next().unwrap().to_owned(),
            path: path.to_owned(),
            slot,
            cells,
            ..ColourRow::default()
        };
        h.apply(
            0.0,
            "c",
            Answer {
                ask: Ask::Colour {
                    cid: "c".into(),
                    params: serde_json::json!({}),
                },
                reply: Reply::Colour(ColourWire {
                    version: 1,
                    digest: "d".into(),
                    colours: vec![
                        row(1, "commit_stage_i", 0, 673),
                        row(2, "csr_regfile_i", 1, 29_388),
                        row(3, "gen_cache_wt_g", 2, 32_097),
                    ],
                    colours_total: 3,
                    ..ColourWire::default()
                }),
            },
        );
        let glyphs_of =
            |t: &egui::epaint::TextShape| t.galley.mesh_bounds.translate(t.pos.to_vec2());
        let low = |t: &egui::epaint::TextShape| {
            t.galley.job.text.contains('_') || t.galley.job.text.contains('g')
        };
        for density in [1.0_f32, 2.0] {
            // The names, with the pointer away.
            let (idle, _) = shapes_at(&h, density, Pos2::new(-10.0, -10.0));
            let names: Vec<Rect> = idle
                .iter()
                .filter_map(|(s, _)| match s {
                    egui::Shape::Text(t) if low(t) && t.galley.job.text.contains("_i") => {
                        Some(glyphs_of(t))
                    }
                    _ => None,
                })
                .collect();
            assert!(names.len() >= 2, "the names are drawn: {names:?}");
            for name in names {
                let pointer = Pos2::new(200.0, name.center().y);
                let (shapes, _) = shapes_at(&h, density, pointer);
                // The row under the pointer: the fills painted there of the height of a row.
                let fills: Vec<(usize, Rect)> = shapes
                    .iter()
                    .enumerate()
                    .filter_map(|(i, (s, _))| match s {
                        egui::Shape::Rect(r)
                            if r.fill.a() > 0
                                && (r.rect.height() - kl::ROW).abs() < 0.01
                                && r.rect.contains(pointer) =>
                        {
                            Some((i, r.rect))
                        }
                        _ => None,
                    })
                    .collect();
                let what = format!("the row at {} at density {density}", pointer.y);
                let (first_fill, row) = *fills
                    .first()
                    .unwrap_or_else(|| panic!("{what} has a hover fill"));
                let (text_at, text) = shapes
                    .iter()
                    .enumerate()
                    .find_map(|(i, (s, clip))| match s {
                        egui::Shape::Text(t) if low(t) && row.contains(glyphs_of(t).center()) => {
                            Some((i, (glyphs_of(t), *clip, t.galley.job.text.clone())))
                        }
                        _ => None,
                    })
                    .unwrap_or_else(|| panic!("{what} has its name"));
                let (glyphs, clip, name_text) = text;
                let what = format!("{name_text:?} in {what}: glyphs {glyphs:?}");
                assert!(
                    fills.iter().all(|(i, _)| *i < text_at),
                    "{what}: the hover fill is painted over the text"
                );
                assert!(first_fill < text_at);
                assert!(row.contains_rect(glyphs), "{what} leave the row {row:?}");
                assert!(clip.contains_rect(glyphs), "{what} leave the clip {clip:?}");
                // No fill painted after the text covers any of it (the next row's zebra included).
                for (later, _) in &shapes[text_at + 1..] {
                    if let egui::Shape::Rect(r) = later
                        && r.fill.a() > 0
                        && r.rect.intersects(glyphs)
                    {
                        panic!("{what} are covered by a fill painted after them: {r:?}");
                    }
                }
            }
        }
    }
}
