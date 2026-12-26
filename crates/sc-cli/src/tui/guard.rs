//! The guard of the terminal: what gives the terminal back when the program does not leave
//! by the normal way.
//!
//! One guard serves `siliconcraft watch` and `siliconcraft run`. While it lives:
//!
//! - A panic on the thread that installed the guard (the UI) first resets the terminal
//!   (scroll region, attributes, cursor, raw mode), then calls the hook that was installed
//!   before, so the panic message is written on a usable screen and stays there. The guard
//!   also sets a flag that [`InlineTerminal`] reads, so its own `restore` (from `Drop` while
//!   the stack unwinds) writes no cursor move and no clear over the message.
//! - A panic on any other thread runs no terminal code and prints nothing: the screen is the
//!   UI's. The session catches the panic of a command and reports it as `KRN0004` with its
//!   text, so nothing is lost.
//! - SIGTERM and SIGHUP set flags that the loop reads each turn with
//!   [`Guard::pending_exit`] (`siliconcraft watch`), or with [`Guard::pending_hangup`] and
//!   [`Guard::take_terminate`] (`siliconcraft run`). The loop then restores the terminal and ends the
//!   process with the code `128 + signal`; `siliconcraft run` first cancels the running step on a
//!   SIGTERM and waits for it. With [`Guard::catch_interrupt`], SIGINT sets a flag that the
//!   loop takes with [`Guard::take_interrupt`]. No thread is started and the handlers only
//!   set a flag.
//!
//! On drop the previous panic hook is installed again.
//!
//! [`InlineTerminal`]: super::InlineTerminal

use std::io::{self, Write};
use std::panic::{self, PanicHookInfo};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

/// The bytes written to give the screen back: reset the scroll region, reset the attributes,
/// show the cursor and start a new line.
pub const RESET_BYTES: &[u8] = b"\x1b[r\x1b[0m\x1b[?25h\r\n";

