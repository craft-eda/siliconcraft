//! The state of one analysis (timing, clock tree, design rule check): one model, shown by the
//! chip in a panel header and in the status bar.

#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss,
    reason = "screen points, small counts and seconds between f32 and f64 are far below the precision limits"
)]

/// How far a run is.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Progress {
    /// A fraction from 0 to 1.
    Fraction(f32),
    /// The run cannot say.
    Indeterminate,
}

impl Progress {
    /// A fraction clamped to 0 to 1; a value that is not a number is indeterminate.
    #[must_use]
    pub fn from_fraction(f: f32) -> Self {
        if f.is_finite() {
            Self::Fraction(f.clamp(0.0, 1.0))
        } else {
            Self::Indeterminate
        }
    }

    /// Whole percent, when the fraction is known.
    #[must_use]
    pub fn percent(self) -> Option<u8> {
        match self {
            Self::Fraction(f) => Some((f.clamp(0.0, 1.0) * 100.0).round() as u8),
            Self::Indeterminate => None,
        }
    }
}

/// A run that is on its way.
#[derive(Clone, Debug, PartialEq)]
pub struct Run {
    /// What it is doing now.
    pub step: String,
    /// Seconds since it started.
    pub elapsed_secs: f64,
    /// How far it is.
    pub progress: Progress,
    /// The server accepts a cancel.
    pub cancellable: bool,
}

/// Why an analysis has no result: a short reason for the chip, one line for the header and a
/// diagnostic code when there is one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reason {
    /// The code, for example `CTR0303`.
    pub code: Option<String>,
    /// The short form for the chip (used when there is no code).
    pub short: String,
    /// One line for the panel header.
    pub line: String,
}

/// The state of one analysis.
#[derive(Clone, Debug, PartialEq)]
pub enum AnalysisState {
    /// No result for this design version.
    NotRun,
    /// A run for the current version.
    Running(Run),
    /// A result for the current version.
    Ready {
        /// The design version of the result.
        version: u64,
        /// Seconds since it was made.
        age_secs: f64,
    },
    /// The result is of an older version than the design.
    Stale {
        /// The version on screen.
        shown: u64,
        /// The design version.
        current: u64,
        /// Seconds since the shown result was made.
        age_secs: f64,
        /// The update to the current version; none when automatic update is off.
        update: Option<Run>,
    },
    /// The run failed.
    Failed(Reason),
    /// The server cannot run it.
    Unavailable(Reason),
}

/// The look of a chip.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChipKind {
    NotRun,
    Run,
    /// Running with no fraction.
    Indeterminate,
    Ready,
    /// Updating: dashed outline and a spinner.
    Stale,
    /// Stale with automatic update off.
    StaleOff,
    Failed,
    /// Not available.
    Na,
}

/// What a chip shows.
#[derive(Clone, Debug, PartialEq)]
pub struct ChipView {
    pub kind: ChipKind,
    pub text: String,
    /// The fraction of the bar; none draws no bar (the indeterminate kind has its own).
    pub fraction: Option<f32>,
}

/// `mm:ss`, or `h:mm:ss` from an hour on. Not a number or negative is 00:00.
#[must_use]
pub fn format_elapsed(secs: f64) -> String {
    let s = if secs.is_finite() && secs > 0.0 {
        secs as u64
    } else {
        0
    };
    if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
    } else {
        format!("{:02}:{:02}", s / 60, s % 60)
    }
}

/// `3 s ago`, `4 min ago`, `2 h ago`, `3 d ago`; under a second is `now`.
#[must_use]
pub fn format_age(secs: f64) -> String {
    let s = if secs.is_finite() && secs > 0.0 {
        secs as u64
    } else {
        0
    };
    match s {
        0 => "now".to_owned(),
        1..=59 => format!("{s} s ago"),
        60..=3599 => format!("{} min ago", s / 60),
        3600..=86399 => format!("{} h ago", s / 3600),
        _ => format!("{} d ago", s / 86400),
    }
}

impl Run {
    fn line(&self) -> String {
        format!("{} · {}", self.step, format_elapsed(self.elapsed_secs))
    }
}

