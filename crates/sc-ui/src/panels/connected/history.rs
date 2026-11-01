//! Read-only current-publication journal rows.
use super::metrics;
use crate::session::Session;
use sc_view::response::HistoryEntry;

pub(super) fn body(ui: &mut egui::Ui, session: &mut Session) {
    session.ensure_history();
    ui.strong("Current-publication journal history");
    ui.weak(if session.is_live() {
        "Live session: metadata for the displayed publication."
    } else {
        "Checkpoint inspection is read-only."
    });
    ui.weak("Journal transactions. Whole-command undo/redo is unavailable.");
    if session.disconnected || !session.inspection_available() {
        ui.weak("Stale publication: history inspection is unavailable.");
    }
    let busy = session.history.pending.is_some();
    let has_next = matches!(&session.history.result, Some(Ok(page)) if page.next.is_some());
    let available = session.inspection_available() && !busy;
    ui.horizontal(|ui| {
        if ui
            .add_enabled(available, egui::Button::new("Reload first page"))
            .clicked()
        {
            session.request_history(false);
        }
        if ui
            .add_enabled(available && has_next, egui::Button::new("Next"))
            .clicked()
        {
            session.request_history(true);
        }
    });
    if session.history.pending.is_some() {
        ui.weak("Loading journal page...");
    }
    if session.history.refused {
        ui.weak("History request was refused. Reload to retry.");
    }
    let Some(result) = &session.history.result else {
        if !busy && !session.history.refused {
            ui.weak("History requires a current displayed publication.");
        }
        return;
    };
    match result {
        Err(error) => {
            ui.weak(format!("History unavailable ({:?}).", error.kind));
            text(ui, &error.message);
        }
        Ok(page) => {
            if let Some(source) = session.history.source {
                text(
                    ui,
                    &format!(
                        "Publication {}:{}:{}:{} · lease {}",
                        source.key.design,
                        source.key.generation,
                        source.key.epoch,
                        source.key.revision,
                        source.lease.0
                    ),
                );
            }
            if page.data.is_empty() {
                ui.weak("The captured journal is empty.");
            } else {
                ui.weak("… marks shortened labels. Next loads undisplayed rows.");
                table(ui, &page.data);
            }
            ui.weak(if page.next.is_some() {
                "More journal rows are available."
            } else {
                "End of journal."
            });
        }
    }
}
fn font(ui: &egui::Ui) -> (egui::FontId, f32) {
    let font = egui::TextStyle::Monospace.resolve(ui.style());
    let advance = ui.fonts_mut(|fonts| fonts.glyph_width(&font, 'M'));
    (font, advance)
}
fn text(ui: &mut egui::Ui, source: &str) {
    let (font, advance) = font(ui);
    let budget = metrics::scalar_budget(ui.available_width(), advance).unwrap_or(0);
    let (label, _) = metrics::input(source, budget, &font);
    ui.add(label);
}
fn table(ui: &mut egui::Ui, rows: &[HistoryEntry]) {
    let (font, advance) = font(ui);
    let height = ui.text_style_height(&egui::TextStyle::Monospace) + 8.0;
    let widths = [
        12.0 * advance,
        12.0 * advance,
        (ui.available_width() - 24.0 * advance - 16.0).max(0.0),
    ];
    ui.spacing_mut().item_spacing.y = 0.0;
    egui::ScrollArea::both()
        .id_salt("publication-journal")
        .auto_shrink([false, false])
        .show_rows(ui, height, rows.len() + 1, |ui, range| {
            egui::Grid::new("publication-journal-rows")
                .spacing(egui::vec2(8.0, 0.0))
                .min_row_height(height)
                .show(ui, |ui| {
                    for index in range {
                        if index == 0 {
                            for (source, width) in ["Source epoch", "State", "Commit label"]
                                .into_iter()
                                .zip(widths)
                            {
                                cell(ui, source, width, height, &font, advance);
                            }
                        } else {
                            let row = &rows[index - 1];
                            let epoch = row.epoch.to_string();
                            for (source, width) in [
                                epoch.as_str(),
                                if row.applied { "Applied" } else { "Redo tail" },
                                row.label.as_str(),
                            ]
                            .into_iter()
                            .zip(widths)
                            {
                                cell(ui, source, width, height, &font, advance);
                            }
                        }
                        ui.end_row();
                    }
                });
        });
}
fn cell(
    ui: &mut egui::Ui,
    source: &str,
    width: f32,
    height: f32,
    font: &egui::FontId,
    advance: f32,
) {
    let budget = metrics::scalar_budget(width, advance).unwrap_or(0);
    let (label, _) = metrics::input(source, budget, font);
    ui.add_sized(egui::vec2(width, height), label);
}