type Hook = Arc<dyn Fn(&PanicHookInfo<'_>) + Sync + Send + 'static>;

/// Where the panic hook writes the reset bytes: the terminal output.
pub type Sink = Arc<Mutex<dyn Write + Send>>;

/// The sink for the real terminal.
#[must_use]
pub fn stdout_sink() -> Sink {
    Arc::new(Mutex::new(io::stdout()))
}

/// Leaves raw mode once per guard, whoever comes first.
fn leave_raw_mode(done: &AtomicBool) {
    if !done.swap(true, Ordering::SeqCst) {
        let _ = crossterm::terminal::disable_raw_mode();
    }
}

fn write_reset(sink: &Sink) {
    // A poisoned lock still holds a usable writer.
    let mut w = sink
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let _ = w.write_all(RESET_BYTES);
    let _ = w.flush();
}

/// See the module documentation.
pub struct Guard {
    previous: Hook,
    keep_screen: Arc<AtomicBool>,
    mode_restored: Arc<AtomicBool>,
    /// Set by SIGINT once [`Guard::catch_interrupt`] registered it.
    interrupt: Arc<AtomicBool>,
    #[cfg(unix)]
    term: Arc<AtomicBool>,
    /// Set by each SIGTERM and taken by [`Guard::take_terminate`].
    #[cfg(unix)]
    term_once: Arc<AtomicBool>,
    #[cfg(unix)]
    hup: Arc<AtomicBool>,
    #[cfg(unix)]
    ids: Vec<signal_hook::SigId>,
}

impl Guard {
    /// Installs the panic hook and the signal flags. `sink` receives the reset bytes when a
    /// panic happens.
    ///
    /// # Errors
    /// The error of the operating system if a signal handler cannot be set up.
    pub fn install(sink: Sink) -> io::Result<Guard> {
        let previous: Hook = Arc::from(panic::take_hook());
        let keep_screen = Arc::new(AtomicBool::new(false));
        let mode_restored = Arc::new(AtomicBool::new(false));
        {
            let previous = Arc::clone(&previous);
            let keep = Arc::clone(&keep_screen);
            let mode = Arc::clone(&mode_restored);
            let owner = std::thread::current().id();
            panic::set_hook(Box::new(move |info| {
                if std::thread::current().id() != owner {
                    return;
                }
                // The terminal first, so the message of the previous hook is readable.
                write_reset(&sink);
                leave_raw_mode(&mode);
                keep.store(true, Ordering::SeqCst);
                previous(info);
            }));
        }
        #[cfg(unix)]
        {
            use signal_hook::consts::{SIGHUP, SIGTERM};
            let term = Arc::new(AtomicBool::new(false));
            let term_once = Arc::new(AtomicBool::new(false));
            let hup = Arc::new(AtomicBool::new(false));
            let ids = vec![
                signal_hook::flag::register(SIGTERM, Arc::clone(&term))?,
                signal_hook::flag::register(SIGTERM, Arc::clone(&term_once))?,
                signal_hook::flag::register(SIGHUP, Arc::clone(&hup))?,
            ];
            Ok(Guard {
                previous,
                keep_screen,
                mode_restored,
                interrupt: Arc::new(AtomicBool::new(false)),
                term,
                term_once,
                hup,
                ids,
            })
        }
        #[cfg(not(unix))]
        Ok(Guard {
            previous,
            keep_screen,
            mode_restored,
            interrupt: Arc::new(AtomicBool::new(false)),
        })
    }

    /// Catches SIGINT too: it no longer ends the process but sets a flag that the loop
    /// takes with [`Guard::take_interrupt`] (the interactive `siliconcraft run` cancels the running
    /// step, and a second one leaves). Unregistered on drop.
    ///
    /// # Errors
    /// The error of the operating system if the handler cannot be set up.
    pub fn catch_interrupt(&mut self) -> io::Result<()> {
        #[cfg(unix)]
        self.ids.push(signal_hook::flag::register(
            signal_hook::consts::SIGINT,
            Arc::clone(&self.interrupt),
        )?);
        Ok(())
    }

    /// From the second SIGTERM or SIGHUP on, the handler ends the process at once with the code
    /// `128 + signal`, for a loop that can hang in a read of the terminal and then does not
    /// look at the flags. Unregistered on drop.
    ///
    /// # Errors
    /// The error of the operating system if a handler cannot be set up.
    pub fn leave_on_second_signal(&mut self) -> io::Result<()> {
        #[cfg(unix)]
        for signal in [signal_hook::consts::SIGTERM, signal_hook::consts::SIGHUP] {
            // In this order: the first signal finds the flag clear and sets it.
            let seen = Arc::new(AtomicBool::new(false));
            self.ids
                .push(signal_hook::flag::register_conditional_shutdown(
                    signal,
                    128 + signal,
                    Arc::clone(&seen),
                )?);
            self.ids.push(signal_hook::flag::register(signal, seen)?);
        }
        Ok(())
    }

    /// True once per SIGINT that arrived since the last call (several in between count as
    /// one).
    #[must_use]
    pub fn take_interrupt(&self) -> bool {
        self.interrupt.swap(false, Ordering::SeqCst)
    }

    /// The flag that is set once a panic reset the terminal; give it to
    /// [`InlineTerminal::keep_screen_when`](super::InlineTerminal::keep_screen_when).
    #[must_use]
    pub fn keep_screen(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.keep_screen)
    }

    /// Leaves raw mode, once, whether the hook did it already or not.
    pub fn restore_mode(&self) {
        leave_raw_mode(&self.mode_restored);
    }

    /// The exit code `128 + signal` if SIGTERM or SIGHUP arrived. The loop restores the
    /// terminal and ends the process with it.
    #[must_use]
    pub fn pending_exit(&self) -> Option<i32> {
        #[cfg(unix)]
        {
            use signal_hook::consts::{SIGHUP, SIGTERM};
            if self.term.load(Ordering::SeqCst) {
                return Some(128 + SIGTERM);
            }
            if self.hup.load(Ordering::SeqCst) {
                return Some(128 + SIGHUP);
            }
        }
        None
    }

    /// The exit code `128 + SIGHUP` if SIGHUP arrived: the terminal is gone.
    #[must_use]
    pub fn pending_hangup(&self) -> Option<i32> {
        #[cfg(unix)]
        if self.hup.load(Ordering::SeqCst) {
            return Some(128 + signal_hook::consts::SIGHUP);
        }
        None
    }

    /// True once per SIGTERM that arrived since the last call (several in between count as
    /// one). `siliconcraft run` cancels the running step on the first and leaves on the next.
    #[must_use]
    pub fn take_terminate(&self) -> bool {
        #[cfg(unix)]
        {
            self.term_once.swap(false, Ordering::SeqCst)
        }
        #[cfg(not(unix))]
        false
    }
}

