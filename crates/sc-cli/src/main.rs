//! The `sc` binary.

use std::process::ExitCode;

use sc_app::BuildId;
use sc_worker::Workers;

/// The build id of this binary: the package version with the source commit.
///
/// This is the only place that reads `SC_GIT_COMMIT` and `SC_GIT_DIRTY`, so a new commit
/// rebuilds only this binary. Without them the id is `<version>+unknown`.
fn build_id() -> BuildId {
    BuildId::from_parts(
        env!("CARGO_PKG_VERSION"),
        option_env!("SC_GIT_COMMIT"),
        option_env!("SC_GIT_DIRTY") == Some("1"),
    )
}

fn main() -> ExitCode {
    #[cfg(feature = "tracy")]
    sc_app::trace::init_tracy();
    let code = sc_cli::main_with(
        build_id(),
        Workers::from_env(),
        std::env::args_os().collect(),
        Box::new(std::io::stdout()),
        Box::new(std::io::stderr()),
    );
    ExitCode::from(u8::try_from(code).unwrap_or(1))
}
