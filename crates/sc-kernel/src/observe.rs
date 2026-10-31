//! Borrowed, allocation-free offers from the single command producer.

use sc_api::{diag::Severity, event::DiagnosticToken};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OfferResult {
    Accepted,
    Dropped,
}

#[derive(Clone, Copy, Debug)]
pub struct DiagnosticPreview<'a> {
    pub token: DiagnosticToken,
    pub code: &'a str,
    pub declared: Severity,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DiagnosticOrigin {
    Env,
    Boundary,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ObservedStepState {
    Idle,
    Running,
    Disabled,
    Ok,
    Failed,
    Ended,
}

#[derive(Clone, Copy, Debug)]
pub enum ObservationRef<'a> {
    BeginAttempt {
        attempt: u64,
        registered_id: Option<&'static str>,
    },
    Progress {
        done: u64,
        total: u64,
    },
    DiagnosticPreview(DiagnosticPreview<'a>),
    DiagnosticFinal {
        origin: DiagnosticOrigin,
        token: DiagnosticToken,
        code: &'a str,
        declared: Severity,
        final_severity: Option<Severity>,
    },
    StepState {
        state: ObservedStepState,
    },
}

/// A unique movable relay. Shared access does not permit offers.
pub trait ObservationSink: std::fmt::Debug + Send + Sync {
    fn try_offer(&mut self, offer: ObservationRef<'_>) -> OfferResult;
}