impl Drop for Guard {
    fn drop(&mut self) {
        #[cfg(unix)]
        for id in self.ids.drain(..) {
            signal_hook::low_level::unregister(id);
        }
        // The hook cannot be changed while a thread panics. It has run already; the process
        // is on its way out.
        if !std::thread::panicking() {
            let _ = panic::take_hook();
            let previous = Arc::clone(&self.previous);
            panic::set_hook(Box::new(move |info| previous(info)));
        }
    }
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::disallowed_methods,
    reason = "tests may unwrap; the child process test starts the test binary"
)]
mod tests {
    use ratatui::layout::Size;

    use super::*;
    use crate::tui::InlineTerminal;

    /// A writer that several owners append to.
    #[derive(Clone, Default)]
    struct Shared(Arc<Mutex<Vec<u8>>>);

    impl Write for Shared {
        fn write(&mut self, b: &[u8]) -> io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(b);
            Ok(b.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    impl Shared {
        fn text(&self) -> String {
            String::from_utf8_lossy(&self.0.lock().unwrap()).into_owned()
        }
    }

    #[test]
    fn panic_resets_first_then_prints_and_nothing_clears_after() {
        let out = Shared::default();
        // The hook that was there before: it prints the "message".
        let printer = out.clone();
        panic::set_hook(Box::new(move |_| {
            let mut w = printer.clone();
            let _ = w.write_all(b"<<PANIC MESSAGE>>");
        }));
        let guard = Guard::install(Arc::new(Mutex::new(out.clone()))).unwrap();
        let mut term = InlineTerminal::new(out.clone(), Size::new(40, 10), 5);
        term.keep_screen_when(guard.keep_screen());
        term.set_viewport_height(3);
        term.draw(|_| {}).unwrap();
        let before = out.text().len();

        let caught = panic::catch_unwind(panic::AssertUnwindSafe(|| panic!("boom")));
        assert!(caught.is_err());
        // The unwinding drops the terminal.
        drop(term);
        drop(guard);

        let all = out.text();
        let tail = &all[before..];
        let message = tail.find("<<PANIC MESSAGE>>").expect("message written");
        let reset = std::str::from_utf8(RESET_BYTES).unwrap();
        assert_eq!(&tail[..message], reset, "the reset comes first, alone");
        let after = &tail[message..];
        assert!(
            !after.contains("\x1b[J"),
            "no clear after the message: {after:?}"
        );
        assert!(
            !after.contains('H'),
            "no cursor move after the message: {after:?}"
        );
        let _ = panic::take_hook();
    }

    #[test]
    fn without_a_panic_the_terminal_still_clears_its_viewport() {
        let out = Shared::default();
        let guard = Guard::install(Arc::new(Mutex::new(out.clone()))).unwrap();
        let mut term = InlineTerminal::new(out.clone(), Size::new(40, 10), 5);
        term.keep_screen_when(guard.keep_screen());
        term.set_viewport_height(3);
        term.draw(|_| {}).unwrap();
        let before = out.text().len();
        term.restore().unwrap();
        assert!(out.text()[before..].contains("\x1b[J"));
        drop(guard);
    }

    #[test]
    fn a_panic_on_another_thread_touches_no_terminal() {
        let printed = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&printed);
        panic::set_hook(Box::new(move |_| flag.store(true, Ordering::SeqCst)));
        let out = Shared::default();
        let guard = Guard::install(Arc::new(Mutex::new(out.clone()))).unwrap();
        #[allow(clippy::disallowed_methods, reason = "test code: a panic on a thread")]
        let joined = std::thread::spawn(|| panic!("in a command")).join();
        assert!(joined.is_err());
        assert!(out.text().is_empty(), "no reset bytes: {:?}", out.text());
        assert!(!guard.keep_screen().load(Ordering::SeqCst));
        assert!(
            !printed.load(Ordering::SeqCst),
            "nothing printed over the screen"
        );
        drop(guard);
        let _ = panic::take_hook();
    }

