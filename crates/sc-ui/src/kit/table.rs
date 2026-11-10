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
}

/// The height of a data row and of a dense row.
pub const ROW_HEIGHT: f32 = 20.0;
pub const DENSE_ROW_HEIGHT: f32 = 18.0;

/// Shows a table of `rows` rows; `cell(row, column, ui)` fills one cell. Only the visible rows
/// are asked for.
pub fn table(
    ui: &mut Ui,
    id: &str,
    cols: &[Col<'_>],
    rows: usize,
    selected: Option<usize>,
    row_height: f32,
    mut cell: impl FnMut(usize, usize, &mut Ui),
) -> Out {
    let t = tokens(ui.ctx());
    let mut out = Out::default();
    let mut builder = TableBuilder::new(ui)
        .id_salt(id)
        .striped(false)
        .sense(Sense::click())
        .auto_shrink([false, false])
        .cell_layout(Layout::left_to_right(Align::Center));
    for c in cols {
        builder = builder.column(match c.width {
            Width::Fixed(w) => Column::exact(w),
            Width::Rest => Column::remainder().clip(true),
        });
    }
    builder
        .header(ROW_HEIGHT, |mut header| {
            for c in cols {
                header.col(|ui| {
                    let layout = if c.right {
                        Layout::right_to_left(Align::Center)
                    } else {
                        Layout::left_to_right(Align::Center)
                    };
                    ui.with_layout(layout, |ui| {
                        if c.sorted {
                            sort_marker(ui, t.text_dim);
                        }
                        ui.add(
                            egui::Label::new(RichText::new(c.title).size(11.5).color(t.text_dim))
                                .truncate(),
                        );
                    });
                });
            }
        })
        .body(|body| {
            body.rows(row_height, rows, |mut row| {
                let i = row.index();
                row.set_selected(selected == Some(i));
                for (ci, col) in cols.iter().enumerate() {
                    let right = col.right;
                    row.col(|ui| {
                        if right {
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                cell(i, ci, ui);
                            });
                        } else {
                            cell(i, ci, ui);
                        }
                    });
                }
                let r = row.response();
                if r.hovered() {
                    out.hovered = Some(i);
                }
                if r.clicked() {
                    out.clicked = Some(i);
                }
            });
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

/// Fills the cell being drawn (a section header row) with the panel colour of the header.
pub fn section_fill(ui: &Ui) {
    let t = tokens(ui.ctx());
    ui.painter().rect_filled(
        ui.max_rect().expand2(Vec2::new(4.0, 0.0)),
        0.0,
        t.panel_darker,
    );
}

/// A number cell: right aligned data font.
pub fn num_cell(ui: &mut Ui, text: &str) {
    let t = tokens(ui.ctx());
    ui.label(RichText::new(text).font(mono(11.0)).color(t.text));
}

/// Splits a hierarchical name at its last `/` into the path (with the slash) and the leaf.
#[must_use]
pub fn split_leaf(path: &str) -> (&str, &str) {
    match path.rfind('/') {
        Some(i) => path.split_at(i + 1),
        None => ("", path),
    }
}

/// `path` cut from the left to fit `max_width` as measured by `measure`: the whole text when it
/// fits, else `…` and the longest tail that fits, never shorter than the leaf. The leaf alone
/// is returned when even it does not fit (the caller clips).
pub fn fit_leaf(path: &str, max_width: f32, measure: impl Fn(&str) -> f32) -> String {
    if measure(path) <= max_width {
        return path.to_owned();
    }
    let (_, leaf) = split_leaf(path);
    let starts: Vec<usize> = path.char_indices().map(|(i, _)| i).collect();
    let leaf_start = path.len() - leaf.len();
    // The longest tail first: the first start whose "…" + tail fits.
    for &s in &starts {
        if s > leaf_start {
            break;
        }
        let tail = &path[s..];
        let text = format!("…{tail}");
        if measure(&text) <= max_width || s == leaf_start {
            return text;
        }
    }
    leaf.to_owned()
}

/// A hierarchical name cell: the path dim and the leaf in the text colour, cut from the left.
pub fn name_cell(ui: &mut Ui, path: &str) {
    let t = tokens(ui.ctx());
    let font = mono(11.0);
    let width = ui.available_width();
    let shown = fit_leaf(path, width, |s| {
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
        assert_eq!(fit_leaf("a/b/c", 5.0, m), "a/b/c");
    }

    #[test]
    fn a_long_name_loses_its_head_and_keeps_the_leaf() {
        let p = "i_cva6/ex_stage_i/i_mult/res_q_reg[31]";
        let s = fit_leaf(p, 20.0, m);
        assert!(s.starts_with('…') && s.ends_with("res_q_reg[31]"), "{s}");
        assert!(m(&s) <= 20.0, "{s}");
        // As long as it can be: one more character of the head would not fit.
        let longer = format!("…{}", &p[p.len() - (s.chars().count() - 1 + 1)..]);
        assert!(m(&longer) > 20.0, "{s} vs {longer}");
    }

    #[test]
    fn a_leaf_wider_than_the_cell_is_still_shown_from_its_start() {
        let s = fit_leaf("a/very_long_leaf_name", 4.0, m);
        assert_eq!(s, "…very_long_leaf_name");
        assert_eq!(
            fit_leaf("noslash_longer_than_cell", 3.0, m),
            "…noslash_longer_than_cell"
        );
    }

    #[test]
    fn multibyte_names_are_cut_on_character_boundaries() {
        let s = fit_leaf("é/ü/ö_leaf", 7.0, m);
        assert!(s.is_char_boundary(0) && s.ends_with("ö_leaf"), "{s}");
    }

    #[test]
    fn the_slack_bar_scales_and_clamps() {
        assert!((slack_fraction(-0.7, 1.4) - 0.5).abs() < 1e-6);
        assert!((slack_fraction(0.044, 1.4) - 0.031_428_6).abs() < 1e-5);
        assert!((slack_fraction(-9.0, 1.4) - 1.0).abs() < 1e-6);
        assert!(slack_fraction(1.0, 0.0).abs() < 1e-6);
        assert!(slack_fraction(f64::NAN, 1.0).abs() < 1e-6);
    }
}
