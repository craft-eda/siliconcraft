//! The `sc` binary.

use std::process::ExitCode;

fn main() -> ExitCode {
    #[cfg(feature = "tracy")]
    sc_app::trace::init_tracy();
    let code = sc_cli::main_with(
        std::env::args_os().collect(),
        Box::new(std::io::stdout()),
        Box::new(std::io::stderr()),
    );
    ExitCode::from(u8::try_from(code).unwrap_or(1))
}
