//! Incumbent Console shape with real admitted connected results.
use crate::{
    console::{Attachment, Presentation},
    session::Session,
};

pub(super) fn body(ui: &mut egui::Ui, session: &mut Session) {
    let valid = session.inspection_available();
    let disconnected = session.disconnected;
    let mut run = false;
    match session.console_attachment() {
        Attachment::Initializing => {
            ui.weak("Console initializing. Waiting for the connected display…");
        }
        Attachment::Finishing => {
            ui.weak(
                "Finishing the prior console parser. Commands are unavailable until it completes.",
            );
        }
        Attachment::Unavailable => {
            ui.weak("Console unavailable. Reopen the local session.");
        }
        Attachment::Ready(console) => {
            if matches!(&console.presentation,Presentation::Text(text) if text.as_str().starts_with(crate::console::HELP_NOTE))
            {
                ui.weak(crate::console::HELP_NOTE);
            }
            let height = (ui.available_height() - 58.0).max(0.0);
            egui::ScrollArea::vertical().max_height(height).auto_shrink([false, false]).stick_to_bottom(true).show(ui, |ui| {
                match &console.presentation {
                    Presentation::Fixed(message) => { ui.monospace(*message); }
                    Presentation::Text(text) => { ui.monospace(text.as_str().strip_prefix(crate::console::HELP_NOTE).and_then(|text|text.strip_prefix('\n')).unwrap_or(text.as_str())); }
                    Presentation::LocalError {kind,session,key,retry,identity,request} => {
                        if let Some(identity)=identity {ui.monospace(format!("operation {}:{} · request {:?}\nexpected: {:?}",identity.incarnation,identity.operation,request.map(|id|id.0),identity.expected));}
                        ui.monospace(format!("Console local {:?} ({})",kind,kind.code()));
                        ui.monospace("This submission was refused. Complete local details unavailable.");
                        ui.monospace(format!("session: {session:?}\nkey: {key:?}\nretry: {retry:?}"));
                    }
                    Presentation::Error(error, correlation) => {
                        if let Some((identity,request))=correlation {ui.monospace(format!("operation {}:{} · request {}\nexpected: {:?}",identity.incarnation,identity.operation,request.0,identity.expected));}
                        ui.monospace(format!("Server {:?} ({})", error.kind, error.kind.code()));
                        ui.monospace(&error.message);
                        ui.monospace(format!("session: {:?}\nkey: {:?}\nretry: {:?}", error.session, error.key, error.retry));
                    }
                    Presentation::Terminal { result, identity, request, .. } => {
                        ui.monospace(format!("operation {}:{} · request {}\nexpected: {:?}", identity.incarnation, identity.operation, request.0, identity.expected));
                        ui.monospace(format!("{:?} · recovery {:?} · readiness {:?} · publication {:?}\nresult key: {:?}", result.outcome, result.recovery, result.readiness, result.publication, result.key));
                        ui.monospace(result.raw_report());
                    }
                }
            });
            if disconnected {
                ui.weak("Disconnected. Reopen the local session to submit commands.");
            } else if console.parser_failed() {
                ui.weak("Console parser unavailable. Reopen the local session.");
            } else if !valid {
                ui.weak("Stale display. Resume or reopen before submitting commands.");
            } else if console.occupied() {
                ui.weak(
                    "Busy (-32007). A console operation is active; another line will be refused.",
                );
            } else if console.editor.refused {
                ui.weak("Input refused: UTF-8 bytes exceed the admitted editor capacity.");
            }
            if disconnected {
                ui.monospace(console.editor.as_str());
                return;
            }
            ui.horizontal(|ui| {
                ui.monospace("sc >");
                let id = console.editor_state_id(ui.ctx());
                let response = ui.add_sized(
                    [ui.available_width() - 50.0, 26.0],
                    egui::TextEdit::singleline(&mut console.editor)
                        .align(egui::Align2::LEFT_CENTER)
                        .font(egui::TextStyle::Monospace)
                        .id(id),
                );
                console.editor.finish_edit();
                if let Some(mut state) = egui::text_edit::TextEditState::load(ui.ctx(), response.id)
                {
                    state.clear_undoer();
                    state.store(ui.ctx(), response.id);
                }
                let entered =
                    response.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
                let clicked = ui
                    .add_enabled(valid && console.available(), egui::Button::new("Run"))
                    .clicked();
                if clicked || entered {
                    run = true;
                    response.request_focus();
                }
            });
        }
    }
    if run {
        session.run_console_line();
    }
}