    #[test]
    fn dropping_the_guard_installs_the_previous_hook_again() {
        let seen = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&seen);
        panic::set_hook(Box::new(move |_| flag.store(true, Ordering::SeqCst)));
        let out = Shared::default();
        drop(Guard::install(Arc::new(Mutex::new(out.clone()))).unwrap());
        let _ = panic::catch_unwind(|| panic!("after the guard"));
        assert!(seen.load(Ordering::SeqCst), "the earlier hook runs again");
        assert!(out.text().is_empty(), "the guard writes nothing then");
        let _ = panic::take_hook();
    }

    #[cfg(unix)]
    #[test]
    fn sigterm_gives_exit_143_and_the_restore_bytes_are_written() {
        const NAME: &str =
            "tui::guard::tests::sigterm_gives_exit_143_and_the_restore_bytes_are_written";
        if let Ok(path) = std::env::var("SC_GUARD_CHILD") {
            // The child: raise the signal, restore like the loop does, exit with the code.
            let file = std::fs::File::create(&path).unwrap();
            let sink: Sink = Arc::new(Mutex::new(file.try_clone().unwrap()));
            let guard = Guard::install(sink).unwrap();
            let mut term = InlineTerminal::new(file, Size::new(40, 10), 5);
            term.keep_screen_when(guard.keep_screen());
            assert_eq!(guard.pending_exit(), None);
            signal_hook::low_level::raise(signal_hook::consts::SIGTERM).unwrap();
            let code = guard.pending_exit().expect("the flag is set");
            term.restore().unwrap();
            guard.restore_mode();
            std::process::exit(code);
        }
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("terminal-bytes");
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", NAME, "--nocapture", "--test-threads=1"])
            .env("SC_GUARD_CHILD", &path)
            .status()
            .unwrap();
        assert_eq!(status.code(), Some(143));
        let bytes = std::fs::read_to_string(&path).unwrap();
        assert!(bytes.contains("\x1b[r"), "region reset written: {bytes:?}");
        assert!(bytes.contains("\x1b[?25h"), "cursor shown: {bytes:?}");
    }

    #[cfg(unix)]
    #[test]
    fn a_second_signal_ends_a_loop_that_does_not_look_at_the_flags() {
        use signal_hook::consts::{SIGHUP, SIGTERM};
        const NAME: &str =
            "tui::guard::tests::a_second_signal_ends_a_loop_that_does_not_look_at_the_flags";
        if let Ok(signal) = std::env::var("SC_GUARD_SIGNAL") {
            let signal: i32 = signal.parse().unwrap();
            let mut guard = Guard::install(Arc::new(Mutex::new(io::sink()))).unwrap();
            guard.leave_on_second_signal().unwrap();
            signal_hook::low_level::raise(signal).unwrap();
            // The first signal only sets the flag of the loop.
            assert_eq!(guard.pending_exit(), Some(128 + signal));
            signal_hook::low_level::raise(signal).unwrap();
            std::process::exit(0);
        }
        for signal in [SIGTERM, SIGHUP] {
            let status = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", NAME, "--nocapture", "--test-threads=1"])
                .env("SC_GUARD_SIGNAL", signal.to_string())
                .status()
                .unwrap();
            assert_eq!(status.code(), Some(128 + signal));
        }
    }
}
