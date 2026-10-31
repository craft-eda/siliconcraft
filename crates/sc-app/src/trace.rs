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
    let tracy_layer = profile.then(tracy::layers);
    #[cfg(not(feature = "tracy"))]
    let _ = profile;
    let registry = tracing_subscriber::registry().with(fmt).with(second);
    #[cfg(feature = "tracy")]
    let registry = registry.with(tracy_layer.map(|(zones, rest)| zones.and_then(rest)));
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
    if let Some(secs) = std::env::var(TRACY_WAIT_ENV)
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        && !tracy::wait_connected(std::time::Duration::from_secs(secs))
    {
        eprintln!("note: no Tracy client connected within {secs} s; going on without a trace");
    }
}

/// The environment variable with the seconds `init_tracy` waits for a Tracy viewer or capture
/// to connect. The Tracy layer records nothing until a client connects, so a short run needs the
/// capture connected before its first span. Unset in normal runs; `bench corpus profile` sets
/// it. After the time the run goes on without a trace (a note on stderr).
pub const TRACY_WAIT_ENV: &str = "SC_TRACY_WAIT";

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

    #[cfg(feature = "tracy")]
    #[test]
    fn waiting_without_a_client_ends_at_the_limit() {
        assert!(!tracy::wait_connected(std::time::Duration::from_millis(
            100
        )));
        assert!(!tracy::wait_connected(std::time::Duration::ZERO));
    }
}

/// The Tracy side: dynamic zone names for steps and phases, zone text for the other fields,
/// the memory profile and a plot of the resident set. Nothing here is built without the
/// `tracy` feature, and nothing here reads or changes a result.
#[cfg(feature = "tracy")]
pub mod tracy {
    use std::cell::RefCell;

    use tracing::span::Attributes;
    use tracing_subscriber::Layer;
    use tracing_subscriber::filter::filter_fn;
    use tracing_subscriber::layer::Context;
    use tracing_subscriber::registry::LookupSpan;
    use tracing_tracy::client::{Client, PlotConfiguration, PlotFormat, PlotName, Span};

    /// The global allocator of the memory profile (`sc-cli` feature `tracy-alloc`): the system allocator with a Tracy memory
    /// profile and no call stack (a call stack on every allocation is costly).
    pub type ProfiledSystem = tracing_tracy::client::ProfiledAllocator<std::alloc::System>;

    /// Waits until a Tracy client is connected, at most `limit`. Returns whether it is.
    #[must_use]
    pub fn wait_connected(limit: std::time::Duration) -> bool {
        let _ = Client::start();
        // Counted in polls, not read from a clock: the wait never reaches a result.
        let poll = std::time::Duration::from_millis(20);
        let polls = limit.as_millis() / poll.as_millis();
        for _ in 0..polls {
            if Client::is_connected() {
                return true;
            }
            std::thread::sleep(poll);
        }
        Client::is_connected()
    }

    /// The profiled allocator for `#[global_allocator]`.
    #[must_use]
    pub const fn profiled_system() -> ProfiledSystem {
        ProfiledSystem::new(std::alloc::System, 0)
    }

    /// The Tracy config: the fields of a span go into the zone text, not into the zone name.
    #[derive(Default)]
    struct Fields(tracing_subscriber::fmt::format::DefaultFields);

    impl tracing_tracy::Config for Fields {
        type Formatter = tracing_subscriber::fmt::format::DefaultFields;
        fn formatter(&self) -> &Self::Formatter {
            &self.0
        }
        fn format_fields_in_zone_name(&self) -> bool {
            false
        }
    }

    /// Spans that [`Zones`] names itself.
    fn is_named(name: &str) -> bool {
        name == "step" || name == "phase"
    }

    /// The label of a step or phase zone, kept on its span.
    struct Label {
        text: String,
        is_step: bool,
    }

    /// The zone label: the step path, or `<step> \u{203a} <phase>` for a phase inside a step.
    fn label(step: Option<&str>, own: &str) -> String {
        match step {
            Some(step) => format!("{step} \u{203a} {own}"),
            None => own.to_owned(),
        }
    }

    /// Reads the one string field (`path` of a step, `name` of a phase).
    struct Pick(String);

