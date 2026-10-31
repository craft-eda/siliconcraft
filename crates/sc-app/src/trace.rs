//! The trace channel: `tracing` events and spans for debugging and profiling.
//!
//! The runner opens a `tracing` span per step and `Live::phase` one per phase. Without a
//! subscriber they cost a branch. [`init_subscriber`] installs one registry with a text layer
//! that writes `trace.log` (filtered by an `EnvFilter` expression) and, built with `tracy`,
//! the Tracy layer. Trace output has no codes and no stability promise, and never changes a
//! deterministic output.

use std::fs::File;
use std::io::Write;
use std::path::Path;
use std::sync::Mutex;

use sc_api::diag::Diagnostic;
use tracing_subscriber::EnvFilter;
use tracing_subscriber::Layer as _;
use tracing_subscriber::fmt::format::FmtSpan;
use tracing_subscriber::layer::SubscriberExt;

use crate::codes::{BAD_TRACE_FILTER, TRACE_ALREADY_SET};
use crate::sink::io_error;

/// The environment variable with the filter when `--trace` is not given.
pub const LOG_ENV: &str = "SC_LOG";

/// The filter text to use: `trace` if it is not empty, else `env` (the value of `SC_LOG`) if
/// it is not empty, else none.
#[must_use]
pub fn resolve_filter(trace: Option<&str>, env: Option<&str>) -> Option<String> {
    [trace, env]
        .into_iter()
        .flatten()
        .map(str::trim)
        .find(|s| !s.is_empty())
        .map(str::to_owned)
}

/// Parses a trace filter (`--trace` or `SC_LOG`). A caller checks the filter with it before
/// it claims a run directory.
///
/// # Errors
/// `APP0415` if `text` is not a valid filter.
pub fn parse_filter(text: &str) -> Result<EnvFilter, Diagnostic> {
    EnvFilter::try_new(text).map_err(|e| {
        Diagnostic::new(
            BAD_TRACE_FILTER,
            format!("the trace filter `{text}` is not valid: {e}"),
        )
    })
}

/// The subscriber for a trace `filter` (from `--trace`, or empty), the file `path` to write
/// and `profile` (Tracy). An empty `filter` takes `env` (the value of `SC_LOG`). Without a
/// filter or without a path there is no text layer and no file. With a text layer, `also`
/// gets the same lines (the trace pane of the terminal UI).
fn build(
    filter: Option<&str>,
    path: Option<&Path>,
    profile: bool,
    env: Option<&str>,
    also: Option<Box<dyn Write + Send>>,
) -> Result<impl tracing::Subscriber + Send + Sync + 'static, Diagnostic> {
    let resolved = resolve_filter(filter, env);
    let second = match (&resolved, path, also) {
        (Some(text), Some(_), Some(w)) => Some(
            tracing_subscriber::fmt::layer()
                .with_writer(Mutex::new(w))
                .with_ansi(false)
                .with_span_events(FmtSpan::NEW)
                .with_filter(parse_filter(text)?),
        ),
        _ => None,
    };
    let fmt = match (resolved, path) {
        (Some(text), Some(path)) => {
            let filter = parse_filter(&text)?;
            let file = File::create(path).map_err(|e| io_error("create", path, &e))?;
            Some(
                tracing_subscriber::fmt::layer()
                    .with_writer(Mutex::new(file))
                    .with_ansi(false)
                    .with_span_events(FmtSpan::NEW)
                    .with_filter(filter),
            )
        }
        _ => None,
    };
    #[cfg(feature = "tracy")]
    let tracy_layer = profile.then(tracing_tracy::TracyLayer::default);
    #[cfg(not(feature = "tracy"))]
    let _ = profile;
    let registry = tracing_subscriber::registry().with(fmt).with(second);
    #[cfg(feature = "tracy")]
    let registry = registry.with(tracy_layer);
    Ok(registry)
}

/// Installs the global subscriber: the text layer for `filter` (from `--trace`; empty takes
/// `SC_LOG`) writing to `path`, and the Tracy layer if `profile` is set and the build has the
/// feature. Without a filter or without a path no file is written.
///
/// # Errors
/// `APP0415` for a filter that is not valid; `APP0416` if a text layer is wanted and a global
/// subscriber is installed already (the file is then not touched); `IO0002` if the file
/// cannot be created. Nothing is installed on an error. Without a text layer, an existing
/// global subscriber is kept and the call does nothing.
pub fn init_subscriber(
    filter: Option<&str>,
    path: Option<&Path>,
    profile: bool,
) -> Result<(), Diagnostic> {
    init_subscriber_with(filter, path, profile, None)
}

/// [`init_subscriber`], and with a text layer the same lines also go to `also` (the trace
/// pane of the interactive terminal UI).
///
/// # Errors
/// The errors of [`init_subscriber`].
pub fn init_subscriber_with(
    filter: Option<&str>,
    path: Option<&Path>,
    profile: bool,
    also: Option<Box<dyn Write + Send>>,
) -> Result<(), Diagnostic> {
    let env = std::env::var(LOG_ENV).ok();
    let wanted = resolve_filter(filter, env.as_deref()).is_some() && path.is_some();
    let already = || {
        Diagnostic::new(
            TRACE_ALREADY_SET,
            "a trace subscriber is installed already, so the trace output cannot start",
        )
    };
    if wanted && tracing::dispatcher::has_been_set() {
        return Err(already());
    }
    let subscriber = build(filter, path, profile, env.as_deref(), also)?;
    match tracing::subscriber::set_global_default(subscriber) {
        Err(_) if wanted => Err(already()),
        _ => Ok(()),
    }
}

