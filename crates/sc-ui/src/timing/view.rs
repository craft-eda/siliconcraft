//! The timing panels and the path on the canvas, composed from the kit. All numbers come from
//! `Timing` and `path`; this file only lays them out and draws them. Nothing here waits for the
//! network: requests are queued on the model and leave through the session threads.

#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss,
    reason = "screen points and counts of rows are far below the precision limits"
)]
#![allow(
    clippy::many_single_char_names,
    clippy::too_many_lines,
    clippy::similar_names,
    reason = "layout and geometry code with short coordinates; one function per panel"
)]

use egui::{Align2, Color32, Pos2, Rect, RichText, Sense, Shape, Stroke, Ui, Vec2};
use sc_craft_adapter::docking::Panel;

use super::path::{self, Row, RowKind, SegKind};
use super::{Check, Timing, bin_label, bin_note};
use crate::kit::analysis::AnalysisState;
use crate::kit::table::{
    Col, DENSE_ROW_HEIGHT, ROW_HEIGHT, Width, name_cell, num_cell, slack_cell,
};
use crate::kit::{self, mono, tokens};
use crate::model::Connected;

/// Below this width the inspector table drops the cell, load, transition and edge columns.
const WIDE: f32 = 520.0;
/// The height of the launch and capture timeline.
const TIMELINE_H: f32 = 76.0;

/// The state of the timer for the chip of the status bar and the headers.
#[must_use]
pub fn status(c: &Connected) -> AnalysisState {
    c.timing.analysis(c.clock)
}

fn bad(ui: &Ui) -> Color32 {
    crate::view_style::alert_color(ui.ctx())
}

/// What a panel shows about the state when there is nothing else to show; true when the body
/// below the header can be drawn.
fn gate(ui: &mut Ui, c: &mut Connected, state: &AnalysisState) -> bool {
    let t = &c.timing;
    match state {
        AnalysisState::Failed(r) | AnalysisState::Unavailable(r) => {
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                ui.add_space(10.0);
                ui.label(&r.line);
            });
            false
        }
        AnalysisState::NotRun if t.held() => {
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                ui.add_space(10.0);
                ui.label("Timing was cancelled.");
            });
            false
        }
        AnalysisState::NotRun | AnalysisState::Running(_) => {
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                ui.add_space(10.0);
                ui.weak("The timer is being built for this view.");
            });
            false
        }
        _ if t.summary.is_some() => true,
        _ => {
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                ui.add_space(10.0);
                ui.weak(t.error.as_deref().unwrap_or("Loading the summary."));
            });
            false
        }
    }
}

/// The panel header with the state chip; `check` adds the setup and hold control. Sends the
/// cancel and the rerun the user asked for.
fn header(ui: &mut Ui, c: &mut Connected, title: &str, info: &[String], check: bool) {
    let state = c.timing.analysis(c.clock);
    let mut at = usize::from(c.timing.check == Check::Hold);
    let mut changed = false;
    let mut rerun = false;
    let show_rerun = matches!(state, AnalysisState::Failed(_))
        || (matches!(state, AnalysisState::NotRun) && c.timing.held());
    let label = if matches!(state, AnalysisState::NotRun) {
        "Run"
    } else {
        "Rerun"
    };
    let out = kit::chip::panel_header(ui, title, Some(&state), info, |ui| {
        if show_rerun && ui.small_button(label).clicked() {
            rerun = true;
        }
        if check && kit::controls::segmented(ui, &["Setup", "Hold"], &mut at).changed() {
            changed = true;
        }
    });
    if changed {
        c.timing
            .set_check(if at == 1 { Check::Hold } else { Check::Setup });
    }
    if out.cancel
        && let Some(a) = c.timing.cancel()
    {
        c.send_timing(a);
    }
    if rerun && let Some(a) = c.timing.rerun() {
        c.send_timing(a);
    }
}

/// `18 626 endpoints · Steiner wires`.
fn summary_info(t: &Timing) -> Vec<String> {
    t.summary.as_ref().map_or_else(Vec::new, |s| {
        let wires = match s.wire_model.as_str() {
            "steiner" => "Steiner wires".to_owned(),
            "none" => "no wire delay".to_owned(),
            other => format!("{other} wires"),
        };
        vec![format!("{} endpoints · {wires}", path::group(s.endpoints))]
    })
}

fn touch(ui: &Ui, c: &mut Connected) {
    if !c.timing.visible(c.clock) {
        // The first frame of a panel that was away: the model sees it on the next one.
        ui.ctx().request_repaint();
    }
    c.timing.touch(c.clock);
}

fn figure(ui: &mut Ui, text: &str, failing: bool) {
    if failing {
        ui.label(RichText::new(text).font(mono(11.0)).color(bad(ui)));
    } else {
        num_cell(ui, text);
    }
}

fn wns(v: Option<f64>) -> String {
    v.map_or_else(|| "-".to_owned(), path::ns)
}

