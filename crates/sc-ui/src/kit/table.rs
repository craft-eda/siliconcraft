//! Tables on `egui_extras::TableBuilder`: a header row with a sorted marker, rows with a
//! selection, long names cut from the left so the leaf stays visible.

#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss,
    reason = "screen points, small counts and seconds between f32 and f64 are far below the precision limits"
)]

use egui::{Align, Layout, Pos2, Rect, RichText, Sense, Stroke, Ui, Vec2};
use egui_extras::{Column, TableBuilder};

use super::{mono, tokens};
use craft_ui_adapter::theme as tokens_theme;

/// The width of a column.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Width {
    /// Exactly this many points.
    Fixed(f32),
    /// What the fixed columns leave; its text is clipped.
    Rest,
}

/// One column of a table.
#[derive(Clone, Debug, PartialEq)]
pub struct Col<'a> {
    pub title: &'a str,
    pub width: Width,
    /// Numbers: the title and the cells are right aligned.
    pub right: bool,
    /// The table is sorted by this column.
    pub sorted: bool,
}

impl<'a> Col<'a> {
    #[must_use]
    pub fn new(title: &'a str, width: Width) -> Self {
        Self {
            title,
            width,
            right: false,
            sorted: false,
        }
    }
    #[must_use]
    pub fn right(mut self) -> Self {
        self.right = true;
        self
    }
    #[must_use]
    pub fn sorted(mut self) -> Self {
        self.sorted = true;
        self
    }
}

/// What a table reports.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Out {
    /// The row that was clicked.
    pub clicked: Option<usize>,
    /// The row under the pointer.
    pub hovered: Option<usize>,
    /// The row that was double clicked.
    pub double: Option<usize>,
    /// The modifiers held when a row was clicked or double clicked.
    pub mods: egui::Modifiers,
}

/// The height of a data row and of a dense row.
pub const ROW_HEIGHT: f32 = 20.0;
pub const DENSE_ROW_HEIGHT: f32 = 18.0;

/// The least width a column can be dragged to.
pub const MIN_COLUMN: f32 = 24.0;
/// The space between the right edge of a right-aligned column and its text, so the last glyph is
/// never cut by the column.
pub const RIGHT_PAD: f32 = 4.0;

/// What a table does besides showing rows.
#[derive(Clone, Copy, Default)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "independent switches of one table"
)]
pub struct Opts<'a> {
    /// The table is as high as its rows, up to this many; it scrolls past that. `None`: it
    /// takes the room it has.
    pub fit_rows: Option<usize>,
    /// Rows that are one solid band over the whole width (a section header): what the cells
    /// of such a row draw is on top of it.
    pub band: Option<&'a dyn Fn(usize) -> bool>,
    /// No header row: a table of key and value rows.
    pub headerless: bool,
    /// The table is as high as all its rows, with no scroll area of its own: the panel that holds
    /// it scrolls as a whole.
    pub natural: bool,
    /// The rows are not click targets: no pointing hand, no click (a table of figures).
    pub passive: bool,
    /// Rows that are selected besides `selected` (a multiple selection), shaded the same way.
    pub multi: Option<&'a dyn Fn(usize) -> bool>,
    /// The row under the pointer is tinted (a tree).
    pub hover_tint: bool,
    /// The columns have fixed widths: no resize handles, so no vertical rules.
    pub fixed_columns: bool,
    /// The space between two columns (a tree whose columns carry their own padding); `None`: the
    /// item spacing. The cells keep the item spacing for what they hold.
    pub column_gap: Option<f32>,
    /// The height of each row (rows whose text wraps); `None`: every row is `row_height`.
    pub heights: Option<&'a dyn Fn(usize) -> f32>,
}

/// The fill of the selected row of every table: a tint of the text colour, no accent.
#[must_use]
pub fn selected_fill(t: &tokens_theme::Tokens) -> egui::Color32 {
    t.text_dim.gamma_multiply(0.22)
}

/// The fill of every second row of every table: a step towards the dark panel, so a row of a
/// long table can be followed across its columns.
#[must_use]
pub fn zebra(t: &tokens_theme::Tokens) -> egui::Color32 {
    t.panel_darker.gamma_multiply(0.55)
}

