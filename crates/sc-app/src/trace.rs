//! The trace channel: `tracing` events and spans for debugging and profiling.
//!
//! The runner opens a `tracing` span per step and `Live::phase` one per phase. Without a
//! subscriber they cost a branch. [`init_subscriber`] installs one registry with a text layer
//! that writes `trace.log` (filtered by an `EnvFilter` expression) and, built with `tracy`,
//! the Tracy layer. Trace output has no codes and no stability promise, and never changes a
//! deterministic output.

use std::fs::File;
use std::path::Path;
use std::sync::Mutex;

use sc_api::diag::Diagnostic;
use tracing_subscriber::EnvFilter;
use tracing_subscriber::Layer as _;
use tracing_subscriber::fmt::format::FmtSpan;
use tracing_subscriber::layer::SubscriberExt;

use crate::codes::BAD_TRACE_FILTER;
use crate::sink::io_error;

/// The environment variable with the filter when `--trace` is not given.
pub const LOG_ENV: &str = "SC_LOG";

/// Keeps the trace output open. Dropping it does not remove the subscriber.
#[derive(Debug)]
pub struct TraceGuard {
    _private: (),
}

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

fn parse_filter(text: &str) -> Result<EnvFilter, Diagnostic> {
    EnvFilter::try_new(text).map_err(|e| {
        Diagnostic::new(
            BAD_TRACE_FILTER,
            format!("the trace filter `{text}` is not valid: {e}"),
        )
    })
}

/// The subscriber for `trace` (a filter and the file to write) and `tracy`.
///
/// An empty filter takes the value of `SC_LOG`. With no filter at all there is no text layer.
fn build(
    trace: Option<(&str, &Path)>,
    profile: bool,
    env: Option<&str>,
) -> Result<impl tracing::Subscriber + Send + Sync + 'static, Diagnostic> {
    let text = match trace {
        Some((filter, path)) => resolve_filter(Some(filter), env).map(|f| (f, path)),
        None => None,
    };
    let fmt = match text {
        Some((filter, path)) => {
            let filter = parse_filter(&filter)?;
            let file = File::create(path).map_err(|e| io_error("create", path, &e))?;
            Some(
                tracing_subscriber::fmt::layer()
                    .with_writer(Mutex::new(file))
                    .with_ansi(false)
                    .with_span_events(FmtSpan::NEW)
                    .with_filter(filter),
            )
        }
        None => None,
    };
    #[cfg(feature = "tracy")]
    let tracy_layer = profile.then(tracing_tracy::TracyLayer::default);
    #[cfg(not(feature = "tracy"))]
    let _ = profile;
    let registry = tracing_subscriber::registry().with(fmt);
    #[cfg(feature = "tracy")]
    let registry = registry.with(tracy_layer);
    Ok(registry)
}

/// Installs the global subscriber: the text layer for `trace` (the filter and the file
/// `trace.log`) and the Tracy layer if `tracy` is set and the build has the feature. An empty
/// filter takes the value of `SC_LOG`; no filter and no `SC_LOG` writes no file.
///
/// A global subscriber that already exists is kept (the call then does nothing).
///
/// # Errors
/// `APP0415` for a filter that is not valid; `IO0002` if the file cannot be created. Nothing
/// is installed on an error.
pub fn init_subscriber(
    trace: Option<(&str, &Path)>,
    profile: bool,
) -> Result<TraceGuard, Diagnostic> {
    let env = std::env::var(LOG_ENV).ok();
    let subscriber = build(trace, profile, env.as_deref())?;
    // An error means a global subscriber already exists; keep it.
    let _ = tracing::subscriber::set_global_default(subscriber);
    Ok(TraceGuard { _private: () })
}

/// Installs the Tracy layer as the global `tracing` subscriber.
///
/// Calling it again, or after another global subscriber was set, does nothing.
#[cfg(feature = "tracy")]
pub fn init_tracy() {
    let _ = init_subscriber(None, true);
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
        let e = build(Some(("sc_app=notalevel", &path)), false, None)
            .err()
            .unwrap();
        assert_eq!(e.code().as_str(), "APP0415");
        assert!(e.message.contains("sc_app=notalevel"), "{}", e.message);
        assert!(!path.exists(), "nothing is created for a bad filter");
    }

    #[test]
    fn no_filter_writes_no_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("trace.log");
        build(Some(("", &path)), false, None).unwrap();
        build(None, false, Some("debug")).unwrap();
        assert!(!path.exists());
    }

    #[test]
    fn trace_log_gets_debug_lines_of_the_filtered_target() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("trace.log");
        let s = build(Some(("tracetest=debug", &path)), false, None).unwrap();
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

    #[test]
    fn sc_log_filter_applies_to_an_empty_trace_filter() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("trace.log");
        let s = build(Some(("", &path)), false, Some("tracetest=debug")).unwrap();
        tracing::subscriber::with_default(s, || {
            tracing::debug!(target: "tracetest", "from sc_log");
        });
        assert!(
            std::fs::read_to_string(&path)
                .unwrap()
                .contains("from sc_log")
        );
    }

    #[cfg(feature = "tracy")]
    #[test]
    fn init_tracy_installs() {
        init_tracy();
        init_tracy();
    }
}