impl AnalysisState {
    /// The chip of this state.
    #[must_use]
    pub fn chip(&self) -> ChipView {
        let view = |kind, text: String, fraction| ChipView {
            kind,
            text,
            fraction,
        };
        match self {
            Self::NotRun => view(ChipKind::NotRun, "not run".into(), None),
            Self::Running(run) => match run.progress.percent() {
                Some(p) => view(ChipKind::Run, format!("{p}%"), Some(f32::from(p) / 100.0)),
                None => view(
                    ChipKind::Indeterminate,
                    if run.step.is_empty() {
                        "running".into()
                    } else {
                        run.step.clone()
                    },
                    None,
                ),
            },
            Self::Ready { version, age_secs } => view(
                ChipKind::Ready,
                format!("v{version} · {}", format_age(*age_secs)),
                None,
            ),
            Self::Stale {
                shown,
                current,
                update: Some(run),
                ..
            } => {
                let _ = shown;
                if let Some(p) = run.progress.percent() {
                    view(
                        ChipKind::Stale,
                        format!("v{current} {p}%"),
                        Some(f32::from(p) / 100.0),
                    )
                } else {
                    view(ChipKind::Stale, format!("v{current}"), None)
                }
            }
            Self::Stale {
                shown,
                current,
                update: None,
                ..
            } => view(
                ChipKind::StaleOff,
                format!("v{shown}, design is v{current}"),
                None,
            ),
            Self::Failed(r) => view(
                ChipKind::Failed,
                r.code.clone().unwrap_or_else(|| r.short.clone()),
                None,
            ),
            Self::Unavailable(r) => view(ChipKind::Na, r.short.clone(), None),
        }
    }

    /// The lines of the panel header after the chip: what it is doing, which version is on
    /// screen, why there is nothing.
    #[must_use]
    pub fn info(&self) -> Vec<String> {
        match self {
            Self::NotRun | Self::Ready { .. } => Vec::new(),
            Self::Running(run) => vec![run.line()],
            Self::Stale {
                shown,
                current,
                age_secs,
                update,
            } => {
                let showing = format!(
                    "Showing v{shown}, {}",
                    format_age(*age_secs).replace(" ago", " old")
                );
                match update {
                    Some(run) => vec![format!("Updating to v{current}"), run.line(), showing],
                    None => vec![showing],
                }
            }
            Self::Failed(r) | Self::Unavailable(r) => vec![r.line.clone()],
        }
    }

    /// The step and time of a run, for the hover text of a running chip.
    #[must_use]
    pub fn hover(&self) -> Option<String> {
        match self {
            Self::Running(run)
            | Self::Stale {
                update: Some(run), ..
            } => Some(run.line()),
            Self::Failed(r) | Self::Unavailable(r) => Some(r.line.clone()),
            _ => None,
        }
    }

    /// The run that a cancel would stop, when the server accepts one.
    #[must_use]
    pub fn cancellable(&self) -> bool {
        matches!(
            self,
            Self::Running(Run {
                cancellable: true,
                ..
            }) | Self::Stale {
                update: Some(Run {
                    cancellable: true,
                    ..
                }),
                ..
            }
        )
    }