/// Shows a table of `rows` rows; `cell(row, column, ui)` fills one cell. Only the visible rows
/// are asked for. Every row is one click target with the pointing hand and its text cannot be
/// selected; the columns can be resized.
pub fn table(
    ui: &mut Ui,
    id: &str,
    cols: &[Col<'_>],
    rows: usize,
    selected: Option<usize>,
    row_height: f32,
    cell: impl FnMut(usize, usize, &mut Ui),
) -> Out {
    table_with(
        ui,
        id,
        cols,
        rows,
        selected,
        row_height,
        Opts::default(),
        cell,
    )
}

/// [`table`] with [`Opts`].
#[allow(
    clippy::too_many_arguments,
    clippy::too_many_lines,
    reason = "one table call; the options are a struct, and the header, the rows and the clicks are one pass"
)]
pub fn table_with(
    ui: &mut Ui,
    id: &str,
    cols: &[Col<'_>],
    rows: usize,
    selected: Option<usize>,
    row_height: f32,
    opts: Opts<'_>,
    mut cell: impl FnMut(usize, usize, &mut Ui),
) -> Out {
    let t = tokens(ui.ctx());
    let mut out = Out::default();
    let spacing = ui.spacing().item_spacing.y;
    let inner_gap = ui.spacing().item_spacing.x;
    if let Some(g) = opts.column_gap {
        ui.spacing_mut().item_spacing.x = g;
    }
    let mut builder = TableBuilder::new(ui)
        .id_salt(id)
        .striped(false)
        .resizable(!opts.fixed_columns)
        .sense(Sense::click())
        .auto_shrink([false, opts.fit_rows.is_some() || opts.natural])
        .cell_layout(Layout::left_to_right(Align::Center));
    if opts.natural {
        builder = builder.vscroll(false);
    } else if let Some(n) = opts.fit_rows {
        // The rows and the space between them: a table that is as high as its rows shows all of
        // them, nothing is cut at the end.
        let each = row_height + spacing;
        builder = builder
            .min_scrolled_height(0.0)
            .max_scroll_height(each * n as f32 + 2.0);
    }
    for c in cols {
        builder = builder.column(match c.width {
            // Fixed columns take their width each frame (a width from the content changes with
            // it); resizable ones start at it and keep what the user drags.
            Width::Fixed(w) if opts.fixed_columns => Column::exact(w).clip(true),
            Width::Fixed(w) => Column::initial(w).at_least(MIN_COLUMN.min(w)).clip(true),
            Width::Rest => Column::remainder().at_least(MIN_COLUMN).clip(true),
        });
    }
    builder
        .header(
            if opts.headerless { 0.0 } else { ROW_HEIGHT },
            |mut header| {
                for c in cols.iter().filter(|_| !opts.headerless) {
                    header.col(|ui| {
                        let layout = if c.right {
                            Layout::right_to_left(Align::Center)
                        } else {
                            Layout::left_to_right(Align::Center)
                        };
                        ui.with_layout(layout, |ui| {
                            if c.right {
                                ui.add_space(RIGHT_PAD);
                            }
                            if c.sorted {
                                sort_marker(ui, t.text_dim);
                            }
                            ui.add(
                                egui::Label::new(
                                    RichText::new(c.title).size(11.5).color(t.text_dim),
                                )
                                .truncate(),
                            );
                        });
                    });
                }
            },
        )
        .body(|body| {
            let each_row = |mut row: egui_extras::TableRow<'_, '_>| {
                let i = row.index();
                // The selected row is shaded below, in the one subtle style of every table.
                let is_selected = selected == Some(i) || opts.multi.is_some_and(|m| m(i));
                let is_band = opts.band.is_some_and(|b| b(i));
                for (ci, col) in cols.iter().enumerate() {
                    let right = col.right;
                    row.col(|ui| {
                        ui.spacing_mut().item_spacing.x = inner_gap;
                        // A row is a click target: its text is not selectable.
                        ui.style_mut().interaction.selectable_labels = false;
                        // The shading of the row is behind each of its cells, whole cell and the
                        // space around it, so it spans the width of the row.
                        let sp = ui.spacing().item_spacing;
                        let band_rect = ui.max_rect().expand2(sp * 0.5);
                        let hovered = opts.hover_tint
                            && !is_selected
                            && ui.input(|inp| inp.pointer.hover_pos()).is_some_and(|p| {
                                band_rect.y_range().contains(p.y)
                                    && ui.clip_rect().x_range().contains(p.x)
                            });
                        if is_band || is_selected || hovered || i % 2 == 1 {
                            ui.painter().rect_filled(
                                band_rect,
                                0.0,
                                if is_band {
                                    t.panel_darker
                                } else if is_selected {
                                    selected_fill(&t)
                                } else if hovered {
                                    t.hover
                                } else {
                                    zebra(&t)
                                },
                            );
                        }
                        if right {
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                ui.add_space(RIGHT_PAD);
                                cell(i, ci, ui);
                            });
                        } else {
                            cell(i, ci, ui);
                        }
                    });
                }
                let r = row.response();
                if !opts.passive && r.hovered() {
                    out.hovered = Some(i);
                    r.ctx.set_cursor_icon(egui::CursorIcon::PointingHand);
                }
                if !opts.passive && r.clicked() {
                    out.clicked = Some(i);
                }
                if !opts.passive && r.double_clicked() {
                    out.double = Some(i);
                }
                if !opts.passive && (r.clicked() || r.double_clicked()) {
                    out.mods = r.ctx.input(|inp| inp.modifiers);
                }
            };
            match opts.heights {
                Some(h) => body.heterogeneous_rows((0..rows).map(h), each_row),
                None => body.rows(row_height, rows, each_row),
            }
        });
    out
}