/// The summary strip: one row per capture clock and one for the whole design.
fn strip(ui: &mut Ui, c: &mut Connected) {
    let Some(s) = c.timing.summary.clone() else {
        return;
    };
    let total = |check: &str| s.checks.iter().find(|x| x.check == check);
    let cols = [
        Col::new("Clock", Width::Rest),
        Col::new("Period", Width::Fixed(70.0)).right(),
        Col::new("Setup WNS", Width::Fixed(84.0)).right(),
        Col::new("TNS", Width::Fixed(84.0)).right(),
        Col::new("Failing", Width::Fixed(104.0)).right(),
        Col::new("Hold WNS", Width::Fixed(84.0)).right(),
        Col::new("TNS", Width::Fixed(84.0)).right(),
        Col::new("Failing", Width::Fixed(104.0)).right(),
    ];
    let rows = s.clocks.len() + 1;
    let selected = if c.timing.filter.clock.is_empty() {
        Some(s.clocks.len())
    } else {
        s.clocks
            .iter()
            .position(|k| k.name == c.timing.filter.clock)
    };
    let height = ROW_HEIGHT * (rows.min(4) as f32 + 1.0) + 2.0;
    let dim = tokens(ui.ctx()).text_dim;
    let mut clicked = None;
    ui.allocate_ui(Vec2::new(ui.available_width(), height), |ui| {
        let out = kit::table::table(
            ui,
            "timing-strip",
            &cols,
            rows,
            selected,
            DENSE_ROW_HEIGHT,
            |row, col, ui| {
                let (name, period, setup, hold, timed) = if row < s.clocks.len() {
                    let k = &s.clocks[row];
                    (
                        k.name.clone(),
                        k.period,
                        (k.setup.wns, k.setup.tns, k.setup.failing),
                        (k.hold.wns, k.hold.tns, k.hold.failing),
                        None,
                    )
                } else {
                    let a = total("setup");
                    let b = total("hold");
                    (
                        "all clocks".to_owned(),
                        None,
                        a.map_or((None, 0.0, 0), |x| {
                            (x.total.wns, x.total.tns, x.total.failing)
                        }),
                        b.map_or((None, 0.0, 0), |x| {
                            (x.total.wns, x.total.tns, x.total.failing)
                        }),
                        Some((a.map_or(0, |x| x.timed), b.map_or(0, |x| x.timed))),
                    )
                };
                let of = |failing: u32, timed: Option<u64>, ui: &mut Ui| {
                    let text = match timed {
                        Some(n) => {
                            format!("{} / {}", path::group(u64::from(failing)), path::group(n))
                        }
                        None => path::group(u64::from(failing)),
                    };
                    figure(ui, &text, failing > 0);
                };
                match col {
                    0 => {
                        ui.label(RichText::new(name).font(mono(11.0)));
                    }
                    1 => {
                        let text = period.map_or_else(|| "-".to_owned(), path::ns);
                        ui.label(RichText::new(text).font(mono(11.0)).color(dim));
                    }
                    2 => figure(ui, &wns(setup.0), setup.0.is_some_and(|v| v < 0.0)),
                    3 => figure(ui, &path::ns(setup.1), setup.1 < 0.0),
                    4 => of(setup.2, timed.map(|t| t.0), ui),
                    5 => figure(ui, &wns(hold.0), hold.0.is_some_and(|v| v < 0.0)),
                    6 => figure(ui, &path::ns(hold.1), hold.1 < 0.0),
                    _ => of(hold.2, timed.map(|t| t.1), ui),
                }
            },
        );
        clicked = out.clicked;
    });
    if let Some(i) = clicked {
        if i < s.clocks.len() {
            c.timing.toggle_clock(&s.clocks[i].name.clone());
        } else {
            c.timing.edit.clock.clear();
            c.timing.apply_edit();
        }
    }
}

/// The text fields of the names.
fn filters(ui: &mut Ui, c: &mut Connected) {
    let tok = tokens(ui.ctx());
    let mut apply = false;
    let mut clear = false;
    ui.horizontal(|ui| {
        ui.add_space(8.0);
        for (label, which) in [("from", 0), ("through", 1), ("to", 2)] {
            ui.label(RichText::new(label).color(tok.text_dim).size(11.5));
            let text = match which {
                0 => &mut c.timing.edit.from,
                1 => &mut c.timing.edit.through,
                _ => &mut c.timing.edit.to,
            };
            let r = ui.add(
                egui::TextEdit::singleline(text)
                    .font(mono(11.0))
                    .hint_text("pin name")
                    .desired_width(150.0),
            );
            if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                apply = true;
            }
        }
        if ui.small_button("Apply").clicked() {
            apply = true;
        }
        if ui.small_button("Clear").clicked() {
            clear = true;
        }
        if !c.timing.filter.clock.is_empty() {
            ui.label(
                RichText::new(format!("clock {}", c.timing.filter.clock))
                    .font(mono(11.0))
                    .color(tok.text_dim),
            );
        }
        if let (Some(w), Some(_)) = (c.timing.bin_window(), c.timing.bin) {
            ui.label(RichText::new(format!("bin {} ns", bin_label(&w))).font(mono(11.0)));
        }
        ui.label(
            RichText::new(c.timing.note())
                .color(tok.text_dim)
                .size(11.5),
        );
        if c.timing.more && ui.small_button("Load 100 more").clicked() {
            c.timing.load_more();
        }
    });
    if apply {
        c.timing.apply_edit();
    }
    if clear {
        c.timing.clear_filter();
    }
}