    impl tracing::field::Visit for Pick {
        fn record_str(&mut self, _: &tracing::field::Field, value: &str) {
            value.clone_into(&mut self.0);
        }
        fn record_debug(&mut self, _: &tracing::field::Field, value: &dyn std::fmt::Debug) {
            if self.0.is_empty() {
                self.0 = format!("{value:?}");
            }
        }
    }

    thread_local! {
        /// The open step and phase zones of this thread.
        static OPEN: RefCell<Vec<(u64, Option<Span>)>> = const { RefCell::new(Vec::new()) };
    }

    /// Opens a Tracy zone named by the step path (`map`) or by `<step> › <phase>` for every
    /// step and phase span, and plots the resident set at each boundary.
    struct Zones {
        rss: PlotName,
    }

    impl Zones {
        fn plot(&self) {
            if !Client::is_connected() {
                return;
            }
            if let (Some(c), Some(kb)) = (Client::running(), resident_kib()) {
                #[allow(clippy::cast_precision_loss)]
                c.plot(self.rss, kb as f64 * 1024.0);
            }
        }
    }

    impl<S: tracing::Subscriber + for<'a> LookupSpan<'a>> Layer<S> for Zones {
        fn on_new_span(&self, attrs: &Attributes<'_>, id: &tracing::span::Id, ctx: Context<'_, S>) {
            let name = attrs.metadata().name();
            if !is_named(name) {
                return;
            }
            let Some(span) = ctx.span(id) else { return };
            let mut pick = Pick(String::new());
            attrs.record(&mut pick);
            let is_step = name == "step";
            let step = if is_step {
                None
            } else {
                span.scope().skip(1).find_map(|s| {
                    s.extensions()
                        .get::<Label>()
                        .filter(|l| l.is_step)
                        .map(|l| l.text.clone())
                })
            };
            let text = label(step.as_deref(), &pick.0);
            span.extensions_mut().insert(Label { text, is_step });
        }

        fn on_enter(&self, id: &tracing::span::Id, ctx: Context<'_, S>) {
            let Some(span) = ctx.span(id) else { return };
            let ext = span.extensions();
            let Some(label) = ext.get::<Label>() else {
                return;
            };
            let zone = Client::running().map(|client| {
                let meta = span.metadata();
                client.span_alloc(
                    Some(&label.text),
                    "",
                    meta.file().unwrap_or("<not available>"),
                    meta.line().unwrap_or(0),
                    0,
                )
            });
            OPEN.with(|o| o.borrow_mut().push((id.into_u64(), zone)));
            self.plot();
        }

        fn on_exit(&self, id: &tracing::span::Id, ctx: Context<'_, S>) {
            let Some(span) = ctx.span(id) else { return };
            if span.extensions().get::<Label>().is_none() {
                return;
            }
            // Pop only the zone of this span; a span that never pushed leaves the stack alone.
            let zone = OPEN.with(|o| {
                let mut o = o.borrow_mut();
                if o.last().is_some_and(|(top, _)| *top == id.into_u64()) {
                    o.pop()
                } else {
                    None
                }
            });
            drop(zone);
            self.plot();
        }
    }

    /// The resident set of this process in KiB (`VmRSS` of `/proc/self/status`).
    fn resident_kib() -> Option<u64> {
        let text = std::fs::read_to_string("/proc/self/status").ok()?;
        text.lines()
            .find_map(|l| l.strip_prefix("VmRSS:"))?
            .split_whitespace()
            .next()?
            .parse()
            .ok()
    }

    /// The two Tracy layers: the step and phase zones, and the generic span layer without
    /// them. Starts the client and configures the plot.
    pub(super) fn layers<S>() -> (impl Layer<S>, impl Layer<S>)
    where
        S: tracing::Subscriber + for<'a> LookupSpan<'a>,
    {
        let generic = tracing_tracy::TracyLayer::new(Fields::default())
            .with_filter(filter_fn(|m| !is_named(m.name())));
        let rss = PlotName::new_leak("resident set".to_owned());
        if let Some(c) = Client::running() {
            c.plot_config(rss, PlotConfiguration::default().format(PlotFormat::Memory));
        }
        (Zones { rss }, generic)
    }

    #[cfg(test)]
    mod tests {
        use super::label;

        #[test]
        fn zone_labels() {
            assert_eq!(label(None, "map"), "map");
            assert_eq!(label(Some("map"), "cover"), "map \u{203a} cover");
        }
    }
}