fn sort_marker(ui: &mut Ui, color: egui::Color32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(8.0, 8.0), Sense::hover());
    let c = rect.center();
    ui.painter().add(egui::Shape::convex_polygon(
        vec![
            c + Vec2::new(-3.5, -2.0),
            c + Vec2::new(3.5, -2.0),
            c + Vec2::new(0.0, 3.0),
        ],
        color,
        Stroke::NONE,
    ));
}

/// The value of a row of a key and value table: text, text after a swatch, or a value that is
/// out of its limit (in the alert colour) and the text after it.
#[derive(Clone, Debug, PartialEq)]
pub enum KvValue {
    /// Text in the data font.
    Text(String),
    /// A swatch and text.
    Swatch(super::controls::Swatch, String),
    /// A value out of its limit and the rest of the line: `0.118` `of 0.140 µm required`.
    Bad(String, String),
}

impl KvValue {
    /// The whole text, for the tooltip.
    #[must_use]
    pub fn text(&self) -> String {
        match self {
            KvValue::Text(t) | KvValue::Swatch(_, t) => t.clone(),
            KvValue::Bad(a, b) => format!("{a} {b}"),
        }
    }
}

/// A table of key and value rows: the key in a column of its own, the value right aligned in the
/// data font and cut with its whole text in the tooltip, every second row shaded as in every
/// table. `selected` marks a row the way a selected row of a data table is marked. One component
/// for the cards, the subtree rows and the Properties dock.
pub fn key_values(ui: &mut Ui, id: &str, rows: &[(&str, &str)], selected: Option<usize>) -> Out {
    let rich: Vec<(&str, KvValue)> = rows
        .iter()
        .map(|(k, v)| (*k, KvValue::Text((*v).to_owned())))
        .collect();
    key_values_rich(ui, id, &rich, selected)
}

/// [`key_values`] with values that carry a swatch or a value out of its limit.
pub fn key_values_rich(
    ui: &mut Ui,
    id: &str,
    rows: &[(&str, KvValue)],
    selected: Option<usize>,
) -> Out {
    let t = tokens(ui.ctx());
    let alert = crate::view_style::overlay_style(ui.ctx()).alert;
    let cols = [
        Col::new("", Width::Fixed(KEY_WIDTH)),
        Col::new("", Width::Rest).right(),
    ];
    // A value wider than its column wraps onto more lines (as the `kv` list of the mockup), so no
    // number is cut: the row is as high as its lines.
    let gap = ui.spacing().item_spacing.x;
    let value_w = (ui.available_width() - KEY_WIDTH - 2.0 * gap - RIGHT_PAD).max(MIN_COLUMN);
    let lines: Vec<usize> = rows
        .iter()
        .map(|(_, v)| {
            let (text, room) = match v {
                KvValue::Text(x) => (x.clone(), value_w),
                KvValue::Swatch(_, x) => (x.clone(), value_w - SWATCH_ROOM),
                KvValue::Bad(a, b) => (format!("{a} {b}"), value_w),
            };
            ui.painter()
                .layout(text, mono(11.0), t.text, room.max(MIN_COLUMN))
                .rows
                .len()
                .max(1)
        })
        .collect();
    let heights = |i: usize| {
        DENSE_ROW_HEIGHT + KV_LINE * (lines.get(i).copied().unwrap_or(1).saturating_sub(1)) as f32
    };
    table_with(
        ui,
        id,
        &cols,
        rows.len(),
        selected,
        DENSE_ROW_HEIGHT,
        Opts {
            fit_rows: None,
            band: None,
            natural: true,
            headerless: true,
            passive: true,
            heights: Some(&heights),
            ..Opts::default()
        },
        |i, c, ui| {
            let (k, v) = &rows[i];
            if c == 0 {
                ui.add(egui::Label::new(RichText::new(*k).size(11.5).color(t.text_dim)).truncate());
                return;
            }
            // The cell lays out right to left: the last part first.
            match v {
                KvValue::Text(x) => {
                    ui.add(
                        egui::Label::new(RichText::new(x).font(mono(11.0)).color(t.text)).wrap(),
                    );
                }
                KvValue::Swatch(sw, x) => {
                    ui.add(
                        egui::Label::new(RichText::new(x).font(mono(11.0)).color(t.text)).wrap(),
                    );
                    let _ = super::controls::swatch(ui, sw);
                }
                KvValue::Bad(bad, rest) => {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    ui.add(
                        egui::Label::new(RichText::new(rest).font(mono(11.0)).color(t.text)).wrap(),
                    );
                    ui.label(RichText::new(bad).font(mono(11.0)).color(alert));
                }
            }
        },
    )
}