/// The Timing Paths panel (bottom dock).
pub fn paths_panel(ui: &mut Ui, c: &mut Connected) {
    touch(ui, c);
    let state = c.timing.analysis(c.clock);
    let info = summary_info(&c.timing);
    header(ui, c, "Timing Paths", &info, true);
    if !gate(ui, c, &state) {
        return;
    }
    strip(ui, c);
    filters(ui, c);
    if let Some(m) = c.timing.list_failure() {
        let color = bad(ui);
        ui.colored_label(color, m);
    }
    let shown = c.timing.shown();
    let max = shown
        .iter()
        .map(|i| c.timing.rows[*i].slack.abs() / 1000.0)
        .fold(0.0_f64, f64::max);
    let cols = [
        Col::new("Slack ns", Width::Fixed(110.0)).right().sorted(),
        Col::new("Startpoint", Width::Rest),
        Col::new("Endpoint", Width::Rest),
        Col::new("Clocks", Width::Fixed(130.0)),
        Col::new("Depth", Width::Fixed(50.0)).right(),
        Col::new("Delay ns", Width::Fixed(74.0)).right(),
    ];
    let selected = c.timing.position();
    let more_near = std::cell::Cell::new(false);
    let rows = &c.timing.rows;
    let out = kit::table::table(
        ui,
        "timing-paths",
        &cols,
        shown.len(),
        selected,
        ROW_HEIGHT,
        |i, col, ui| {
            let r = &rows[shown[i]];
            if i + 8 >= shown.len() {
                more_near.set(true);
            }
            match col {
                0 => slack_cell(ui, r.slack / 1000.0, max),
                1 => name_cell(ui, &r.startpoint),
                2 => name_cell(ui, &r.endpoint),
                3 => {
                    let l = r.launch_clock.as_deref().unwrap_or("-");
                    let t = r.capture_clock.as_deref().unwrap_or("-");
                    let text = if l == t {
                        l.to_owned()
                    } else {
                        format!("{l} to {t}")
                    };
                    ui.add(egui::Label::new(RichText::new(text).font(mono(11.0))).truncate());
                }
                4 => num_cell(ui, &r.depth.to_string()),
                _ => num_cell(ui, &path::ns(r.delay)),
            }
        },
    );
    let picked = out.clicked.map(|i| rows[shown[i]].id);
    if more_near.get() {
        c.timing.load_more();
    }
    if let Some(id) = picked {
        c.timing.select(id);
        c.timing.raise(Panel::PathInspector);
    }
}

fn toolbar(ui: &mut Ui, c: &mut Connected) {
    let tok = tokens(ui.ctx());
    egui::Frame::NONE
        .inner_margin(egui::Margin::symmetric(8, 3))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                if ui.small_button("Prev").clicked() {
                    c.timing.step(-1);
                }
                let total = c.timing.shown().len();
                let at = c
                    .timing
                    .position()
                    .map_or_else(|| "-".to_owned(), |p| (p + 1).to_string());
                let plus = if c.timing.more { "+" } else { "" };
                ui.label(
                    RichText::new(format!("Path {at} of {}{plus}", path::group(total as u64)))
                        .color(tok.text),
                );
                if ui.small_button("Next").clicked() {
                    c.timing.step(1);
                }
                ui.separator();
                if ui
                    .selectable_label(c.timing.pick, "Select")
                    .on_hover_text("Click a point of the path on the canvas to select it")
                    .clicked()
                {
                    c.timing.pick = !c.timing.pick;
                }
                if ui.selectable_label(c.timing.show, "Show").clicked() {
                    c.timing.show = !c.timing.show;
                }
                let have = c.timing.path.as_ref().and_then(|p| path::bbox(&p.points));
                if ui
                    .add_enabled(have.is_some(), egui::Button::new("Zoom to").small())
                    .clicked()
                    && let Some(b) = have
                {
                    let [w, h] = c.canvas_px;
                    let cam = path::fit_box(
                        b,
                        if w > 1.0 { w } else { 800.0 },
                        if h > 1.0 { h } else { 600.0 },
                    );
                    c.zoom_to(ui.ctx(), cam);
                }
                if ui
                    .add_enabled(c.timing.path.is_some(), egui::Button::new("Copy").small())
                    .on_hover_text("Copy the path as text")
                    .clicked()
                    && let Some(p) = &c.timing.path
                {
                    ui.ctx().copy_text(path::path_text(p));
                }
                if c.timing.layout.open_middle && ui.small_button("Fold stages").clicked() {
                    c.timing.layout.open_middle = false;
                }
            });
        });
    ui.painter().hline(
        ui.max_rect().x_range(),
        ui.cursor().top(),
        Stroke::new(1.0, tok.divider),
    );
}

