//! Signals for the shell.
//!
//! - SIGINT while a command runs cancels that command (its job, see `CancelHandle`); the
//!   shell goes on. At the prompt the terminal is in raw mode and Ctrl-C is a key that the
//!   editor handles, so a SIGINT sent from outside while idle is ignored.
//! - SIGTERM and SIGHUP remove the folder of the session and end the process with the code
//!   `128 + signal`, after the terminal is restored by the `exit` function.
//!
//! One thread waits for the signals (`signal-hook`); the handlers only forward them to it.
//! The thread is for control only and takes no part in any result. Without unix there are no
//! handlers. SIGKILL and a crash cannot be caught and leave the folder in the temporary
//! directory.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use sc_app::session::CancelHandle;

/// What a signal does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Action {
    /// Cancel the running command.
    Cancel,
    /// Nothing.
    Ignore,
    /// Remove the session folder and end the process with this code.
    Exit(i32),
}

const SIGHUP: i32 = 1;
const SIGINT: i32 = 2;
const SIGTERM: i32 = 15;

/// The action for `signal`, given whether a command runs.
pub(crate) fn action(signal: i32, running: bool) -> Action {
    match signal {
        SIGINT if running => Action::Cancel,
        SIGTERM | SIGHUP => Action::Exit(128 + signal),
        _ => Action::Ignore,
    }
}

/// What the signal thread acts on.
pub(crate) struct Hooks {
    /// The folder to remove on SIGTERM and SIGHUP.
    pub root: PathBuf,
    pub cancel: CancelHandle,
    pub running: Arc<AtomicBool>,
    /// Ends the process: restores the terminal and exits with the code.
    pub exit: Box<dyn Fn(i32) + Send>,
}

/// Starts the signal thread.
///
/// # Errors
/// The error of the operating system if the handlers or the thread cannot be set up.
#[cfg(unix)]
pub(crate) fn install(hooks: Hooks) -> std::io::Result<()> {
    use signal_hook::consts::{SIGHUP, SIGINT, SIGTERM};
    use signal_hook::iterator::Signals;

    let mut signals = Signals::new([SIGINT, SIGTERM, SIGHUP])?;
    std::thread::Builder::new()
        .name("sc-shell-signals".to_owned())
        .spawn(move || {
            for sig in signals.forever() {
                match action(sig, hooks.running.load(Ordering::SeqCst)) {
                    Action::Cancel => hooks.cancel.request(),
                    Action::Ignore => {}
                    Action::Exit(code) => {
                        // A folder that cannot be removed is left; the process ends anyway.
                        let _ = std::fs::remove_dir_all(&hooks.root);
                        (hooks.exit)(code);
                    }
                }
            }
        })
        .map(drop)
}

#[cfg(not(unix))]
pub(crate) fn install(_hooks: Hooks) -> std::io::Result<()> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;
    use std::time::Duration;

    use super::*;

    #[test]
    fn signals_map_to_actions() {
        assert_eq!(action(SIGINT, true), Action::Cancel);
        assert_eq!(action(SIGINT, false), Action::Ignore);
        assert_eq!(action(SIGTERM, false), Action::Exit(143));
        assert_eq!(action(SIGTERM, true), Action::Exit(143));
        assert_eq!(action(SIGHUP, false), Action::Exit(129));
        assert_eq!(action(10, true), Action::Ignore);
    }

    /// Real signals sent to this process: SIGINT cancels only while a command runs, and
    /// SIGTERM and SIGHUP remove the folder and ask to exit. One test, because the handlers
    /// are per process.
    #[cfg(unix)]
    #[test]
    fn real_signals_cancel_or_clean_up() {
        use signal_hook::consts::{SIGHUP, SIGINT, SIGTERM};
        use signal_hook::low_level::raise;

        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("session");
        std::fs::create_dir(&root).unwrap();
        std::fs::write(root.join("a.sckpt"), "x").unwrap();
        let cancel = CancelHandle::default();
        let running = Arc::new(AtomicBool::new(false));
        let (tx, rx) = mpsc::channel();
        install(Hooks {
            root: root.clone(),
            cancel: cancel.clone(),
            running: Arc::clone(&running),
            exit: Box::new(move |c| tx.send(c).unwrap()),
        })
        .unwrap();
        let wait = Duration::from_secs(5);

        // Idle: SIGINT does nothing.
        raise(SIGINT).unwrap();
        std::thread::sleep(Duration::from_millis(300));
        assert!(!cancel.requested(), "an idle SIGINT must not cancel");

        // While a command runs, SIGINT cancels it and the process goes on.
        running.store(true, Ordering::SeqCst);
        raise(SIGINT).unwrap();
        let mut seen = false;
        for _ in 0..500 {
            seen = cancel.requested();
            if seen {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(seen, "SIGINT must cancel the running command");
        assert!(rx.try_recv().is_err(), "SIGINT must not end the process");
        assert!(root.exists(), "SIGINT must not remove the folder");

        // SIGTERM removes the folder and asks to exit with 143.
        raise(SIGTERM).unwrap();
        assert_eq!(rx.recv_timeout(wait).unwrap(), 143);
        assert!(!root.exists());

        // SIGHUP: 129.
        raise(SIGHUP).unwrap();
        assert_eq!(rx.recv_timeout(wait).unwrap(), 129);
    }
}