/// The width of the key column of a key and value table, in points.
pub const KEY_WIDTH: f32 = 104.0;
/// The height of each more line of a value that wraps, in points.
pub const KV_LINE: f32 = 14.0;
/// The room a swatch and its gap take before the text of a value.
const SWATCH_ROOM: f32 = 18.0;

/// A number cell: right aligned data font.
pub fn num_cell(ui: &mut Ui, text: &str) {
    let t = tokens(ui.ctx());
    ui.label(RichText::new(text).font(mono(11.0)).color(t.text));
}

/// Splits a hierarchical name at its last `/` into the path (with the slash) and the leaf.
#[must_use]
pub fn split_leaf(path: &str) -> (&str, &str) {
    let leaf = craft_core::hier_name::split_leaf(path).1;
    path.split_at(path.len() - leaf.len())
}

/// `path` shortened to fit `max_width` as measured by `measure`, by path component: the whole
/// name when it fits, else the first component, `/…/` and as many trailing components as fit;
/// else `…/` and the trailing components; else `…` and the longest tail of the name that fits
/// (at least one character, the caller clips).
pub fn fit_name(path: &str, max_width: f32, measure: impl Fn(&str) -> f32) -> String {
    if measure(path) <= max_width {
        return path.to_owned();
    }
    let parts: Vec<&str> = craft_core::hier_name::split(path).collect();
    let n = parts.len();
    let tail = |k: usize| craft_core::hier_name::join(parts[n - k..].iter().copied());
    if n > 2 {
        for k in (1..=n - 2).rev() {
            let text = craft_core::hier_name::join([parts[0], "…", &tail(k)]);
            if measure(&text) <= max_width {
                return text;
            }
        }
    }
    if n > 1 {
        for k in (1..n).rev() {
            let text = craft_core::hier_name::object("…", &tail(k));
            if measure(&text) <= max_width {
                return text;
            }
        }
    }
    // Not even the last component: its end (and what lies before it, if that still fits).
    let starts: Vec<usize> = path.char_indices().map(|(i, _)| i).collect();
    for &st in &starts {
        let text = format!("…{}", &path[st..]);
        if measure(&text) <= max_width {
            return text;
        }
    }
    let last = starts.last().copied().unwrap_or(0);
    format!("…{}", &path[last..])
}

/// A name as one label cut by path component to the width left, in `font` and `color`, with
/// the whole name as the tooltip.
pub fn name_label(
    ui: &mut Ui,
    name: &str,
    font: egui::FontId,
    color: egui::Color32,
    italics: bool,
) -> egui::Response {
    let width = ui.available_width();
    let shown = fit_name(name, width, |s| {
        ui.painter()
            .layout_no_wrap(s.to_owned(), font.clone(), color)
            .size()
            .x
    });
    let mut text = RichText::new(shown).font(font).color(color);
    if italics {
        text = text.italics();
    }
    ui.add(egui::Label::new(text).truncate())
        .on_hover_text(name)
}

/// A hierarchical name cell: the path dim and the leaf in the text colour, cut from the left.
pub fn name_cell(ui: &mut Ui, path: &str) {
    let t = tokens(ui.ctx());
    let font = mono(11.0);
    let width = ui.available_width();
    let shown = fit_name(path, width, |s| {
        ui.painter()
            .layout_no_wrap(s.to_owned(), font.clone(), t.text)
            .size()
            .x
    });
    let (dir, leaf) = split_leaf(&shown);
    let mut job = egui::text::LayoutJob::default();
    job.append(dir, 0.0, egui::TextFormat::simple(font.clone(), t.text_dim));
    job.append(leaf, 0.0, egui::TextFormat::simple(font, t.text));
    ui.add(egui::Label::new(job).truncate()).on_hover_text(path);
}