fn header_block(ui: &mut Ui, p: &super::PathFull) {
    let tok = tokens(ui.ctx());
    let edge = |e: &str, clk: &Option<String>| {
        format!(
            "({} edge, {})",
            path::edge_word(e),
            clk.as_deref().unwrap_or("no clock")
        )
    };
    egui::Frame::NONE
        .inner_margin(egui::Margin::symmetric(10, 6))
        .show(ui, |ui| {
            egui::Grid::new("path-header")
                .num_columns(2)
                .spacing([10.0, 3.0])
                .show(ui, |ui| {
                    let line = |ui: &mut Ui, k: &str, v: &str, note: &str| {
                        ui.label(RichText::new(k).color(tok.text_dim).size(11.5));
                        ui.horizontal(|ui| {
                            ui.add(egui::Label::new(RichText::new(v).font(mono(11.0))).truncate())
                                .on_hover_text(v);
                            if !note.is_empty() {
                                ui.label(RichText::new(note).color(tok.text_dim).size(11.5));
                            }
                        });
                        ui.end_row();
                    };
                    line(
                        ui,
                        "Startpoint",
                        &p.startpoint,
                        &edge(&p.launch.edge, &p.launch_clock),
                    );
                    line(
                        ui,
                        "Endpoint",
                        &p.endpoint,
                        &edge(&p.edge, &p.capture_clock),
                    );
                    line(
                        ui,
                        "Path group",
                        p.capture_clock.as_deref().unwrap_or("(unclocked)"),
                        "",
                    );
                    line(ui, "Check", path::check_name(&p.check), "");
                    let launch = format!(
                        "{} at {} ns",
                        p.launch.clock.as_deref().unwrap_or("(none)"),
                        path::ns(p.launch.edge_time)
                    );
                    line(
                        ui,
                        "Launch clock",
                        &launch,
                        &format!("{} edge", path::edge_word(&p.launch.edge)),
                    );
                    if let Some(cap) = &p.capture {
                        let t = format!(
                            "{} at {} ns",
                            cap.clock.as_deref().unwrap_or("(none)"),
                            path::ns(cap.edge_time)
                        );
                        line(
                            ui,
                            "Capture clock",
                            &t,
                            &format!("{} edge", path::edge_word(&cap.edge)),
                        );
                    }
                });
        });
}

/// The launch and capture bars on one time axis.
fn draw_timeline(ui: &mut Ui, tl: &path::Timeline, style: &crate::view_style::OverlayStyle) {
    let tok = tokens(ui.ctx());
    let (rect, _) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), TIMELINE_H), Sense::hover());
    let p = ui.painter_at(rect);
    let (left, right) = (rect.left() + 58.0, rect.right() - 10.0);
    let x = |t: f64| path::axis_x(t, tl.tmax, left, right);
    let bar = |a: f64, b: f64, y: f32, color: Color32| {
        let r = Rect::from_min_max(
            Pos2::new(x(a), rect.top() + y),
            Pos2::new(x(b).max(x(a) + 0.8), rect.top() + y + 14.0),
        );
        p.rect_filled(r, 0.0, color);
        r
    };
    let font = egui::FontId::proportional(11.5);
    p.text(
        Pos2::new(rect.left() + 10.0, rect.top() + 14.0),
        Align2::LEFT_CENTER,
        "Launch",
        font.clone(),
        tok.text,
    );
    p.text(
        Pos2::new(rect.left() + 10.0, rect.top() + 36.0),
        Align2::LEFT_CENTER,
        "Capture",
        font,
        tok.text,
    );
    let colors = style.series.timing;
    for (i, s) in tl.launch.iter().enumerate() {
        let color = match s.kind {
            SegKind::Latency => colors[0],
            SegKind::Cell if i % 2 == 0 => colors[1],
            SegKind::Cell => colors[1].gamma_multiply(0.75),
            SegKind::Wire => colors[2],
        };
        let r = bar(s.t0, s.t1, 7.0, color);
        if s.sel {
            p.rect_stroke(
                r.expand(1.5),
                0.0,
                Stroke::new(1.5, style.selection),
                egui::StrokeKind::Outside,
            );
        }
    }
    if let Some((a, b)) = tl.period {
        let r = bar(a, b, 29.0, colors[0].gamma_multiply(0.55));
        p.text(
            r.left_center() + Vec2::new(6.0, 0.0),
            Align2::LEFT_CENTER,
            format!("Clock period {}", path::ns(b - a)),
            mono(10.5),
            tok.text,
        );
    }
    if let Some((a, b)) = tl.capture_latency {
        bar(a, b, 29.0, colors[0]);
    }
    let failing = tl.slack < 0.0;
    bar(
        tl.result.0,
        tl.result.1,
        29.0,
        if failing { bad(ui) } else { tok.text_dim },
    );
    p.vline(
        x(tl.required),
        rect.top() + 25.0..=rect.top() + 47.0,
        Stroke::new(1.5, tok.text),
    );
    for t in &tl.ticks {
        let tx = x(*t);
        p.vline(
            tx,
            rect.top() + 45.0..=rect.top() + 48.0,
            Stroke::new(1.0, tok.text_dim),
        );
        p.text(
            Pos2::new(tx, rect.top() + 57.0),
            Align2::CENTER_CENTER,
            path::ns(*t).trim_end_matches('0').trim_end_matches('.'),
            mono(9.5),
            tok.text_dim,
        );
    }
    let text = format!(
        "required {} · arrival {} · slack {}",
        path::ns(tl.required),
        path::ns(tl.arrival),
        path::ns(tl.slack)
    );
    p.text(
        Pos2::new(right, rect.top() + 70.0),
        Align2::RIGHT_CENTER,
        text,
        mono(10.5),
        if failing { bad(ui) } else { tok.text },
    );
    ui.painter()
        .hline(rect.x_range(), rect.bottom(), Stroke::new(1.0, tok.divider));
}