    /// The old result stays on screen under this state, dimmed.
    #[must_use]
    #[cfg(test)]
    pub(crate) fn dims_body(&self) -> bool {
        matches!(self, Self::Stale { .. })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(step: &str, secs: f64, progress: Progress) -> Run {
        Run {
            step: step.into(),
            elapsed_secs: secs,
            progress,
            cancellable: true,
        }
    }

    #[test]
    fn progress_clamps_and_rejects_bad_numbers() {
        assert_eq!(Progress::from_fraction(0.614).percent(), Some(61));
        assert_eq!(Progress::from_fraction(-3.0).percent(), Some(0));
        assert_eq!(Progress::from_fraction(7.0).percent(), Some(100));
        assert_eq!(Progress::from_fraction(f32::NAN), Progress::Indeterminate);
        assert_eq!(
            Progress::from_fraction(f32::INFINITY),
            Progress::Indeterminate
        );
        assert_eq!(Progress::Indeterminate.percent(), None);
    }

    #[test]
    fn elapsed_and_age_read_like_the_mock_up() {
        assert_eq!(format_elapsed(0.0), "00:00");
        assert_eq!(format_elapsed(14.9), "00:14");
        assert_eq!(format_elapsed(125.0), "02:05");
        assert_eq!(format_elapsed(3725.0), "1:02:05");
        assert_eq!(format_elapsed(f64::NAN), "00:00");
        assert_eq!(format_elapsed(-5.0), "00:00");
        assert_eq!(format_age(0.4), "now");
        assert_eq!(format_age(3.0), "3 s ago");
        assert_eq!(format_age(59.9), "59 s ago");
        assert_eq!(format_age(60.0), "1 min ago");
        assert_eq!(format_age(240.0), "4 min ago");
        assert_eq!(format_age(7300.0), "2 h ago");
        assert_eq!(format_age(200_000.0), "2 d ago");
        assert_eq!(format_age(f64::INFINITY), "now");
    }

    #[test]
    fn every_state_has_its_chip() {
        let c = AnalysisState::NotRun.chip();
        assert_eq!(
            (c.kind, c.text.as_str(), c.fraction),
            (ChipKind::NotRun, "not run", None)
        );
        let c = AnalysisState::Running(run("Propagating arrivals", 14.0, Progress::Fraction(0.61)))
            .chip();
        assert_eq!(
            (c.kind, c.text.as_str(), c.fraction),
            (ChipKind::Run, "61%", Some(0.61))
        );
        let c = AnalysisState::Running(run("Tracing", 3.0, Progress::Indeterminate)).chip();
        assert_eq!(
            (c.kind, c.text.as_str(), c.fraction),
            (ChipKind::Indeterminate, "Tracing", None)
        );
        let c = AnalysisState::Running(run("", 3.0, Progress::Indeterminate)).chip();
        assert_eq!(c.text, "running");
        let c = AnalysisState::Ready {
            version: 12,
            age_secs: 3.0,
        }
        .chip();
        assert_eq!(
            (c.kind, c.text.as_str()),
            (ChipKind::Ready, "v12 · 3 s ago")
        );
        let stale = AnalysisState::Stale {
            shown: 12,
            current: 13,
            age_secs: 52.0,
            update: Some(run("Propagating arrivals", 6.0, Progress::Fraction(0.61))),
        };
        let c = stale.chip();
        assert_eq!(
            (c.kind, c.text.as_str(), c.fraction),
            (ChipKind::Stale, "v13 61%", Some(0.61))
        );
        let off = AnalysisState::Stale {
            shown: 12,
            current: 13,
            age_secs: 240.0,
            update: None,
        };
        let c = off.chip();
        assert_eq!(
            (c.kind, c.text.as_str()),
            (ChipKind::StaleOff, "v12, design is v13")
        );
        let failed = AnalysisState::Failed(Reason {
            code: Some("CTR0303".into()),
            short: "failed".into(),
            line: "No timing constraints in this design".into(),
        });
        let c = failed.chip();
        assert_eq!((c.kind, c.text.as_str()), (ChipKind::Failed, "CTR0303"));
        let no_code = AnalysisState::Failed(Reason {
            code: None,
            short: "failed".into(),
            line: "x".into(),
        });
        assert_eq!(no_code.chip().text, "failed");
        let na = AnalysisState::Unavailable(Reason {
            code: None,
            short: "ideal clocks".into(),
            line: "The design has no clock tree yet".into(),
        });
        let c = na.chip();
        assert_eq!((c.kind, c.text.as_str()), (ChipKind::Na, "ideal clocks"));
    }

    #[test]
    fn stale_without_a_fraction_shows_the_target_version_only() {
        let s = AnalysisState::Stale {
            shown: 12,
            current: 13,
            age_secs: 1.0,
            update: Some(run("x", 1.0, Progress::Indeterminate)),
        };
        let c = s.chip();
        assert_eq!(
            (c.kind, c.text.as_str(), c.fraction),
            (ChipKind::Stale, "v13", None)
        );
    }

    #[test]
    fn info_lines_say_what_is_going_on() {
        assert_eq!(AnalysisState::NotRun.info().len(), 0);
        assert_eq!(
            AnalysisState::Ready {
                version: 1,
                age_secs: 1.0
            }
            .info()
            .len(),
            0
        );
        let r = AnalysisState::Running(run("Tracing clock network", 3.0, Progress::Indeterminate));
        assert_eq!(r.info(), ["Tracing clock network · 00:03"]);
        let stale = AnalysisState::Stale {
            shown: 12,
            current: 13,
            age_secs: 52.0,
            update: Some(run("Propagating arrivals", 6.0, Progress::Fraction(0.5))),
        };
        assert_eq!(
            stale.info(),
            [
                "Updating to v13",
                "Propagating arrivals · 00:06",
                "Showing v12, 52 s old"
            ]
        );
        let off = AnalysisState::Stale {
            shown: 12,
            current: 13,
            age_secs: 240.0,
            update: None,
        };
        assert_eq!(off.info(), ["Showing v12, 4 min old"]);
        let na = AnalysisState::Unavailable(Reason {
            code: None,
            short: "not served".into(),
            line: "Timing is not served by this session".into(),
        });
        assert_eq!(na.info(), ["Timing is not served by this session"]);
        assert_eq!(
            na.hover().as_deref(),
            Some("Timing is not served by this session")
        );
    }

    #[test]
    fn cancel_and_dimming_follow_the_state() {
        let mut r = run("x", 1.0, Progress::Indeterminate);
        assert!(AnalysisState::Running(r.clone()).cancellable());
        r.cancellable = false;
        assert!(!AnalysisState::Running(r.clone()).cancellable());
        let stale = AnalysisState::Stale {
            shown: 1,
            current: 2,
            age_secs: 1.0,
            update: Some(run("x", 1.0, Progress::Indeterminate)),
        };
        assert!(stale.cancellable() && stale.dims_body());
        let off = AnalysisState::Stale {
            shown: 1,
            current: 2,
            age_secs: 1.0,
            update: None,
        };
        assert!(!off.cancellable() && off.dims_body());
        assert!(!AnalysisState::NotRun.cancellable() && !AnalysisState::NotRun.dims_body());
        assert!(
            !AnalysisState::Ready {
                version: 1,
                age_secs: 0.0
            }
            .dims_body()
        );
    }
}