/// A cell of several names (the owners of a marker), joined by `, `: each cut by
/// [`fit_name`] to its share of the width and drawn as [`name_cell`] draws one, the path dim and
/// the leaf in the text colour; the whole names in the tooltip.
pub fn names_cell(ui: &mut Ui, names: &[&str]) {
    let t = tokens(ui.ctx());
    let font = mono(11.0);
    let sep = ", ";
    let width = ui.available_width();
    let sep_w = ui
        .painter()
        .layout_no_wrap(sep.to_owned(), font.clone(), t.text)
        .size()
        .x;
    let n = names.len().max(1) as f32;
    let share = ((width - sep_w * (n - 1.0)) / n).max(0.0);
    let mut job = egui::text::LayoutJob::default();
    for (i, name) in names.iter().enumerate() {
        if i > 0 {
            job.append(sep, 0.0, egui::TextFormat::simple(font.clone(), t.text_dim));
        }
        let shown = fit_name(name, share, |s| {
            ui.painter()
                .layout_no_wrap(s.to_owned(), font.clone(), t.text)
                .size()
                .x
        });
        let (dir, leaf) = split_leaf(&shown);
        job.append(dir, 0.0, egui::TextFormat::simple(font.clone(), t.text_dim));
        job.append(leaf, 0.0, egui::TextFormat::simple(font.clone(), t.text));
    }
    ui.add(egui::Label::new(job).truncate())
        .on_hover_text(names.join("\n"));
}

/// The fraction of the bar of a slack cell: `|value| / max`, from 0 to 1; 0 when `max` is not
/// a positive number.
#[must_use]
pub fn slack_fraction(value: f64, max: f64) -> f32 {
    if max.is_nan() || max <= 0.0 || !value.is_finite() {
        return 0.0;
    }
    (value.abs() / max).clamp(0.0, 1.0) as f32
}

