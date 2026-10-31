//! Safe observation presentation in the incumbent status and Diagnostics surfaces.
use crate::events::{Attachment, Bank, Finality, Issue, Kind};
use sc_api::diag::Severity;
use sc_view::observation::{DiagnosticDisposition, ObservedStepState, StreamState};

fn state(state: ObservedStepState) -> &'static str {
    match state {
        ObservedStepState::Idle => "Idle",
        ObservedStepState::Running => "Running",
        ObservedStepState::Disabled => "Disabled",
        ObservedStepState::Ok => "Completed",
        ObservedStepState::Failed => "Failed",
        ObservedStepState::Ended => "Ended",
    }
}
fn severity(severity: Severity) -> &'static str {
    match severity {
        Severity::Error => "error",
        Severity::Warning => "warning",
        Severity::Note => "note",
    }
}
fn progress(done: u64, total: u64) -> String {
    if total == 0 {
        format!("{done} units · total unavailable")
    } else {
        format!("{done} / {total} units")
    }
}
fn compact(attachment: &Attachment) -> String {
    match attachment {
        Attachment::Initializing => "Waiting for session observations…".into(),
        Attachment::Unavailable => "Activity unavailable".into(),
        Attachment::Refused => "Observation details unavailable (-32004)".into(),
        Attachment::Ready(events) => {
            let bank = events.bank();
            if let Some(current) = &bank.current {
                format!(
                    "{} · {} · {}",
                    state(current.state),
                    bank.current_step().unwrap_or("No current attempt"),
                    progress(current.progress.done, current.progress.total)
                )
            } else {
                "Waiting for session observations…".into()
            }
        }
    }
}
pub(crate) fn status(ui: &mut egui::Ui, attachment: &Attachment, width: f32) {
    ui.add_sized(
        [width, 18.0],
        egui::Label::new(compact(attachment))
            .truncate()
            .show_tooltip_when_elided(false),
    )
    .on_hover_ui(|ui| diagnostics(ui, attachment));
}
fn current(ui: &mut egui::Ui, bank: &Bank) {
    let Some(current) = &bank.current else {
        ui.label("Waiting for session observations…");
        return;
    };
    ui.label(bank.current_step().unwrap_or("No current attempt"));
    if current.step_truncated {
        ui.label("Activity label truncated");
    }
    ui.label(format!("State: {}", state(current.state)));
    if let Some(attempt) = current.attempt {
        ui.label(format!("Attempt: {attempt}"));
    }
    ui.label(format!(
        "Root progress: {}",
        progress(current.progress.done, current.progress.total)
    ));
    ui.label(format!(
        "Readiness: {:?} · Publication: {:?}",
        current.readiness, current.publication
    ));
    ui.label("Current observation key (separate from displayed geometry)");
    if let Some(key) = current.key {
        ui.monospace(format!("{key:?}"));
    } else {
        ui.label("Current observation key unavailable");
    }
    match bank.stream {
        StreamState::Live => {}
        StreamState::Ended => {
            ui.label("Observation stream ended");
        }
        StreamState::Exhausted => {
            ui.label("Observation numbering exhausted");
        }
    }
}
pub(crate) fn diagnostics(ui: &mut egui::Ui, attachment: &Attachment) {
    ui.label(egui::RichText::new("Session activity").strong());
    let Attachment::Ready(events) = attachment else {
        ui.label(match attachment {
            Attachment::Unavailable => crate::events::UNAVAILABLE,
            Attachment::Refused => crate::events::DETAILS_UNAVAILABLE,
            _ => "Waiting for session observations…",
        });
        return;
    };
    let bank = events.bank();
    current(ui, bank);
    match &events.issue {
        Issue::None => {}
        Issue::Fixed(message) => {
            ui.label(*message);
        }
        Issue::Error(error) => {
            ui.label(format!(
                "{} · {:?} ({})",
                if events.delivery_stopped() {
                    "Observation delivery stopped. Reopen the session"
                } else {
                    "Observations delayed"
                },
                error.kind,
                error.kind.code()
            ));
            ui.label(&error.message);
            if let Some(retry) = &error.retry {
                ui.label(format!("Retry: {retry:?}"));
            }
        }
    }
    ui.add_space(8.0);
    ui.label(egui::RichText::new("Engine diagnostic observations").strong());
    ui.label("Policy receipts describe diagnostic reporting. The Console shows the command outcome and complete report.");
    if bank.omitted > 0 {
        ui.label(format!(
            "Older observation rows omitted by GUI limit: {}",
            bank.omitted
        ));
    }
    if bank.rows.is_empty() {
        ui.label("No diagnostic observations received.");
    }
    for (index, row) in bank.rows.iter().enumerate() {
        ui.separator();
        match row.kind {
            Kind::Gap { first, last } => {
                ui.label(format!(
                    "Observation history unavailable: sequences {first} through {last}"
                ));
            }
            Kind::Diagnostic {
                session,
                id,
                code,
                code_len,
                declared,
                finality,
            } => {
                let code = std::str::from_utf8(&code[..usize::from(code_len)]).unwrap_or("");
                ui.label(
                    egui::RichText::new(format!("{code} · declared {}", severity(declared)))
                        .strong(),
                );
                match finality {
                    Finality::Preview(receipt) => {
                        ui.label(receipt.text());
                    }
                    Finality::Final(DiagnosticDisposition::Suppressed, _) => {
                        ui.label("Policy final · suppressed");
                    }
                    Finality::Final(DiagnosticDisposition::Reported, Some(reported)) => {
                        ui.label(format!("Policy final · reported {}", severity(reported)));
                    }
                    Finality::Final(DiagnosticDisposition::Reported, None) => {
                        ui.label("Policy final · reported severity unavailable");
                    }
                }
                ui.label(bank.summary(index).unwrap_or("Summary unavailable"));
                if row.summary_truncated {
                    ui.label("Summary truncated");
                }
                ui.label(bank.step(index));
                if row.step_truncated {
                    ui.label("Activity label truncated");
                }
                ui.monospace(format!(
                    "session {session:?} · attempt {} · {:?} · task {:?} · diagnostic {}",
                    id.attempt, id.origin, id.task, id.seq
                ));
                ui.label(format!(
                    "First observation {} · last receipt {}",
                    row.first_seen, row.last_receipt
                ));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn observation_progress_labels_are_exact_and_never_invent_percentages() {
        assert_eq!(progress(3, 0), "3 units · total unavailable");
        assert_eq!(progress(3, 10), "3 / 10 units");
        assert_eq!(progress(12, 10), "12 / 10 units");
        assert_eq!(compact(&Attachment::Unavailable), "Activity unavailable");
    }
}
