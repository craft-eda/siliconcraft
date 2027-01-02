//! The trace channel: `tracing` events and spans for debugging and profiling.
//!
//! `Live::for_step` opens a `tracing` span per step and `Live::phase` one per phase. Without a
//! subscriber they cost a branch. [`init_subscriber`] installs one registry with the stream
//! layer (`stream::RunLayer`, always), the phase layer, a text layer that writes `trace.log`
//! (filtered by an `EnvFilter` expression) and, built with `tracy`, the Tracy layer.
//! [`ensure_subscriber`] installs the registry without a text layer when the process has no
//! subscriber yet; the session calls it before a step runs, so the rows of a step always reach
//! the record. Trace output has no codes and no stability promise, and never changes a
//! deterministic output.

use std::fs::File;
use std::io::Write;
use std::path::Path;
use std::sync::Mutex;

use craft_api::diag::Diagnostic;
use tracing_subscriber::EnvFilter;
use tracing_subscriber::Layer as _;
use tracing_subscriber::filter::{FilterExt as _, filter_fn};
use tracing_subscriber::fmt::format::FmtSpan;
use tracing_subscriber::layer::SubscriberExt;

use crate::codes::{BAD_TRACE_FILTER, TRACE_ALREADY_SET};
use crate::phases::PhaseLayer;
use crate::sink::io_error;
use crate::stream::RunLayer;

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

/// What the text layers (stderr, `trace.log`, the trace pane) show: the run stream is for the
/// run record, not for text, so its row, count, detail and metric events and its unit spans
/// are left out. Phase and step spans pass, so the nesting stays visible.
fn text_wants(meta: &tracing::Metadata<'_>) -> bool {
    if meta.is_span() {
        return meta.name() != "unit";
    }
    !matches!(
        meta.target(),
        "sc::count" | "sc::row" | "sc::detail" | "sc::metric"
    )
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
                .with_filter(parse_filter(text)?.and(filter_fn(text_wants))),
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
                    .with_filter(filter.and(filter_fn(text_wants))),
            )
        }
        _ => None,
    };
    #[cfg(feature = "tracy")]
    let tracy_layer = profile.then(tracy::layers);
    #[cfg(not(feature = "tracy"))]
    let _ = profile;
    // The phase layer sees only the step and phase spans, so no other span or event is enabled
    // for it. Off (`--no-phases`), it is not installed.
    let phases = crate::phases::enabled()
        .then(|| PhaseLayer::global().with_filter(filter_fn(crate::phases::wants)));
    let registry = tracing_subscriber::registry()
        .with(RunLayer.with_filter(filter_fn(RunLayer::wants)))
        .with(fmt)
        .with(second)
        .with(phases);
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
/// subscriber of another owner is installed already, or the text layer was turned on before
/// (the file is then not touched; in a build with `tracy`, the registry of `init_tracy` is
/// ours and takes the first text layer); `IO0002` if the file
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
    #[cfg(feature = "tracy")]
    let own = profile || tracy::text_layer_installed();
    #[cfg(not(feature = "tracy"))]
    let own = false;
    if wanted && !own && tracing::dispatcher::has_been_set() {
        return Err(already());
    }
    #[cfg(feature = "tracy")]
    if own {
        return tracy::install(filter, path, env.as_deref(), also, wanted, already);
    }
    let subscriber = build(filter, path, profile, env.as_deref(), also)?;
    match tracing::subscriber::set_global_default(subscriber) {
        Err(_) if wanted => Err(already()),
        _ => Ok(()),
    }
}

/// Installs the global subscriber without a text layer if the process has none yet, so the
/// stream of a run reaches [`RunLayer`]. A global subscriber of another owner is kept; it
/// must hold a [`RunLayer`], or the rows of the steps do not reach the record.
pub fn ensure_subscriber() {
    if !tracing::dispatcher::has_been_set() {
        let _ = init_subscriber(None, None, false);
    }
}