/// Installs the Tracy layer as the global `tracing` subscriber.
///
/// Calling it again, or after another global subscriber was set, does nothing.
#[cfg(feature = "tracy")]
pub fn init_tracy() {
    let _ = init_subscriber(None, None, true);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sc_log_is_used_without_trace() {
        assert_eq!(
            resolve_filter(None, Some("a=debug")).as_deref(),
            Some("a=debug")
        );
        assert_eq!(
            resolve_filter(Some(""), Some("a=debug")).as_deref(),
            Some("a=debug")
        );
        assert_eq!(
            resolve_filter(Some("b=trace"), Some("a=debug")).as_deref(),
            Some("b=trace")
        );
        assert_eq!(resolve_filter(Some(" "), None), None);
        assert_eq!(resolve_filter(None, None), None);
    }

    #[test]
    fn bad_trace_filter_is_app0415() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("trace.log");
        let e = build(Some("sc_app=notalevel"), Some(&path), false, None, None)
            .err()
            .unwrap();
        assert_eq!(e.code().as_str(), "APP0415");
        assert!(e.message.contains("sc_app=notalevel"), "{}", e.message);
        assert!(!path.exists(), "nothing is created for a bad filter");
        let e = build(None, Some(&path), false, Some("x=nope"), None)
            .err()
            .unwrap();
        assert_eq!(e.code().as_str(), "APP0415", "a bad SC_LOG too");
        assert_eq!(
            parse_filter("a=b=c").unwrap_err().code().as_str(),
            "APP0415"
        );
        assert!(parse_filter("synth.logic_opt=debug,info").is_ok());
    }

    #[test]
    fn no_filter_or_no_path_writes_no_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("trace.log");
        build(Some(""), Some(&path), false, None, None).unwrap();
        build(None, Some(&path), false, None, None).unwrap();
        build(Some("debug"), None, false, None, None).unwrap();
        assert!(!path.exists());
    }

    #[test]
    fn trace_log_gets_debug_lines_of_the_filtered_target() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("trace.log");
        let s = build(Some("tracetest=debug"), Some(&path), false, None, None).unwrap();
        tracing::subscriber::with_default(s, || {
            tracing::debug!(target: "tracetest", "seen {}", 7);
            tracing::debug!(target: "othertarget", "hidden");
            tracing::trace!(target: "tracetest", "too fine");
        });
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("seen 7"), "{text}");
        assert!(
            !text.contains("hidden") && !text.contains("too fine"),
            "{text}"
        );
    }

    /// A writer whose bytes the test can read.
    #[derive(Clone, Default)]
    struct Shared(std::sync::Arc<Mutex<Vec<u8>>>);

    impl Write for Shared {
        fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(b);
            Ok(b.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn the_second_writer_gets_the_lines_of_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("trace.log");
        let pane = Shared::default();
        let s = build(
            Some("tracetest=debug"),
            Some(&path),
            false,
            None,
            Some(Box::new(pane.clone())),
        )
        .unwrap();
        tracing::subscriber::with_default(s, || {
            tracing::debug!(target: "tracetest", "seen {}", 8);
            tracing::debug!(target: "othertarget", "hidden");
        });
        let text = String::from_utf8(pane.0.lock().unwrap().clone()).unwrap();
        assert!(
            text.contains("seen 8") && !text.contains("hidden"),
            "{text}"
        );
        assert!(std::fs::read_to_string(&path).unwrap().contains("seen 8"));
    }

    #[test]
    fn sc_log_filter_applies_without_a_trace_filter() {
        let dir = tempfile::tempdir().unwrap();
        for filter in [None, Some("")] {
            let path = dir.path().join(format!("trace{}.log", filter.is_some()));
            let s = build(filter, Some(&path), false, Some("tracetest=debug"), None).unwrap();
            tracing::subscriber::with_default(s, || {
                tracing::debug!(target: "tracetest", "from sc_log");
            });
            assert!(
                std::fs::read_to_string(&path)
                    .unwrap()
                    .contains("from sc_log")
            );
        }
    }

    #[test]
    fn a_trace_filter_wins_over_sc_log() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("trace.log");
        let s = build(
            Some("tracetest=debug"),
            Some(&path),
            false,
            Some("off"),
            None,
        )
        .unwrap();
        tracing::subscriber::with_default(s, || {
            tracing::debug!(target: "tracetest", "from trace");
        });
        assert!(
            std::fs::read_to_string(&path)
                .unwrap()
                .contains("from trace")
        );
    }

    #[cfg(feature = "tracy")]
    #[test]
    fn init_tracy_installs() {
        init_tracy();
        init_tracy();
    }
}