/// A disclosure triangle: pointing right when closed, down when open.
fn disclosure(ui: &mut Ui, open: bool, color: Color32) {
    let (r, _) = ui.allocate_exact_size(Vec2::splat(10.0), Sense::hover());
    let c = r.center();
    let pts = if open {
        vec![
            c + Vec2::new(-3.5, -2.0),
            c + Vec2::new(3.5, -2.0),
            c + Vec2::new(0.0, 3.0),
        ]
    } else {
        vec![
            c + Vec2::new(-2.0, -3.5),
            c + Vec2::new(-2.0, 3.5),
            c + Vec2::new(3.0, 0.0),
        ]
    };
    ui.painter()
        .add(Shape::convex_polygon(pts, color, Stroke::NONE));
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Column {
    Point,
    Cell,
    Fo,
    Cap,
    Trans,
    Incr,
    Path,
    Edge,
    Profile,
}

fn columns(wide: bool) -> Vec<(Column, Col<'static>)> {
    let f = |t: &'static str, w: f32| Col::new(t, Width::Fixed(w));
    if wide {
        vec![
            (Column::Point, Col::new("Point", Width::Rest)),
            (Column::Cell, f("Cell", 62.0)),
            (Column::Fo, f("Fo", 28.0).right()),
            (Column::Cap, f("Cap fF", 52.0).right()),
            (Column::Trans, f("Trans", 48.0).right()),
            (Column::Incr, f("Incr", 56.0).right()),
            (Column::Path, f("Path", 60.0).right()),
            (Column::Edge, f("", 16.0)),
            (Column::Profile, f("Profile", 78.0)),
        ]
    } else {
        vec![
            (Column::Point, Col::new("Point", Width::Rest)),
            (Column::Incr, f("Incr", 56.0).right()),
            (Column::Path, f("Path", 60.0).right()),
            (Column::Profile, f("Profile", 60.0)),
        ]
    }
}

fn row_color(kind: RowKind, ui: &Ui) -> Color32 {
    let tok = tokens(ui.ctx());
    match kind {
        RowKind::Clock | RowKind::More => tok.text_dim,
        RowKind::Sum | RowKind::Section(_) => tok.text_strong,
        RowKind::Violated => bad(ui),
        _ => tok.text,
    }
}

fn cell_text(ui: &mut Ui, r: &Row, text: String, mono_font: bool) {
    let mut t = RichText::new(text).color(row_color(r.kind, ui));
    t = if mono_font {
        t.font(mono(11.0))
    } else {
        t.size(11.5)
    };
    if r.kind == RowKind::Net {
        t = t.italics();
    }
    if r.kind == RowKind::Violated {
        t = t.strong();
    }
    ui.add(egui::Label::new(t).truncate());
}

fn profile_cell(ui: &mut Ui, r: &Row, tmax: f64, colors: [Color32; 3]) {
    let (Some(path), Some(incr)) = (r.path, r.incr) else {
        return;
    };
    if matches!(r.kind, RowKind::Sum | RowKind::Result | RowKind::Violated) || r.incr_na {
        return;
    }
    let Some((a, b)) = path::profile_span(path, incr, tmax) else {
        return;
    };
    let color = match r.kind {
        _ if incr < 0.0 => bad(ui),
        RowKind::Net => colors[2],
        RowKind::Pin | RowKind::More => colors[1],
        _ => colors[0],
    };
    let rect = ui.max_rect();
    let (l, w) = (rect.left() + 4.0, (rect.width() - 8.0).max(1.0));
    let bar = Rect::from_min_max(
        Pos2::new(l + a * w, rect.center().y - 2.5),
        Pos2::new((l + b * w).max(l + a * w + 2.0), rect.center().y + 2.5),
    );
    ui.painter().rect_filled(bar, 1.0, color);
}

/// The table of the Path Inspector: the four sections, nets in italic, the profile column.
fn path_table(ui: &mut Ui, c: &mut Connected, p: &super::PathFull, tl: Option<&path::Timeline>) {
    let tok = tokens(ui.ctx());
    let style = crate::view_style::overlay_style(ui.ctx());
    let mut layout = c.timing.layout;
    layout.selected = c.timing.point;
    let rows = path::rows(p, layout);
    let cols = columns(ui.available_width() >= WIDE);
    let heads: Vec<Col<'static>> = cols.iter().map(|(_, k)| k.clone()).collect();
    let selected = c.timing.point.and_then(|pt| {
        rows.iter()
            .position(|r| r.index == Some(pt) && r.kind != RowKind::More)
    });
    let tmax = tl.map_or(1.0, |t| t.tmax);
    let out = kit::table::table(
        ui,
        "path-rows",
        &heads,
        rows.len(),
        selected,
        DENSE_ROW_HEIGHT,
        |i, ci, ui| {
            let r = &rows[i];
            let which = cols[ci].0;
            if let RowKind::Section(s) = r.kind {
                ui.painter().rect_filled(
                    ui.max_rect().expand2(Vec2::new(4.0, 0.0)),
                    0.0,
                    tok.panel_darker,
                );
                if which == Column::Point {
                    disclosure(ui, !c.timing.layout.folded[s.index()], tok.text_dim);
                    ui.label(RichText::new(&r.point).color(tok.text_strong).size(11.5));
                }
                return;
            }
            match which {
                Column::Point => {
                    if r.kind == RowKind::More {
                        disclosure(ui, false, tok.text_dim);
                    }
                    if let Some(n) = r.stage {
                        ui.label(
                            RichText::new(n.to_string())
                                .font(mono(11.0))
                                .color(tok.text_dim),
                        );
                    }
                    cell_text(
                        ui,
                        r,
                        r.point.clone(),
                        matches!(r.kind, RowKind::Pin | RowKind::Net),
                    );
                }
                Column::Cell => cell_text(ui, r, r.cell.clone(), true),
                Column::Fo => cell_text(
                    ui,
                    r,
                    r.fo.map_or_else(String::new, |v| v.to_string()),
                    true,
                ),
                Column::Cap => cell_text(
                    ui,
                    r,
                    r.cap.map_or_else(String::new, |v| format!("{v:.3}")),
                    true,
                ),
                Column::Trans => cell_text(ui, r, r.trans.map_or_else(String::new, path::ns), true),
                Column::Incr => cell_text(ui, r, r.incr_text(), true),
                Column::Path => cell_text(ui, r, r.path.map_or_else(String::new, path::ns), true),
                Column::Edge => cell_text(ui, r, r.edge.to_owned(), true),
                Column::Profile => profile_cell(ui, r, tmax, style.series.timing),
            }
        },
    );
    if let Some(i) = out.clicked {
        let r = &rows[i];
        match r.kind {
            RowKind::Section(s) => {
                let f = &mut c.timing.layout.folded[s.index()];
                *f = !*f;
            }
            RowKind::More => c.timing.layout.open_middle = true,
            RowKind::Pin | RowKind::Net => {
                if let Some(ix) = r.index {
                    c.timing.point = Some(ix);
                }
            }
            _ => {}
        }
    }
}

/// The Path Inspector panel (right dock).
pub fn inspector_panel(ui: &mut Ui, c: &mut Connected) {
    touch(ui, c);
    let state = c.timing.analysis(c.clock);
    header(ui, c, "Path Inspector", &[], false);
    if !gate(ui, c, &state) {
        return;
    }
    toolbar(ui, c);
    let Some(p) = c.timing.path.take() else {
        ui.add_space(8.0);
        let note = match (c.timing.path_failure(), c.timing.sel_id) {
            (Some(m), _) => m.to_owned(),
            (None, Some(_)) => "Loading the path.".to_owned(),
            (None, None) => "Select a path in Timing Paths.".to_owned(),
        };
        ui.horizontal(|ui| {
            ui.add_space(10.0);
            ui.weak(note);
        });
        return;
    };
    header_block(ui, &p);
    let tl = path::timeline(&p, c.timing.point);
    if let Some(t) = &tl {
        let style = crate::view_style::overlay_style(ui.ctx());
        egui::Frame::NONE
            .inner_margin(egui::Margin::symmetric(10, 4))
            .show(ui, |ui| draw_timeline(ui, t, &style));
    }
    path_table(ui, c, &p, tl.as_ref());
    c.timing.path = Some(p);
}

/// The bin under `x` on bars drawn from `left` to `right`, or none.
#[must_use]
pub fn bin_at(x: f32, left: f32, right: f32, bins: usize) -> Option<usize> {
    if bins == 0 || x < left || x >= right || right <= left {
        return None;
    }
    let i = ((x - left) / (right - left) * bins as f32) as usize;
    Some(i.min(bins - 1))
}

/// The Slack Histogram panel (bottom dock).
pub fn histogram_panel(ui: &mut Ui, c: &mut Connected) {
    touch(ui, c);
    let state = c.timing.analysis(c.clock);
    let hist = c.timing.check_summary().map(|s| s.histogram.clone());
    let mut info = Vec::new();
    if let Some(h) = &hist {
        info.push(format!(
            "{} · all clocks · {} ns bins",
            if c.timing.check == Check::Hold {
                "Hold"
            } else {
                "Setup"
            },
            path::ns(h.width).trim_end_matches('0')
        ));
    }
    header(ui, c, "Slack Histogram", &info, true);
    if !gate(ui, c, &state) {
        return;
    }
    let Some(h) = hist else { return };
    let total = c.timing.check_summary().map_or(0, |s| s.timed);
    let failing = c
        .timing
        .check_summary()
        .map_or(0, |s| u64::from(s.total.failing));
    let tok = tokens(ui.ctx());
    let alert = bad(ui);
    let style = crate::view_style::overlay_style(ui.ctx());
    ui.horizontal(|ui| {
        ui.add_space(8.0);
        match c.timing.bin_window() {
            Some(w) => {
                ui.label(
                    RichText::new(format!(
                        "bin {} ns · {}",
                        bin_label(&w),
                        bin_note(&w, c.timing.shown().len(), c.timing.rows.len())
                    ))
                    .font(mono(11.0)),
                );
                if ui.small_button("Show in Timing Paths").clicked() {
                    c.timing.raise(Panel::TimingPaths);
                }
                if ui.small_button("Clear").clicked() {
                    c.timing.set_bin(None);
                }
            }
            None => {
                ui.weak("Click a bin to list its endpoints in Timing Paths.");
            }
        }
    });
    if h.counts.is_empty() {
        ui.weak("No endpoint is timed.");
        return;
    }
    let (rect, resp) = ui.allocate_exact_size(ui.available_size(), Sense::click());
    let p = ui.painter_at(rect);
    let (l, r) = (rect.left() + 56.0, rect.right() - 12.0);
    let (t, b) = (rect.top() + 14.0, rect.bottom() - 34.0);
    let n = h.counts.len();
    let max = h.counts.iter().copied().max().unwrap_or(1).max(1);
    let step = path::nice_step(max as f64, 4);
    let bw = (r - l) / n as f32;
    let y_of = |v: f64| b - (v / (step * (max as f64 / step).ceil()).max(1.0)) as f32 * (b - t);
    for v in path::tick_positions(max as f64, step) {
        let y = y_of(v);
        p.hline(l..=r, y, Stroke::new(1.0, tok.divider));
        p.text(
            Pos2::new(l - 8.0, y),
            Align2::RIGHT_CENTER,
            path::group(v as u64),
            mono(10.0),
            tok.text_dim,
        );
    }
    let hover = resp.hover_pos().and_then(|q| bin_at(q.x, l, r, n));
    for (i, count) in h.counts.iter().enumerate() {
        let lo = h.first + i as f64 * h.width;
        let failing_bin = lo + h.width <= 0.0;
        let sel = c.timing.bin == Some(i);
        let x = l + i as f32 * bw;
        let top = y_of(*count as f64);
        let rb = Rect::from_min_max(Pos2::new(x + 1.0, top), Pos2::new(x + bw - 1.0, b));
        let (fill, alpha) = if failing_bin {
            (alert, if sel { 1.0 } else { 0.55 })
        } else {
            (tok.text_dim, 0.45)
        };
        p.rect_filled(rb, 0.0, fill.gamma_multiply(alpha));
        if sel || hover == Some(i) {
            p.rect_stroke(
                rb,
                0.0,
                Stroke::new(1.5, style.selection),
                egui::StrokeKind::Outside,
            );
        }
        if failing_bin && *count > 0 {
            p.text(
                Pos2::new(x + bw / 2.0, top - 4.0),
                Align2::CENTER_BOTTOM,
                count.to_string(),
                mono(10.0),
                alert,
            );
        }
    }
    // The x axis in ns, at round values.
    let (lo, hi) = (h.first, h.first + n as f64 * h.width);
    let xs = path::nice_step((hi - lo) / 1000.0, 10) * 1000.0;
    let mut v = (lo / xs).ceil() * xs;
    while v <= hi + 1e-9 {
        let x = l + ((v - lo) / (hi - lo)) as f32 * (r - l);
        p.vline(x, b..=b + 4.0, Stroke::new(1.0, tok.text_dim));
        p.text(
            Pos2::new(x, b + 14.0),
            Align2::CENTER_CENTER,
            path::ns(v).trim_end_matches('0').trim_end_matches('.'),
            mono(10.0),
            tok.text_dim,
        );
        v += xs;
    }
    if lo < 0.0 && hi > 0.0 {
        let zx = l + (-lo / (hi - lo)) as f32 * (r - l);
        p.vline(zx, t..=b + 4.0, Stroke::new(1.0, tok.text));
        p.text(
            Pos2::new(zx + 5.0, t + 8.0),
            Align2::LEFT_CENTER,
            format!(
                "0 ns · {} failing of {}",
                path::group(failing),
                path::group(total)
            ),
            mono(10.0),
            tok.text,
        );
    }
    p.text(
        Pos2::new(r, b + 28.0),
        Align2::RIGHT_CENTER,
        "slack (ns)",
        mono(10.0),
        tok.text_dim,
    );
    p.text(
        Pos2::new(l, b + 28.0),
        Align2::LEFT_CENTER,
        "endpoints per bin",
        mono(10.0),
        tok.text_dim,
    );
    if let Some(i) = hover
        && let Some(w) = super::bin_window(&h, i)
    {
        resp.clone().on_hover_text(format!(
            "{} ns · {} endpoints",
            bin_label(&w),
            path::group(w.count)
        ));
    }
    if resp.clicked()
        && let Some(q) = resp.interact_pointer_pos()
        && let Some(i) = bin_at(q.x, l, r, n)
    {
        c.timing.set_bin(if c.timing.bin == Some(i) {
            None
        } else {
            Some(i)
        });
    }
}

// ---- the canvas ----

/// The selected path is shown and has a place.
fn drawn(c: &Connected) -> Option<&super::PathFull> {
    c.timing.path.as_ref().filter(|_| c.timing.show)
}

/// Under the cell outlines: the rest of the layout dims while the path is shown (the net view
/// dims it already).
pub fn under(
    painter: &egui::Painter,
    rect: Rect,
    c: &Connected,
    style: &crate::view_style::OverlayStyle,
) {
    if drawn(c).is_none() || (c.links.show_net && c.links.net.is_some()) {
        return;
    }
    painter.rect_filled(rect, 0.0, style.back.gamma_multiply(0.55));
}

/// Over the cell outlines: the white line with chevrons from launch to capture, the cells it
/// passes, the labels of its ends and the outline of the selected point.
pub fn over(
    painter: &egui::Painter,
    rect: Rect,
    c: &Connected,
    style: crate::view_style::OverlayStyle,
) {
    let Some(p) = drawn(c) else { return };
    let trace = path::trace(&p.points);
    if trace.is_empty() {
        return;
    }
    let at = |pt: [i32; 2]| crate::netdraw::at(rect, c, pt);
    let ov = kit::overlay::Overlay::new(painter, style);
    let pts: Vec<Pos2> = trace.iter().map(|(_, q)| at(*q)).collect();
    for ((i, _), pos) in trace.iter().zip(&pts) {
        if p.points[*i].cell.is_some() && rect.expand(8.0).contains(*pos) {
            ov.highlight(Rect::from_center_size(*pos, Vec2::splat(12.0)), None);
        }
    }
    ov.path(&pts, kit::overlay::CHEVRON_EVERY);
    let name = |i: usize| {
        let q = &p.points[i];
        crate::netdraw::short_name(q.cell.as_deref().unwrap_or(&q.pin), 24)
    };
    let stage =
        |i: usize| path::stage_of(p, i).map_or_else(|| "-".to_owned(), |s| (s + 1).to_string());
    let (first, last) = (trace[0].0, trace[trace.len() - 1].0);
    let label = |pos: Pos2, text: String| {
        if rect.contains(pos) {
            let _ = ov.label(pos + Vec2::new(6.0, 6.0), &text, Some(style.selection));
        }
    };
    label(pts[0], format!("{}  launch", name(first)));
    label(
        pts[pts.len() - 1],
        format!("{}  {}  capture", stage(last), name(last)),
    );
    if let Some(sel) = c.timing.point
        && let Some(k) = trace.iter().position(|(i, _)| *i == sel)
    {
        ov.selection(Rect::from_center_size(pts[k], Vec2::splat(14.0)), 2.0);
        label(
            pts[k] + Vec2::new(0.0, -26.0),
            format!("{}  {}", stage(sel), p.points[sel].pin),
        );
    }
}

/// A click on the canvas in the "Select" mode: the nearest point of the path within a few
/// points becomes the selected one. True when it took the click.
pub fn pick(c: &mut Connected, rect: Rect, at: Pos2) -> bool {
    if !c.timing.pick {
        return false;
    }
    let Some(p) = drawn(c) else { return false };
    let trace = path::trace(&p.points);
    let hit = path::nearest_point(&trace, [at.x, at.y], 14.0, |pt| {
        let s = crate::netdraw::at(rect, c, pt);
        [s.x, s.y]
    });
    match hit {
        Some(i) => {
            c.timing.point = Some(i);
            true
        }
        None => false,
    }
}
