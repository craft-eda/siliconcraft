//! Final command metrics borrow the current Console terminal only.
use crate::{
    console::{Attachment, Presentation},
    metrics::{State, Table},
    session::Session,
};
use std::{fmt::Write as _, ops::Range};

pub(super) fn body(ui: &mut egui::Ui, session: &mut Session) {
    ui.strong("Final command metrics");
    let stale = session.disconnected;
    let Attachment::Ready(console) = session.console_attachment() else {
        ui.weak("No completed command metrics in the current Console result.");
        return;
    };
    if console.occupied() {
        ui.weak("A Console operation is active.");
    }
    let Presentation::Terminal {
        result,
        identity,
        request,
        metrics,
    } = &console.presentation
    else {
        ui.weak("No completed command metrics in the current Console result.");
        return;
    };
    if stale {
        ui.weak("Stale result · disconnected");
    }
    context(
        ui,
        &format!(
            "operation {}:{} · request {}",
            identity.incarnation, identity.operation, request.0
        ),
    );
    context(
        ui,
        &format!("{:?} · recovery {:?}", result.outcome, result.recovery),
    );
    egui::CollapsingHeader::new("Source and returned authority").show(ui, |ui| {
        context(ui, &format!("Expected: {:?}", identity.expected));
        context(ui, &format!("Returned: {:?}", result.key));
        context(
            ui,
            &format!(
                "Readiness {:?} · publication {:?}",
                result.readiness, result.publication
            ),
        );
        ui.weak("Metrics do not establish authority for the displayed geometry.");
    });
    ui.weak("Full report is in Console. Displayed controls are escaped; … marks display elision.");
    ui.separator();
    match metrics {
        State::Available(projection) => {
            let raw = result.raw_metrics().unwrap_or("");
            let data = projection.view(raw);
            ui.label(format!(
                "Retained {} of {} rows · omitted {}",
                data.rows.len(),
                data.total,
                data.total - data.rows.len()
            ));
            if data.total == 0 {
                ui.weak("Command completed with no metrics.");
            } else {
                table(ui, &data);
            }
        }
        State::ReportUnavailable => {
            ui.weak("Command report unavailable. See the Console result.");
        }
        State::Pending | State::Unavailable => {
            ui.weak("Metrics table unavailable. The full report remains in Console.");
        }
    }
}
fn font(ui: &egui::Ui) -> (egui::FontId, f32) {
    let font = egui::TextStyle::Monospace.resolve(ui.style());
    let advance = ui.fonts_mut(|fonts| fonts.glyph_width(&font, 'M'));
    (font, advance)
}
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss,
    reason = "finite nonnegative floor is checked against the platform integer boundary before conversion"
)]
pub(crate) fn scalar_budget(width: f32, advance: f32) -> Option<usize> {
    if !width.is_finite() || width <= 0.0 || !advance.is_finite() || advance <= 0.0 {
        return None;
    }
    let columns = (f64::from(width) / f64::from(advance)).floor();
    if columns >= usize::MAX as f64 {
        return None;
    }
    let budget = columns as usize;
    budget.checked_mul(10)?.checked_add('…'.len_utf8())?;
    Some(budget)
}
pub(crate) struct Excerpt {
    pub text: String,
    pub scalars: usize,
    pub elided: bool,
}
pub(crate) fn excerpt(source: &str, budget: usize) -> Excerpt {
    let mut text = String::new();
    let mut consumed = 0;
    let mut scalars = 0;
    for c in source.chars().take(budget) {
        scalars += 1;
        consumed += c.len_utf8();
        if c.is_control()
            || matches!(c, '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        {
            // escape_debug preserves readable \n/\t and escapes bidi controls.
            if matches!(c, '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
            {
                let _ = write!(text, "{}", c.escape_unicode());
            } else {
                for escaped in c.escape_debug() {
                    text.push(escaped);
                }
            }
        } else {
            text.push(c);
        }
    }
    let elided = consumed < source.len();
    if elided {
        text.push('…');
    }
    Excerpt {
        text,
        scalars,
        elided,
    }
}
fn context(ui: &mut egui::Ui, source: &str) {
    let (font, advance) = font(ui);
    let width = ui.available_width();
    cell(
        ui,
        source,
        width,
        ui.text_style_height(&egui::TextStyle::Monospace) + ui.spacing().item_spacing.y,
        &font,
        advance,
    );
}
fn cell(
    ui: &mut egui::Ui,
    source: &str,
    width: f32,
    height: f32,
    font: &egui::FontId,
    advance: f32,
) -> Excerpt {
    let (label, excerpt) = input(source, scalar_budget(width, advance).unwrap_or(0), font);
    let (rect, _) =
        ui.allocate_exact_size(egui::vec2(width.max(0.0), height), egui::Sense::hover());
    let mut child = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(rect)
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
    );
    child.set_clip_rect(rect.intersect(ui.clip_rect()));
    child.add_sized(rect.size(), label);
    excerpt
}
pub(crate) fn input(source: &str, budget: usize, font: &egui::FontId) -> (egui::Label, Excerpt) {
    let excerpt = excerpt(source, budget);
    let label = egui::Label::new(egui::RichText::new(&excerpt.text).font(font.clone()))
        .truncate()
        .show_tooltip_when_elided(false);
    (label, excerpt)
}
#[derive(Default)]
pub(crate) struct PaintStats {
    pub visible: Range<usize>,
    pub submitted_bytes: usize,
    pub source_scalars: usize,
    pub elided_cells: usize,
}
pub(crate) fn table(ui: &mut egui::Ui, data: &Table<'_>) -> PaintStats {
    let (font, advance) = font(ui);
    let height = ui.text_style_height(&egui::TextStyle::Monospace) + 8.0;
    let usable = (ui.available_width() - 4.0 * 8.0).max(0.0);
    // Character-based minimums retain short exact values, with horizontal
    // scrolling at narrow widths. No source field is measured for column sizing.
    let widths = [
        (usable * 0.26).max(24.0 * advance),
        (usable * 0.26).max(24.0 * advance),
        (usable * 0.26).max(24.0 * advance),
        (usable * 0.11).max(10.0 * advance),
        (usable * 0.11).max(10.0 * advance),
    ];
    let mut stats = PaintStats::default();
    ui.spacing_mut().item_spacing.y = 0.0;
    egui::ScrollArea::both()
        .id_salt("final-metrics")
        .auto_shrink([false, false])
        .show_rows(ui, height, data.rows.len() + 1, |ui, range| {
            stats.visible =
                range.start.saturating_sub(1)..range.end.saturating_sub(1).min(data.rows.len());
            egui::Grid::new("final-metrics-table")
                .spacing(egui::vec2(8.0, 0.0))
                .min_row_height(height)
                .show(ui, |ui| {
                    for index in range {
                        if index == 0 {
                            for (title, width) in ["Name", "Value", "Step", "Sequence", "Iteration"]
                                .into_iter()
                                .zip(widths)
                            {
                                cell(ui, title, width, height, &font, advance);
                            }
                        } else {
                            let row = &data.rows[index - 1];
                            let seq = row.seq.to_string();
                            let iter = row
                                .iter
                                .map_or_else(|| "Absent".into(), |iter| iter.to_string());
                            for (source, width) in [
                                data.text(row.name.clone()),
                                &data.raw[row.value.clone()],
                                data.text(row.step.clone()),
                                &seq,
                                &iter,
                            ]
                            .into_iter()
                            .zip(widths)
                            {
                                let displayed = cell(ui, source, width, height, &font, advance);
                                stats.submitted_bytes += displayed.text.len();
                                stats.source_scalars += displayed.scalars;
                                stats.elided_cells += usize::from(displayed.elided);
                            }
                        }
                        ui.end_row();
                    }
                });
        });
    stats
}
