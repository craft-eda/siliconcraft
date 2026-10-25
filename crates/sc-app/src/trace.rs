//! Optional Tracy profiling of the step spans.
//!
//! The runner opens a `tracing` span per step. Without the `tracy` feature no
//! subscriber is installed and the spans cost nothing. Tracy never changes a
//! deterministic output.

/// Installs the Tracy layer as the global `tracing` subscriber.
///
/// Calling it again, or after another global subscriber was set, does nothing.
#[cfg(feature = "tracy")]
pub fn init_tracy() {
    use tracing_subscriber::layer::SubscriberExt;
    let subscriber = tracing_subscriber::registry().with(tracing_tracy::TracyLayer::default());
    // An error means a global subscriber already exists; keep it.
    let _ = tracing::subscriber::set_global_default(subscriber);
}

#[cfg(all(test, feature = "tracy"))]
mod tests {
    use super::init_tracy;

    #[test]
    fn init_tracy_installs() {
        init_tracy();
        init_tracy();
    }
}