/// Installs the Tracy layer as the global `tracing` subscriber, with a text layer that is
/// switched off until `init_subscriber` turns it on.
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
        assert!(parse_filter("sc_synth=debug,info").is_ok());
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

    #[test]
    fn text_layers_drop_run_rows_and_units_but_keep_phases() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("trace.log");
        let pane = Shared::default();
        let s = build(
            Some("info"),
            Some(&path),
            false,
            None,
            Some(Box::new(pane.clone())),
        )
        .unwrap();
        tracing::subscriber::with_default(s, || {
            let phase = tracing::info_span!(target: "sc::run", "phase", name = "phasemark");
            let _p = phase.enter();
            let unit = tracing::info_span!(target: "sc::run", "unit", key = "unitmark");
            let _u = unit.enter();
            tracing::info!(target: "sc::row", kind = "rowmark", iter = 1u64);
            tracing::info!(target: "sc::count", done = 1u64, total = 2u64, tag = "countmark");
            tracing::info!(target: "sc::detail", kind = "detailmark");
            tracing::info!(target: "sc::metric", name = "metricmark");
            tracing::info!(target: "tracetest", "textmark");
        });
        let pane_text = String::from_utf8(pane.0.lock().unwrap().clone()).unwrap();
        let file_text = std::fs::read_to_string(&path).unwrap();
        for text in [&pane_text, &file_text] {
            assert!(text.contains("phasemark"), "{text}");
            assert!(text.contains("textmark"), "{text}");
            for gone in [
                "unitmark",
                "rowmark",
                "countmark",
                "detailmark",
                "metricmark",
            ] {
                assert!(!text.contains(gone), "{gone} in {text}");
            }
        }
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
    use std::fs::File;
    use std::io::Write;
    use std::path::Path;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex, OnceLock, PoisonError};

    use craft_api::diag::Diagnostic;
    use tracing::span::Attributes;
    use tracing_subscriber::Layer;
    use tracing_subscriber::fmt::MakeWriter;
    use tracing_subscriber::fmt::format::FmtSpan;
    use tracing_subscriber::layer::SubscriberExt as _;
    use tracing_subscriber::{EnvFilter, Registry, reload};

    use super::{parse_filter, resolve_filter};
    use crate::phases::PhaseLayer;
    use crate::sink::io_error;
    use tracing_subscriber::filter::{FilterExt as _, filter_fn};
    use tracing_subscriber::layer::Context;
    use tracing_subscriber::registry::LookupSpan;
    use tracing_tracy::client::{Client, PlotConfiguration, PlotFormat, PlotName, Span};

    /// The global allocator of the memory profile (`siliconcraft` feature `tracy-alloc`): the system allocator with a Tracy memory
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

    /// The destinations of the text layer: the `trace.log` file and the optional second writer.
    #[derive(Default)]
    struct Sinks {
        file: Option<File>,
        also: Option<Box<dyn Write + Send>>,
    }

    /// The writer of the text layer; it forwards to whatever [`Sinks`] holds at that moment.
    #[derive(Clone)]
    struct Swap(Arc<Mutex<Sinks>>);

    impl Write for Swap {
        fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
            let mut s = self.0.lock().unwrap_or_else(PoisonError::into_inner);
            let file = s.file.as_mut().map(|f| f.write_all(b));
            let pane = s.also.as_mut().map(|w| w.write_all(b));
            file.transpose()?;
            pane.transpose()?;
            Ok(b.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            let mut s = self.0.lock().unwrap_or_else(PoisonError::into_inner);
            if let Some(f) = s.file.as_mut() {
                f.flush()?;
            }
            if let Some(w) = s.also.as_mut() {
                w.flush()?;
            }
            Ok(())
        }
    }

    impl MakeWriter<'_> for Swap {
        type Writer = Swap;
        fn make_writer(&self) -> Swap {
            self.clone()
        }
    }

    /// The text layer of the Tracy registry. The registry is global and fixed at start, so
    /// the layer is installed switched off (filter `off`, no sinks) and `--trace` turns it on
    /// through the reload handle. Fixed size: one filter, two writers.
    struct Text {
        filter: reload::Handle<EnvFilter, Registry>,
        sinks: Arc<Mutex<Sinks>>,
        taken: AtomicBool,
    }

    static TEXT: OnceLock<Text> = OnceLock::new();

    /// Whether this module installed the global registry, with the text layer switched off.
    pub(super) fn text_layer_installed() -> bool {
        TEXT.get().is_some()
    }

    /// Installs the global registry with the Tracy layers and a switched-off text layer, once.
    /// False if another global subscriber was there first.
    fn install_registry() -> bool {
        if TEXT.get().is_some() {
            return true;
        }
        let sinks = Arc::new(Mutex::new(Sinks::default()));
        let (filter, handle) = reload::Layer::new(EnvFilter::new("off"));
        let text = tracing_subscriber::fmt::layer()
            .with_writer(Swap(Arc::clone(&sinks)))
            .with_ansi(false)
            .with_span_events(FmtSpan::NEW)
            .with_filter(filter.and(filter_fn(super::text_wants)));
        let (zones, rest) = layers();
        let phases = PhaseLayer::global().with_filter(filter_fn(crate::phases::wants));
        // The text layer comes first: its reload handle is typed by the registry below it.
        let registry = tracing_subscriber::registry()
            .with(text)
            .with(crate::stream::RunLayer.with_filter(filter_fn(crate::stream::RunLayer::wants)))
            .with(phases)
            .with(zones.and_then(rest));
        if tracing::subscriber::set_global_default(registry).is_err() {
            return false;
        }
        TEXT.set(Text {
            filter: handle,
            sinks,
            taken: AtomicBool::new(false),
        })
        .is_ok()
    }

    /// The install of `init_subscriber_with` in a build with `tracy`: one registry with both
    /// the Tracy layers and the text layer, which `--trace` turns on later.
    pub(super) fn install(
        filter: Option<&str>,
        path: Option<&Path>,
        env: Option<&str>,
        also: Option<Box<dyn Write + Send>>,
        wanted: bool,
        already: impl Fn() -> Diagnostic,
    ) -> Result<(), Diagnostic> {
        // Check the request first: nothing is installed or created for a bad filter.
        let parsed = if wanted {
            let text = resolve_filter(filter, env).unwrap_or_default();
            Some(parse_filter(&text)?)
        } else {
            None
        };
        let ours = install_registry();
        let (Some(parsed), Some(path)) = (parsed, path) else {
            return Ok(());
        };
        let Some(t) = TEXT.get().filter(|_| ours) else {
            return Err(already());
        };
        // Take the slot first, so two callers cannot both create a file.
        if t.taken.swap(true, Ordering::AcqRel) {
            return Err(already());
        }
        let file = match File::create(path) {
            Ok(f) => f,
            Err(e) => {
                t.taken.store(false, Ordering::Release);
                return Err(io_error("create", path, &e));
            }
        };
        let mut s = t.sinks.lock().unwrap_or_else(PoisonError::into_inner);
        s.file = Some(file);
        s.also = also;
        drop(s);
        let _ = t.filter.reload(parsed);
        Ok(())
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
