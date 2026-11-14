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

use egui::{Color32, Pos2, Rect, RichText, Ui, Vec2};
use sc_craft_adapter::docking::Panel;

use super::path::{self, Row, RowKind};
use super::{Check, Timing, bin_label, bin_note};
use crate::kit::analysis::AnalysisState;
use crate::kit::chart::Scale;
use crate::kit::table::{
    Col, DENSE_ROW_HEIGHT, ROW_HEIGHT, Width, name_cell, num_cell, slack_cell,
};
use crate::kit::{self, mono, tokens};
use crate::model::Connected;

/// The most rows of the clock table before it scrolls.
const STRIP_ROWS: usize = 6;

/// Below this width the inspector table drops the cell, load, transition and edge columns.
const WIDE: f32 = 520.0;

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

/// What the header of a panel offers besides the state.
#[derive(Clone, Copy)]
struct Opts {
    /// The setup and hold control.
    check: bool,
    /// The linear and log control of the histogram.
    scale: bool,
    /// The corner of the timer.
    corner: bool,
}

/// The panel header with the state chip. Rerun is always there, enabled when a run can start
/// (a ready timer is the answer of its content id for good); Cancel comes with a running timer.
/// Sends the cancel and the rerun the user asked for.
fn header(ui: &mut Ui, c: &mut Connected, title: &str, info: &[String], opts: Opts) {
    let state = c.timing.analysis(c.clock);
    let mut at = usize::from(c.timing.check == Check::Hold);
    let mut scale = usize::from(c.timing.scale == Scale::Log);
    let (mut check_changed, mut scale_changed, mut rerun) = (false, false, false);
    let corner = c
        .timing
        .summary
        .as_ref()
        .map(|s| s.corner.clone())
        .filter(|n| opts.corner && !n.is_empty());
    let out = kit::chip::panel_header(ui, title, Some(&state), info, |ui| {
        let can_run = !matches!(
            state,
            AnalysisState::Running(_) | AnalysisState::Ready { .. }
        );
        if kit::controls::icon_button(ui, "rotate-cw", "Rerun timing", false, can_run).clicked() {
            rerun = true;
        }
        if opts.scale && kit::controls::segmented(ui, &["Linear", "Log"], &mut scale).changed() {
            scale_changed = true;
        }
        if opts.check && kit::controls::segmented(ui, &["Setup", "Hold"], &mut at).changed() {
            check_changed = true;
        }
        // The timer has one corner, so it is shown and not a choice.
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
    });
    if check_changed {
        c.timing
            .set_check(if at == 1 { Check::Hold } else { Check::Setup });
    }
    if scale_changed {
        c.timing.scale = if scale == 1 {
            Scale::Log
        } else {
            Scale::Linear
        };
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
    let Some(s) = c.timing.summary.take() else {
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
    let dim = tokens(ui.ctx()).text_dim;
    let clicked;
    {
        // As high as its rows (the clocks and "all clocks"); past six rows it scrolls.
        let out = kit::table::table_with(
            ui,
            "timing-strip",
            &cols,
            rows,
            selected,
            DENSE_ROW_HEIGHT,
            kit::table::Opts {
                fit_rows: Some(STRIP_ROWS),
                ..kit::table::Opts::default()
            },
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
    }
    if let Some(i) = clicked {
        if i < s.clocks.len() {
            c.timing.toggle_clock(&s.clocks[i].name.clone());
        } else {
            c.timing.edit.clock.clear();
            c.timing.apply_edit();
        }
    }
    c.timing.summary = Some(s);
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
            let r = kit::field::text_field(
                ui,
                ui.make_persistent_id(("timing-filter", which)),
                text,
                &kit::field::Field {
                    width: 150.0,
                    height: kit::field::SMALL_HEIGHT,
                    size: 11.0,
                    hint: "pin name",
                    ..kit::field::Field::default()
                },
            )
            .edit;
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
            let view = kit::analysis::ChipView {
                kind: kit::analysis::ChipKind::Na,
                text: format!("bin {} ns", bin_label(&w)),
                fraction: None,
            };
            kit::chip::chip(
                ui,
                None,
                &view,
                Some("Only the paths with a slack in this bin"),
            );
            if ui.small_button("Clear bin").clicked() {
                c.timing.set_bin(None);
            }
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
    header(
        ui,
        c,
        "Timing Paths",
        &info,
        Opts {
            check: true,
            scale: false,
            corner: true,
        },
    );
    if !gate(ui, c, &state) {
        return;
    }
    strip(ui, c);
    filters(ui, c);
    if let Some(m) = c.timing.list_failure() {
        let color = bad(ui);
        ui.colored_label(color, m);
    }
    let max = c
        .timing
        .rows
        .iter()
        .map(|r| r.slack.abs() / 1000.0)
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
        rows.len(),
        selected,
        ROW_HEIGHT,
        |i, col, ui| {
            let r = &rows[i];
            if i + 8 >= rows.len() {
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
    let picked = out.clicked.map(|i| rows[i].id);
    if more_near.get() {
        c.timing.load_more();
    }
    if let Some(id) = picked {
        c.timing.select(id);
        c.timing.raise(Panel::PathInspector);
    }
}

/// The width from which the toolbar of the inspector has its copy button at the right edge;
/// narrower it wraps into rows, so the dock can be dragged as narrow as one button.
const TOOLBAR_WIDE: f32 = 340.0;

fn toolbar(ui: &mut Ui, c: &mut Connected) {
    egui::Frame::NONE
        .inner_margin(egui::Margin::symmetric(8, 3))
        .show(ui, |ui| {
            if ui.available_width() >= TOOLBAR_WIDE {
                ui.horizontal(|ui| {
                    toolbar_left(ui, c);
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        toolbar_copy(ui, c);
                    });
                });
            } else {
                ui.horizontal_wrapped(|ui| {
                    toolbar_left(ui, c);
                    toolbar_copy(ui, c);
                });
            }
        });
    kit::controls::rule(ui);
}

fn toolbar_left(ui: &mut Ui, c: &mut Connected) {
    use kit::controls::icon_button;
    let tok = tokens(ui.ctx());
    ui.spacing_mut().item_spacing.x = 4.0;
    if icon_button(ui, "chevron-left", "Previous path", false, true).clicked() {
        c.timing.step(-1);
    }
    let at = c
        .timing
        .sel_id
        .map_or_else(|| "-".to_owned(), |p| path::group(p as u64 + 1));
    let total = c.timing.path_total().map_or_else(String::new, |(n, more)| {
        format!(" of {}{}", path::group(n), if more { "+" } else { "" })
    });
    ui.label(RichText::new(format!("Path {at}{total}")).color(tok.text));
    if icon_button(ui, "chevron-right", "Next path", false, true).clicked() {
        c.timing.step(1);
    }
    ui.separator();
    if icon_button(
        ui,
        "mouse-pointer",
        "Select a point of the path on the canvas",
        c.timing.pick,
        true,
    )
    .clicked()
    {
        c.timing.pick = !c.timing.pick;
    }
    if icon_button(ui, "eye", "Show the path on the canvas", c.proj.path, true).clicked() {
        // The one state of what is drawn is the Layers tab: this is its Timing path eye.
        c.layers.click(
            "an.path",
            crate::layers::Col::Visible,
            crate::layers::Mods2::default(),
        );
        c.apply_layers();
    }
    let have = c.timing.path.as_ref().and_then(|p| path::bbox(&p.points));
    if icon_button(ui, "maximize-2", "Zoom to the path", false, have.is_some()).clicked()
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
    if c.timing.layout.open_middle
        && icon_button(ui, "minus", "Fold the middle stages", false, true).clicked()
    {
        c.timing.layout.open_middle = false;
    }
}

fn toolbar_copy(ui: &mut Ui, c: &mut Connected) {
    use kit::controls::icon_button;
    if icon_button(
        ui,
        "copy",
        "Copy the path as text",
        false,
        c.timing.path.is_some(),
    )
    .clicked()
        && let Some(p) = &c.timing.path
    {
        ui.ctx().copy_text(path::path_text(p));
    }
}

/// The width of the names of the header block.
const KEY_WIDTH: f32 = 86.0;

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
            // One row per line: the value is cut to the width that is left, so the block never
            // asks for more than the panel has.
            let line = |ui: &mut Ui, k: &str, v: &str, note: &str| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 10.0;
                    let (key, _) =
                        ui.allocate_exact_size(Vec2::new(KEY_WIDTH, 15.0), egui::Sense::hover());
                    ui.painter().text(
                        key.left_center(),
                        egui::Align2::LEFT_CENTER,
                        k,
                        egui::FontId::proportional(11.5),
                        tok.text_dim,
                    );
                    // The note keeps its width; the name is cut by component to what is left.
                    let note_font = egui::FontId::proportional(11.5);
                    let note_w = if note.is_empty() {
                        0.0
                    } else {
                        ui.painter()
                            .layout_no_wrap(note.to_owned(), note_font.clone(), tok.text_dim)
                            .size()
                            .x
                            + 10.0
                    };
                    ui.scope(|ui| {
                        ui.set_max_width((ui.available_width() - note_w).max(20.0));
                        kit::table::name_label(ui, v, mono(11.0), tok.text, false);
                    });
                    if !note.is_empty() {
                        ui.add(
                            egui::Label::new(
                                RichText::new(note).font(note_font).color(tok.text_dim),
                            )
                            .truncate(),
                        );
                    }
                });
            };
            ui.spacing_mut().item_spacing.y = 3.0;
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
            (Column::Fo, f("Fo", 24.0).right()),
            (Column::Cap, f("Cap fF", 50.0).right()),
            (Column::Trans, f("Trans", 44.0).right()),
            (Column::Incr, f("Incr", 52.0).right()),
            (Column::Path, f("Path", 60.0).right()),
            (Column::Edge, f("", 14.0)),
            (Column::Profile, f("Profile", 78.0)),
        ]
    } else {
        vec![
            (Column::Point, Col::new("Point", Width::Rest)),
            (Column::Incr, f("Incr", 52.0).right()),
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

/// The profile bar of a row: its increment on the axis of the timeline.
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
    kit::bars::profile_bar(ui, a, b, color);
}

/// The table of the Path Inspector: the four sections, nets in italic, the profile column.
fn path_table(
    ui: &mut Ui,
    c: &mut Connected,
    p: &super::PathFull,
    tl: Option<&crate::kit::timeline::Timeline>,
) {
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
    let is_band = |i: usize| matches!(rows[i].kind, RowKind::Section(_));
    let out = kit::table::table_with(
        ui,
        // The widths the user dragged belong to one set of columns.
        if cols.len() > 4 {
            "path-rows-wide"
        } else {
            "path-rows-narrow"
        },
        &heads,
        rows.len(),
        selected,
        DENSE_ROW_HEIGHT,
        kit::table::Opts {
            band: Some(&is_band),
            ..kit::table::Opts::default()
        },
        |i, ci, ui| {
            let r = &rows[i];
            let which = cols[ci].0;
            if let RowKind::Section(s) = r.kind {
                if which == Column::Point {
                    kit::controls::disclosure(ui, !c.timing.layout.folded[s.index()]);
                    ui.label(RichText::new(&r.point).color(tok.text_strong).size(11.5));
                }
                return;
            }
            match which {
                Column::Point => {
                    if r.kind == RowKind::More {
                        kit::controls::disclosure(ui, false);
                    }
                    if let Some(n) = r.stage {
                        ui.label(
                            RichText::new(n.to_string())
                                .font(mono(11.0))
                                .color(tok.text_dim),
                        );
                    }
                    if matches!(r.kind, RowKind::Pin | RowKind::Net) {
                        // A pin or a net name: cut by component, the whole name on hover.
                        kit::table::name_label(
                            ui,
                            &r.point,
                            mono(11.0),
                            row_color(r.kind, ui),
                            r.kind == RowKind::Net,
                        );
                    } else {
                        cell_text(ui, r, r.point.clone(), false);
                    }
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
    header(
        ui,
        c,
        "Path Inspector",
        &[],
        Opts {
            check: false,
            scale: false,
            corner: false,
        },
    );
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
            .show(ui, |ui| kit::timeline::show(ui, t, &style));
    }
    path_table(ui, c, &p, tl.as_ref());
    c.timing.path = Some(p);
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
            kit::axis::ns_short(h.width)
        ));
    }
    header(
        ui,
        c,
        "Slack Histogram",
        &info,
        Opts {
            check: true,
            scale: true,
            corner: true,
        },
    );
    if !gate(ui, c, &state) {
        return;
    }
    let Some(h) = hist else { return };
    let (failing, timed) = c.timing.totals().unwrap_or((0, 0));
    ui.horizontal(|ui| {
        ui.add_space(8.0);
        match c.timing.bin_window() {
            Some(w) => {
                ui.label(
                    RichText::new(format!("bin {} ns · {}", bin_label(&w), bin_note(&w)))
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
    let zero = format!(
        "0 ns · {} failing of {}",
        path::group(failing),
        path::group(timed)
    );
    let style = crate::view_style::overlay_style(ui.ctx());
    let out = kit::chart::show(
        ui,
        &kit::chart::Chart {
            counts: &h.counts,
            first: h.first,
            width: h.width,
            scale: c.timing.scale,
            selected: c.timing.bin,
            zero_label: &zero,
            x_title: "slack (ns)",
            y_title: "endpoints per bin",
        },
        &style,
    );
    if let Some(i) = out.clicked {
        c.timing.set_bin(if c.timing.bin == Some(i) {
            None
        } else {
            Some(i)
        });
    }
}

// ---- the canvas ----

/// The selected path, when it is shown.
pub(crate) fn drawn(c: &Connected) -> Option<&super::PathFull> {
    c.timing.path.as_ref().filter(|_| c.proj.path)
}

/// How much of the canvas colour covers the layout while a path is shown.
const DIM: f32 = 0.55;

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
    kit::overlay::Overlay::new(painter, *style).dim(rect, DIM);
}

/// The plan of the path for the view `rect` of the canvas.
#[must_use]
pub fn plan_of(c: &Connected, rect: Rect) -> Option<path::Plan> {
    let p = drawn(c)?;
    Some(path::plan(
        p,
        c.timing.point,
        rect,
        |pt| crate::netdraw::at(rect, c, pt),
        |b| crate::canvas::rect_of(rect, &c.cam, b),
    ))
}

/// Over the cell outlines: the white line with chevrons from launch to capture, the boxes of
/// the cells it passes, the labels of its ends and the outline of the selected point.
pub fn over(
    painter: &egui::Painter,
    rect: Rect,
    c: &Connected,
    style: crate::view_style::OverlayStyle,
) {
    let Some(plan) = plan_of(c, rect) else { return };
    let ov = kit::overlay::Overlay::new(painter, style);
    for b in &plan.boxes {
        ov.highlight(*b, None);
    }
    for m in &plan.marks {
        ov.highlight(Rect::from_center_size(*m, Vec2::splat(12.0)), None);
    }
    ov.path(&plan.line, kit::overlay::CHEVRON_EVERY);
    for (pos, text) in &plan.labels {
        let _ = ov.label(*pos + Vec2::new(6.0, 6.0), text, Some(style.selection));
    }
    if let Some(s) = plan.selected {
        ov.selection(Rect::from_center_size(s, Vec2::splat(14.0)), 2.0);
    }
}

/// A click on the canvas in the "Select" mode: the nearest point of the path within a few
/// points becomes the selected one. True when it took the click.
pub fn pick(c: &mut Connected, rect: Rect, at: Pos2) -> bool {
    if !c.timing.pick || !c.proj.path_pickable() {
        return false;
    }
    let Some(p) = drawn(c) else { return false };
    let trace = path::trace(&p.points);
    let hit = path::nearest_point(&trace, [at.x, at.y], PICK_RADIUS, |pt| {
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

/// How near a click must be to a point of the path to pick it, in points.
pub const PICK_RADIUS: f32 = 14.0;