/// A slack cell: the value in the data font with a bar behind it, the alert colour when negative.
pub fn slack_cell(ui: &mut Ui, value: f64, max: f64) {
    let t = tokens(ui.ctx());
    let bad = crate::view_style::alert_color(ui.ctx());
    let rect = ui.max_rect();
    let w = slack_fraction(value, max) * rect.width();
    let bar = Rect::from_min_max(
        Pos2::new(rect.right() - w - 6.0, rect.top() + 4.0),
        Pos2::new(rect.right() - 6.0, rect.bottom() - 4.0),
    );
    let color = if value < 0.0 {
        bad.gamma_multiply(0.18)
    } else {
        t.divider
    };
    ui.painter().rect_filled(bar, 1.0, color);
    let text = if value.is_finite() {
        format!("{value:.3}")
    } else {
        "-".to_owned()
    };
    let ink = if value < 0.0 { bad } else { t.text };
    ui.label(RichText::new(text).font(mono(11.0)).color(ink));
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One point per character, "…" included.
    fn m(s: &str) -> f32 {
        s.chars().count() as f32
    }

    #[test]
    fn the_leaf_is_everything_after_the_last_slash() {
        assert_eq!(split_leaf("a/b/c"), ("a/b/", "c"));
        assert_eq!(split_leaf("top"), ("", "top"));
        assert_eq!(split_leaf("a/"), ("a/", ""));
        assert_eq!(split_leaf(""), ("", ""));
    }

    #[test]
    fn a_name_that_fits_is_kept_whole() {
        assert_eq!(fit_name("a/b/c", 5.0, m), "a/b/c");
        assert_eq!(fit_name("", 0.0, m), "");
        assert_eq!(fit_name("top", 3.0, m), "top");
    }

    #[test]
    fn a_long_name_keeps_the_first_and_the_trailing_components() {
        let p = "i_ibex/core/x/g0/Y";
        assert_eq!(fit_name(p, 13.0, m), "i_ibex/…/g0/Y");
        // One more point and the next component comes back.
        assert_eq!(fit_name(p, 15.0, m), "i_ibex/…/x/g0/Y");
        // Less room: the last component only.
        assert_eq!(fit_name(p, 10.0, m), "i_ibex/…/Y");
    }

    #[test]
    fn when_the_head_does_not_fit_the_trailing_components_stay() {
        let p = "i_ibex/core/x/g0/Y";
        assert_eq!(fit_name(p, 6.0, m), "…/g0/Y");
        assert_eq!(fit_name(p, 3.0, m), "…/Y");
        assert_eq!(fit_name("a/b", 2.0, m), "…b");
    }

    #[test]
    fn a_last_component_that_is_too_long_keeps_its_end() {
        assert_eq!(fit_name("i_ibex/core/long_name_g0", 5.0, m), "…e_g0");
        // A name without a separator is cut the same way.
        assert_eq!(fit_name("noslash_longer_than_cell", 6.0, m), "…_cell");
        let one = fit_name("abcdef", 0.0, m);
        assert_eq!(one, "…f", "never empty: the clip is the caller's");
    }

    #[test]
    fn multibyte_names_are_cut_on_character_boundaries() {
        let s = fit_name("é/ü/ö_leaf", 7.0, m);
        assert!(s.ends_with("leaf"), "{s}");
        assert!(m(&s) <= 7.0, "{s}");
    }

    #[test]
    fn the_slack_bar_scales_and_clamps() {
        assert!((slack_fraction(-0.7, 1.4) - 0.5).abs() < 1e-6);
        assert!((slack_fraction(0.044, 1.4) - 0.031_428_6).abs() < 1e-5);
        assert!((slack_fraction(-9.0, 1.4) - 1.0).abs() < 1e-6);
        assert!(slack_fraction(1.0, 0.0).abs() < 1e-6);
        assert!(slack_fraction(f64::NAN, 1.0).abs() < 1e-6);
    }

    thread_local! {
        // A cell was drawn with selectable labels.
        static SELECTABLE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }

    /// Runs the table in a window with the pointer at `at` (moved there a frame earlier);
    /// returns what the table reported, the cursor and the rect of the table.
    fn frame(
        ctx: &egui::Context,
        events: Vec<egui::Event>,
        opts: Opts<'_>,
        rows: usize,
    ) -> (Out, egui::CursorIcon, f32) {
        let mut out = Out::default();
        let mut height = 0.0;
        let mut full = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(400.0, 400.0))),
                events,
                ..Default::default()
            },
            |ui| {
                let cols = [
                    Col::new("Name", Width::Rest),
                    Col::new("N", Width::Fixed(60.0)),
                ];
                let top = ui.cursor().top();
                out = table_with(
                    ui,
                    "t",
                    &cols,
                    rows,
                    None,
                    DENSE_ROW_HEIGHT,
                    opts,
                    |i, c, ui| {
                        if ui.style().interaction.selectable_labels {
                            SELECTABLE.with(|s| s.set(true));
                        }
                        if c == 0 {
                            ui.label(format!("row {i}"));
                        } else {
                            num_cell(ui, "1");
                        }
                    },
                );
                height = ui.min_rect().bottom() - top;
            },
        );
        full.textures_delta.clear();
        assert!(
            !SELECTABLE.with(std::cell::Cell::get),
            "the text of a cell is selectable"
        );
        (out, full.platform_output.cursor_icon, height)
    }

    fn click_at(at: Pos2) -> Vec<Vec<egui::Event>> {
        let b = |pressed| egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        vec![
            vec![egui::Event::PointerMoved(at)],
            vec![b(true)],
            vec![b(false)],
        ]
    }

    #[test]
    fn a_row_is_one_click_target_with_the_pointing_hand_and_no_selectable_text() {
        let mut hovered_rows = 0;
        let mut clicked = None;
        for y in (24..120).step_by(4) {
            let ctx = egui::Context::default();
            let at = Pos2::new(40.0, y as f32);
            let mut last = (Out::default(), egui::CursorIcon::Default, 0.0);
            let _ = frame(&ctx, vec![], Opts::default(), 5);
            for events in click_at(at) {
                last = frame(&ctx, events, Opts::default(), 5);
                clicked = clicked.or(last.0.clicked);
            }
            if last.0.hovered.is_some() {
                hovered_rows += 1;
                // Over the text of a cell, not only over the empty part of the row.
                assert_eq!(last.1, egui::CursorIcon::PointingHand, "y {y}");
            }
        }
        assert!(hovered_rows >= 4, "{hovered_rows} pointer places hit a row");
        assert!(clicked.is_some(), "a click on a row is reported");
    }

    #[test]
    fn a_table_can_be_as_high_as_its_rows() {
        let ctx = egui::Context::default();
        let (_, _, free) = frame(&ctx, vec![], Opts::default(), 3);
        let (_, _, fit3) = frame(
            &ctx,
            vec![],
            Opts {
                fit_rows: Some(6),
                ..Opts::default()
            },
            3,
        );
        let (_, _, fit10) = frame(
            &ctx,
            vec![],
            Opts {
                fit_rows: Some(6),
                ..Opts::default()
            },
            10,
        );
        // Header and three rows, a little room for the frame.
        assert!(fit3 < ROW_HEIGHT + 3.0 * DENSE_ROW_HEIGHT + 12.0, "{fit3}");
        assert!(fit3 > ROW_HEIGHT + 3.0 * DENSE_ROW_HEIGHT - 1.0, "{fit3}");
        // Past the maximum it scrolls and stops growing.
        assert!(
            fit10 < ROW_HEIGHT + 6.0 * (DENSE_ROW_HEIGHT + 4.0) + 12.0,
            "{fit10}"
        );
        assert!(fit10 > fit3);
        // Without the option it takes the room it has.
        assert!(free > fit10, "{free}");
    }

    /// Every table shades every second row with the one zebra colour, and a key and value table
    /// has its keys and values as text, a row each, and no header.
    #[test]
    fn a_key_value_table_is_zebra_shaded_and_the_rows_are_shared_with_data_tables() {
        fn collect(s: &egui::Shape, texts: &mut Vec<String>, fills: &mut Vec<egui::Color32>) {
            match s {
                egui::Shape::Text(t) => texts.push(t.galley.job.text.clone()),
                egui::Shape::Rect(r) => fills.push(r.fill),
                egui::Shape::Vec(v) => v.iter().for_each(|x| collect(x, texts, fills)),
                _ => {}
            }
        }
        let ctx = egui::Context::default();
        let t = tokens(&ctx);
        let (mut texts, mut fills) = (Vec::new(), Vec::new());
        let mut full = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(300.0, 300.0))),
                ..egui::RawInput::default()
            },
            |ui| {
                let rows = [
                    ("Sinks", "1 968"),
                    ("Levels", "5"),
                    ("Root pin", "a/b/c"),
                    ("Skew", "0.334"),
                ];
                let out = key_values(ui, "kv", &rows, None);
                assert_eq!(out, Out::default(), "figures are not click targets");
            },
        );
        full.textures_delta.clear();
        for c in &full.shapes {
            collect(&c.shape, &mut texts, &mut fills);
        }
        for s in [
            "Sinks", "1 968", "Levels", "5", "Root pin", "a/b/c", "Skew", "0.334",
        ] {
            assert!(texts.iter().any(|x| x == s), "{s}: {texts:?}");
        }
        // Rows 1 and 3 (every second) are shaded, with the colour of every table.
        assert_eq!(
            fills.iter().filter(|f| **f == zebra(&t)).count(),
            4,
            "a shade for the key and one for the value of each shaded row: {fills:?}"
        );
    }

    /// The selected row is shaded with the tint of every table, not with an accent, and a table
    /// of key and value rows is as high as all its rows: nothing is cut at the end.
    #[test]
    fn the_selected_row_is_subtle_and_a_key_value_table_shows_all_its_rows() {
        fn fills(s: &egui::Shape, out: &mut Vec<egui::Color32>) {
            match s {
                egui::Shape::Rect(r) => out.push(r.fill),
                egui::Shape::Vec(v) => v.iter().for_each(|x| fills(x, out)),
                _ => {}
            }
        }
        let ctx = egui::Context::default();
        let t = tokens(&ctx);
        let mut used = 0.0;
        let mut full = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(300.0, 400.0))),
                ..egui::RawInput::default()
            },
            |ui| {
                let start = ui.cursor().top();
                let rows: Vec<(&str, &str)> = (0..9).map(|_| ("k", "v")).collect();
                let _ = key_values(ui, "kv-high", &rows, Some(2));
                used = ui.min_rect().bottom() - start;
            },
        );
        full.textures_delta.clear();
        let mut all = Vec::new();
        for c in &full.shapes {
            fills(&c.shape, &mut all);
        }
        assert!(all.contains(&selected_fill(&t)), "{all:?}");
        assert!(!all.contains(&t.accent) && !all.contains(&t.row_selected));
        assert!(
            used >= 9.0 * DENSE_ROW_HEIGHT,
            "{used}: all nine rows are in the height"
        );
    }

    /// The shading of a row spans the key and the value, the whole width of the table, and a
    /// table of key and value rows has no scroll area of its own: with more rows than the screen
    /// holds it is as high as all of them.
    #[test]
    fn the_zebra_spans_the_row_and_a_key_value_table_makes_no_scroll_area() {
        fn rects(s: &egui::Shape, fill: egui::Color32, out: &mut Vec<Rect>) {
            match s {
                egui::Shape::Rect(r) if r.fill == fill => out.push(r.rect),
                egui::Shape::Vec(v) => v.iter().for_each(|x| rects(x, fill, out)),
                _ => {}
            }
        }
        let ctx = egui::Context::default();
        let t = tokens(&ctx);
        let mut used = 0.0;
        let mut width = 0.0;
        let mut full = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(300.0, 200.0))),
                ..egui::RawInput::default()
            },
            |ui| {
                let start = ui.cursor().top();
                let rows: Vec<(&str, &str)> = (0..60).map(|_| ("key", "value")).collect();
                let _ = key_values(ui, "kv-natural", &rows, None);
                used = ui.min_rect().bottom() - start;
                width = ui.available_width();
            },
        );
        full.textures_delta.clear();
        let mut z = Vec::new();
        for c in &full.shapes {
            rects(&c.shape, zebra(&t), &mut z);
        }
        assert_ne!(z.len(), 0);
        // The shading of the rows reaches from the left of the table to its right edge, and
        // the key and the value cells meet: no gap in the middle.
        let left = z.iter().map(Rect::left).fold(f32::MAX, f32::min);
        let right = z.iter().map(Rect::right).fold(f32::MIN, f32::max);
        assert!(
            left <= 8.0 && right >= width - 8.0,
            "{left} .. {right} of {width}"
        );
        let first_row: Vec<&Rect> = z
            .iter()
            .filter(|r| (r.center().y - z[0].center().y).abs() < 1.0)
            .collect();
        assert_eq!(
            first_row.len(),
            2,
            "one shade for the key and one for the value"
        );
        assert!(
            first_row[0].right() >= first_row[1].left() - 1.0
                || first_row[1].right() >= first_row[0].left() - 1.0
        );
        // 60 rows in a 200 point screen: all of them are in the height, there is no scroll area.
        assert!(used >= 60.0 * DENSE_ROW_HEIGHT, "{used}");
    }

    /// A natural table takes its own height and no more: what follows it in a column starts right
    /// under it, not at the bottom of the panel.
    #[test]
    fn a_natural_table_leaves_the_room_under_it_to_what_follows() {
        let ctx = egui::Context::default();
        let mut used = 0.0;
        let mut after = 0.0;
        let mut full = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(300.0, 600.0))),
                ..egui::RawInput::default()
            },
            |ui| {
                let start = ui.cursor().top();
                let _ = key_values(ui, "kv-few", &[("a", "1"), ("b", "2"), ("c", "3")], None);
                used = ui.cursor().top() - start;
                ui.label("what follows");
                after = ui.min_rect().bottom() - start;
            },
        );
        full.textures_delta.clear();
        assert!(
            used < 3.0 * (DENSE_ROW_HEIGHT + 4.0) + 10.0,
            "{used}: not the whole panel"
        );
        assert!(after < used + 40.0, "{after}");
    }

    /// H7: the values of the hierarchy card at the default width of the right dock (300 points)
    /// are shown whole: a value wider than its column wraps onto more lines, no value ends in an
    /// ellipsis, every glyph is inside its clip, and a row that wraps pushes the next one down.
    #[test]
    fn a_long_value_wraps_whole_and_the_next_row_moves_down() {
        fn texts(s: &egui::Shape, clip: Rect, out: &mut Vec<(String, Rect, Rect)>) {
            match s {
                egui::Shape::Text(t) => {
                    let shown: String = t.galley.rows.iter().map(|r| r.text()).collect();
                    out.push((shown, t.galley.mesh_bounds.translate(t.pos.to_vec2()), clip));
                }
                egui::Shape::Vec(v) => v.iter().for_each(|x| texts(x, clip, out)),
                _ => {}
            }
        }
        let rows = [
            ("Path", "/ex_stage_i"),
            ("Area", "997 040 µm² · 6.8% of the design"),
            ("Bounding box", "1 012.4 × 986.2 µm"),
            ("Origin · µm", "1 042.6, 1 188.4"),
            ("Utilisation", "87.3% of the bounding box"),
            ("Cells", "148 407"),
        ];
        for ppp in [1.0, 2.0] {
            let ctx = egui::Context::default();
            craft_ui_adapter::theme::install_fonts(&ctx);
            let mut painted = Vec::new();
            for _ in 0..2 {
                let mut out = ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(300.0, 400.0))),
                        viewports: std::iter::once((
                            egui::ViewportId::ROOT,
                            egui::ViewportInfo {
                                native_pixels_per_point: Some(ppp),
                                ..Default::default()
                            },
                        ))
                        .collect(),
                        ..egui::RawInput::default()
                    },
                    |ui| {
                        let _ = key_values(ui, "kv-wrap", &rows, None);
                    },
                );
                painted.clear();
                for c in &out.shapes {
                    texts(&c.shape, c.clip_rect, &mut painted);
                }
                out.textures_delta.clear();
            }
            let at = |text: &str| {
                painted
                    .iter()
                    .find(|(t, ..)| t == text)
                    .unwrap_or_else(|| panic!("`{text}` is painted whole at {ppp}: {painted:?}"))
                    .clone()
            };
            for (_, v) in &rows {
                let (_, r, clip) = at(v);
                assert!(
                    clip.expand(0.5).contains_rect(r),
                    "`{v}` is cut at {ppp}: glyphs {r:?}, clip {clip:?}"
                );
            }
            assert!(
                painted.iter().all(|(t, ..)| !t.contains('…')),
                "no ellipsis: {painted:?}"
            );
            let (_, area, _) = at(rows[1].1);
            let (_, bbox_key, _) = at("Bounding box");
            assert!(
                area.height() > 20.0,
                "the area wraps onto two lines at {ppp}: {area:?}"
            );
            assert!(
                bbox_key.top() >= area.bottom() - 1.0,
                "the next row is below the wrapped value at {ppp}: {bbox_key:?} {area:?}"
            );
        }
    }
}
