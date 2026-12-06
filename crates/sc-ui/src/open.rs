//! The window that opens a design: a checkpoint here, a server on another machine, or a socket.

use std::sync::Arc;

use crate::model::{Model, OpenForm};

fn text_row(ui: &mut egui::Ui, label: &str, value: &mut String, hint: &str) {
    ui.label(label);
    crate::kit::field::text_field(
        ui,
        ui.make_persistent_id(("open-form", label)),
        value,
        &crate::kit::field::Field {
            width: 360.0,
            hint,
            ..crate::kit::field::Field::default()
        },
    );
    ui.end_row();
}

fn form(ui: &mut egui::Ui, f: &mut OpenForm) {
    ui.horizontal(|ui| {
        ui.selectable_value(&mut f.mode, 0, "Checkpoint here");
        ui.selectable_value(&mut f.mode, 1, "Server on another machine");
        ui.selectable_value(&mut f.mode, 2, "Socket");
    });
    ui.separator();
    egui::Grid::new("open-form")
        .num_columns(2)
        .show(ui, |ui| match f.mode {
            0 => {
                text_row(ui, "Checkpoint", &mut f.checkpoint, "/path/to/design.sckpt");
                text_row(ui, "siliconcraft program", &mut f.sc, "siliconcraft");
                ui.label("");
                ui.checkbox(&mut f.live, "Run commands (--live)");
                ui.end_row();
            }
            1 => {
                text_row(ui, "Host", &mut f.host, "nas (as ssh takes it)");
                text_row(
                    ui,
                    "Run directory",
                    &mut f.run_dir,
                    "/path/on/the/host (holds session.sock)",
                );
                ui.label("");
                ui.checkbox(&mut f.start_remote, "Start the server on the host");
                ui.end_row();
                if f.start_remote {
                    text_row(
                        ui,
                        "siliconcraft on the host",
                        &mut f.remote_sc,
                        "siliconcraft",
                    );
                    text_row(
                        ui,
                        "Checkpoint on the host",
                        &mut f.checkpoint,
                        "/path/on/the/host/design.sckpt",
                    );
                    ui.label("");
                    ui.checkbox(&mut f.live, "Run commands (--live)");
                    ui.end_row();
                    if f.live {
                        text_row(
                            ui,
                            "Session directory",
                            &mut f.remote_work,
                            "a new directory on the host",
                        );
                    }
                }
            }
            _ => {
                text_row(ui, "Socket", &mut f.socket, "/path/to/session.sock");
            }
        });
}

/// Shows the open window when it is wanted, and opens what the user asks for.
pub fn window(ctx: &egui::Context, model: &mut Model, repaint: &Arc<dyn Fn() + Send + Sync>) {
    if !model.dialog {
        return;
    }
    let mut open = true;
    let mut go = false;
    egui::Window::new("Open")
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .show(ctx, |ui| {
            form(ui, &mut model.form);
            ui.separator();
            if let Some(e) = &model.open_error {
                ui.colored_label(crate::view_style::alert_color(ui.ctx()), e);
            }
            ui.horizontal(|ui| {
                if ui.button("Open").clicked() {
                    go = true;
                }
                if ui.button("Cancel").clicked() {
                    model.dialog = false;
                }
            });
        });
    if !open {
        model.dialog = false;
    }
    if go {
        match model.form.spec() {
            Ok(spec) => {
                model.open(spec, Arc::clone(repaint));
                model.dialog = false;
            }
            Err(e) => model.open_error = Some(e),
        }
    }
}
