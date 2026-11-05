//! The server owner performs every process, directory and diagnostic read on its worker.
use super::{LocalExit, LocalExitObserver, LocalMode, LocalOpenOptions, configured_serve_command};
use sc_view::{
    client::{Client, LocalTarget},
    limits::Limits,
};
use std::{
    io::{ErrorKind, Read},
    process::{Child, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, SyncSender},
    },
    time::{Duration, Instant},
};
pub enum ManagedEvent {
    Started(Box<Client>, LocalTarget),
    Failed(String),
}
pub struct Managed {
    pub(crate) stop: Arc<AtomicBool>,
    pub(crate) worker: Option<std::thread::JoinHandle<()>>,
    events: Receiver<ManagedEvent>,
    pub finished: Arc<AtomicBool>,
    pub exit: LocalExitObserver,
}
impl Managed {
    #[cfg(test)]
    pub fn start(
        checkpoint: std::path::PathBuf,
        executable: Option<std::path::PathBuf>,
        limits: Limits,
    ) -> Result<Self, String> {
        Self::configured(LocalOpenOptions::checkpoint(checkpoint, executable), limits)
    }
    #[cfg(test)]
    pub fn configured(options: LocalOpenOptions, limits: Limits) -> Result<Self, String> {
        Self::configured_with_wake(options, limits, None)
    }
    pub fn configured_with_wake(
        options: LocalOpenOptions,
        limits: Limits,
        wake: Option<sc_view::client::WakeNotifier>,
    ) -> Result<Self, String> {
        let stop = Arc::new(AtomicBool::new(false));
        let worker_stop = stop.clone();
        let finished = Arc::new(AtomicBool::new(false));
        let worker_finished = finished.clone();
        let exit = LocalExitObserver::default();
        let worker_exit = exit.clone();
        let (tx, events) = mpsc::sync_channel(2);
        let worker = std::thread::Builder::new()
            .name("checkpoint-owner".into())
            .spawn(move || {
                let result =
                    guarded_run(|| run(&options, &limits, &worker_stop, &tx, wake.as_ref()));
                if let Ok(exit) = &result {
                    *worker_exit
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(*exit);
                }
                worker_finished.store(true, Ordering::Release);
                publish_failure(result, &tx, wake.as_ref(), &worker_stop);
            })
            .map_err(|e| format!("Cannot start checkpoint owner: {e}"))?;
        Ok(Self {
            stop,
            events,
            finished,
            exit,
            worker: Some(worker),
        })
    }
    pub fn poll(&self) -> Option<ManagedEvent> {
        self.events.try_recv().ok()
    }
    pub fn stop(&self) {
        self.stop.store(true, Ordering::Release);
    }
}
fn guarded_run(run: impl FnOnce() -> Result<LocalExit, String>) -> Result<LocalExit, String> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(run))
        .unwrap_or_else(|_| Err("Checkpoint owner failed".into()))
}
fn publish_failure(
    result: Result<LocalExit, String>,
    tx: &SyncSender<ManagedEvent>,
    wake: Option<&sc_view::client::WakeNotifier>,
    stop: &AtomicBool,
) {
    let Err(error) = result else { return };
    let mut event = ManagedEvent::Failed(error);
    loop {
        match tx.try_send(event) {
            Ok(()) => {
                if let Some(wake) = wake {
                    wake();
                }
                return;
            }
            Err(mpsc::TrySendError::Disconnected(_)) => return,
            Err(mpsc::TrySendError::Full(returned)) => {
                if stop.load(Ordering::Acquire) {
                    return;
                }
                event = returned;
                std::thread::yield_now();
            }
        }
    }
}
impl Drop for Managed {
    fn drop(&mut self) {
        self.stop();
    }
}
#[cfg(test)]
mod wake_tests {
    use super::*;
    #[test]
    fn failed_opening_wakes_after_failure_is_queued() {
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        let wake: sc_view::client::WakeNotifier = Arc::new(move || {
            let _ = tx.try_send(());
        });
        let options = LocalOpenOptions::checkpoint("unused".into(), Some("/nonexistent/sc".into()));
        let mut managed =
            Managed::configured_with_wake(options, Limits::default(), Some(wake)).unwrap();
        rx.recv_timeout(Duration::from_secs(2))
            .expect("failed opening did not wake");
        assert!(matches!(managed.poll(), Some(ManagedEvent::Failed(_))));
        managed.worker.take().unwrap().join().unwrap();
    }
    #[test]
    fn opening_panic_publishes_sanitized_failure_and_wake() {
        let (events, received) = std::sync::mpsc::sync_channel(1);
        let (wakes, wake_received) = std::sync::mpsc::sync_channel(1);
        let wake: sc_view::client::WakeNotifier = Arc::new(move || {
            let _ = wakes.try_send(());
        });
        publish_failure(
            guarded_run(|| panic!("private payload")),
            &events,
            Some(&wake),
            &AtomicBool::new(false),
        );
        wake_received.recv_timeout(Duration::from_secs(2)).unwrap();
        let Some(ManagedEvent::Failed(message)) = received.try_recv().ok() else {
            panic!("expected failure")
        };
        assert_eq!(message, "Checkpoint owner failed");
    }
    #[test]
    fn opening_failure_waits_for_full_queue_to_drain() {
        let (events, received) = std::sync::mpsc::sync_channel(1);
        assert!(events.send(ManagedEvent::Failed("earlier".into())).is_ok());
        let (wakes, wake_received) = std::sync::mpsc::sync_channel(1);
        let wake: sc_view::client::WakeNotifier = Arc::new(move || {
            let _ = wakes.try_send(());
        });
        let worker = std::thread::spawn(move || {
            publish_failure(
                guarded_run(|| panic!("private")),
                &events,
                Some(&wake),
                &AtomicBool::new(false),
            );
        });
        assert!(matches!(
            received.recv_timeout(Duration::from_secs(2)),
            Ok(ManagedEvent::Failed(_))
        ));
        wake_received.recv_timeout(Duration::from_secs(2)).unwrap();
        let ManagedEvent::Failed(message) = received.recv_timeout(Duration::from_secs(2)).unwrap()
        else {
            panic!("expected failure")
        };
        worker.join().unwrap();
        assert_eq!(message, "Checkpoint owner failed");
    }
}
struct Process(Child, bool);
impl Process {
    fn nonblocking_stderr(&self) -> Result<(), String> {
        if let Some(stderr) = &self.0.stderr {
            let flags = rustix::fs::fcntl_getfl(stderr).map_err(|e| e.to_string())?;
            rustix::fs::fcntl_setfl(stderr, flags | rustix::fs::OFlags::NONBLOCK)
                .map_err(|e| e.to_string())?;
        }
        Ok(())
    }
    fn drain(&mut self, output: &mut Vec<u8>) -> Result<(), String> {
        let Some(stderr) = &mut self.0.stderr else {
            return Ok(());
        };
        let mut bytes = [0_u8; 4096];
        for _ in 0..16 {
            match stderr.read(&mut bytes) {
                Ok(0) => break,
                Ok(count) => {
                    let remaining = 65536_usize.saturating_sub(output.len());
                    output.extend_from_slice(&bytes[..count.min(remaining)]);
                }
                Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(e) => return Err(format!("Cannot read server diagnostics: {e}")),
            }
        }
        Ok(())
    }
    fn finish(&mut self, output: &mut Vec<u8>) -> Result<std::process::ExitStatus, String> {
        if let Some(status) = self.0.try_wait().map_err(|e| e.to_string())? {
            self.drain(output)?;
            return Ok(status);
        }
        self.nonblocking_stderr()?;
        if !self.1 {
            self.1 = true;
            rustix::process::kill_process(
                rustix::process::Pid::from_child(&self.0),
                rustix::process::Signal::TERM,
            )
            .map_err(|e| format!("Cannot request graceful local shutdown: {e}"))?;
        }
        loop {
            self.drain(output)?;
            if let Some(status) = self.0.try_wait().map_err(|e| e.to_string())? {
                self.drain(output)?;
                return Ok(status);
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}
impl Drop for Process {
    fn drop(&mut self) {
        if let Err(error) = self.finish(&mut Vec::new()) {
            eprintln!(
                "Uncertain local shutdown: {error}; abnormal forced termination cannot establish command outcome."
            );
            let _ = self.0.kill();
            if let Err(error) = self.0.wait() {
                eprintln!("Cannot reap local server: {error}");
            }
        }
    }
}
struct Proxy(Option<sc_view::client::ClientShutdown>);
impl Drop for Proxy {
    fn drop(&mut self) {
        if let Some(shutdown) = self.0.take()
            && let Err(error) = shutdown.finish()
        {
            eprintln!("Cannot finish checkpoint proxy cleanup: {error}");
        }
    }
}
fn run(
    options: &LocalOpenOptions,
    limits: &Limits,
    stop: &AtomicBool,
    tx: &SyncSender<ManagedEvent>,
    wake: Option<&sc_view::client::WakeNotifier>,
) -> Result<LocalExit, String> {
    let executable = options
        .executable
        .clone()
        .map_or_else(
            || std::env::current_exe().map(|p| p.with_file_name("sc")),
            Ok,
        )
        .map_err(|e| e.to_string())?;
    if !executable.is_file() {
        return Err(format!(
            "Companion sc executable is missing at {}. Supply --sc PATH to the matching sc executable.",
            executable.display()
        ));
    }
    let directory = tempfile::Builder::new()
        .prefix("scu-")
        .tempdir_in("/tmp")
        .map_err(|e| e.to_string())?;
    let limits_file = (options.mode != LocalMode::CheckpointReadOnly
        || options.limits != sc_view::limits::LimitConfig::default())
    .then(|| directory.path().join("limits.json"));
    if let Some(path) = &limits_file {
        let encoded = serde_json::to_vec(limits).map_err(|e| e.to_string())?;
        if encoded.len() > 65536 {
            return Err("Resolved local limits exceed 65536 bytes".into());
        }
        std::fs::write(path, encoded).map_err(|e| format!("Cannot write local limits: {e}"))?;
    }
    // Declared before the service so error and unwind reap the service first.
    let mut proxy = Proxy(None);
    let mut process = Process(
        configured_serve_command(
            &executable,
            options,
            directory.path(),
            limits_file.as_deref(),
        )
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("Cannot launch {}: {e}", executable.display()))?,
        false,
    );
    process.nonblocking_stderr()?;
    let started = Instant::now();
    let mut output = Vec::new();
    let mut connected = false;
    loop {
        process.drain(&mut output)?;
        if let Some(status) = process.0.try_wait().map_err(|e| e.to_string())? {
            process.drain(&mut output)?;
            return Err(format!(
                "Local server exited ({status}).\n{}",
                String::from_utf8_lossy(&output)
            ));
        }
        if stop.load(Ordering::Acquire) {
            let status = process.finish(&mut output)?;
            eprintln!(
                "Local server graceful completion ({status}).\n{}",
                String::from_utf8_lossy(&output)
            );
            return Ok(LocalExit {
                code: status.code(),
                success: status.success(),
                graceful_requested: process.1,
                retained_stderr_bytes: output.len(),
            });
        }
        if !connected && directory.path().join("session.json").is_file() {
            let target = LocalTarget {
                executable: executable.clone(),
                run: directory.path().to_owned(),
            };
            let mut client =
                Client::connect_local_with_wake(target.clone(), limits.clone(), wake.cloned())
                    .map_err(|e| e.to_string())?;
            proxy.0 = client.take_shutdown();
            tx.try_send(ManagedEvent::Started(Box::new(client), target))
                .map_err(|_| "Checkpoint owner was closed".to_string())?;
            if let Some(wake) = wake {
                wake();
            }
            connected = true;
        }
        if !connected && started.elapsed() > Duration::from_secs(15) {
            return Err(format!(
                "Local server did not publish readiness within 15 seconds.\n{}",
                String::from_utf8_lossy(&output)
            ));
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fmt::Write as _;
    use std::path::PathBuf;
    #[test]
    fn owner_drop_drains_full_stderr_and_waits_for_graceful_terminal() {
        let root = tempfile::tempdir().unwrap();
        let marker = root.path().join("terminal");
        let ready = root.path().join("ready");
        let child = std::process::Command::new("sh")
            .args(["-c", "trap 'i=0; while [ \"$i\" -lt 2000 ]; do printf \"draining terminal diagnostics 012345678901234567890123456789012345678901234567890123456789\\n\" >&2; i=$((i+1)); done; printf accepted > \"$1\"; exit 143' TERM; printf ready > \"$2\"; while :; do printf 'diagnostic saturation bytes 012345678901234567890123456789012345678901234567890123456789\\n' >&2; done", "fixture"])
            .arg(&marker).arg(&ready).stderr(Stdio::piped()).spawn().unwrap_or_else(|e| panic!("spawn `sh` from PATH: {e}"));
        let mut process = Process(child, false);
        let deadline = Instant::now() + Duration::from_secs(2);
        while !ready.is_file() {
            assert!(
                Instant::now() < deadline,
                "child never installed graceful handler"
            );
            std::thread::yield_now();
        }
        std::thread::sleep(Duration::from_millis(20));
        let mut retained = Vec::new();
        let status = process.finish(&mut retained).unwrap();
        assert_eq!(status.code(), Some(143));
        assert_eq!(
            retained.len(),
            65536,
            "diagnostic retention was not capped while draining beyond the cap"
        );
        drop(process);
        assert_eq!(
            std::fs::read_to_string(marker).unwrap_or_default(),
            "accepted",
            "normal owner close skipped the accepted terminal boundary"
        );
    }
    fn process_owner(root: &std::path::Path) -> (Managed, u32, PathBuf) {
        let stop = Arc::new(AtomicBool::new(false));
        let worker_stop = stop.clone();
        let finished = Arc::new(AtomicBool::new(false));
        let worker_finished = finished.clone();
        let (tx, events) = mpsc::sync_channel(2);
        let (started_tx, started) = mpsc::sync_channel(1);
        let root = root.to_owned();
        let worker = std::thread::spawn(move || {
            let directory = tempfile::tempdir_in(root).unwrap();
            let process = Process(
                std::process::Command::new("sleep")
                    .arg("60")
                    .spawn()
                    .unwrap_or_else(|e| panic!("spawn `sleep` from PATH: {e}")),
                false,
            );
            started_tx
                .send((process.0.id(), directory.path().to_owned()))
                .unwrap();
            while !worker_stop.load(Ordering::Acquire) {
                std::thread::yield_now();
            }
            drop(process);
            drop(directory);
            worker_finished.store(true, Ordering::Release);
            drop(tx);
        });
        let (pid, directory) = started.recv_timeout(Duration::from_secs(2)).unwrap();
        (
            Managed {
                stop,
                worker: Some(worker),
                events,
                finished,
                exit: LocalExitObserver::default(),
            },
            pid,
            directory,
        )
    }
    #[test]
    fn native_exit_fixture() {
        let Some(root) = std::env::var_os("SC_UI_SHUTDOWN_EXIT_FIXTURE") else {
            return;
        };
        let root = PathBuf::from(root);
        let mode = std::env::var("SC_UI_SHUTDOWN_EXIT_MODE").unwrap();
        let result = crate::with_local_shutdown(|workers| {
            let mut records = String::new();
            let mut retained = Vec::new();
            for index in 0..3 {
                let (owner, pid, directory) = process_owner(&root);
                writeln!(records, "{pid} {}", directory.display()).unwrap();
                let owner = workers.start(|| Ok(owner)).unwrap();
                if index == 0 {
                    drop(owner);
                } else {
                    retained.push(owner);
                }
            }
            std::fs::write(root.join("children"), records).unwrap();
            assert!(mode != "unwind", "original native loop panic");
            if mode == "error" {
                Err("original native loop error")
            } else {
                Ok(())
            }
        });
        if mode == "error" {
            assert_eq!(result, Err("original native loop error"));
        } else {
            assert_eq!(result, Ok(()));
        }
    }
    #[test]
    fn native_process_exit_reaps_current_opening_and_retired_children_on_success_error_and_unwind()
    {
        for mode in ["success", "error", "unwind"] {
            let root = tempfile::tempdir().unwrap();
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "session::managed::tests::native_exit_fixture",
                    "--nocapture",
                ])
                .env("SC_UI_SHUTDOWN_EXIT_FIXTURE", root.path())
                .env("SC_UI_SHUTDOWN_EXIT_MODE", mode)
                .output()
                .unwrap();
            assert_eq!(
                output.status.success(),
                mode != "unwind",
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            if mode == "unwind" {
                assert!(
                    String::from_utf8_lossy(&output.stderr).contains("original native loop panic")
                );
            }
            let records = std::fs::read_to_string(root.path().join("children")).unwrap();
            let mut leaked = Vec::new();
            for record in records.lines() {
                let (pid, directory) = record.split_once(' ').unwrap();
                let alive = std::process::Command::new("kill")
                    .args(["-0", pid])
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status()
                    .unwrap_or_else(|e| panic!("spawn `kill` from PATH: {e}"))
                    .success();
                if alive {
                    // Exact child from this fixture only. Leave no orphan on regression.
                    let _ = std::process::Command::new("kill")
                        .args(["-KILL", pid])
                        .status();
                }
                if alive || std::path::Path::new(directory).exists() {
                    leaked.push(record.to_owned());
                }
            }
            assert!(
                leaked.is_empty(),
                "{mode} process exit left owned children or run directories: {leaked:?}"
            );
        }
    }
    #[test]
    fn post_loop_signals_every_worker_before_joining_any() {
        let mut owners = Vec::new();
        let mut completed = Vec::new();
        crate::with_local_shutdown(|workers| {
            let stop_a = Arc::new(AtomicBool::new(false));
            let stop_b = Arc::new(AtomicBool::new(false));
            for stop in [&stop_a, &stop_b] {
                let (tx, events) = mpsc::sync_channel(2);
                let a = stop_a.clone();
                let b = stop_b.clone();
                let (done_tx, done) = mpsc::sync_channel(1);
                completed.push(done);
                let worker = std::thread::spawn(move || {
                    let deadline = Instant::now() + Duration::from_secs(2);
                    while !(a.load(Ordering::Acquire) && b.load(Ordering::Acquire)) {
                        assert!(
                            Instant::now() < deadline,
                            "drain joined before signalling all owners"
                        );
                        std::thread::yield_now();
                    }
                    done_tx.send(()).unwrap();
                    drop(tx);
                });
                let owner = Managed {
                    stop: stop.clone(),
                    events,
                    finished: Arc::new(AtomicBool::new(false)),
                    exit: LocalExitObserver::default(),
                    worker: Some(worker),
                };
                let owner = workers.start(|| Ok(owner)).unwrap();
                // Keep both stops clear, as with app state retained by a loop error.
                owners.push(owner);
            }
        });
        for done in completed {
            done.recv_timeout(Duration::from_secs(2)).unwrap();
        }
        drop(owners);
    }
    #[test]
    fn post_loop_return_waits_for_owned_process_cleanup() {
        let stop = Arc::new(AtomicBool::new(false));
        let worker_stop = stop.clone();
        let finished = Arc::new(AtomicBool::new(false));
        let worker_finished = finished.clone();
        let (events_tx, events) = mpsc::sync_channel(2);
        let (stopped_tx, stopped) = mpsc::sync_channel(1);
        let (release_tx, release) = mpsc::sync_channel(1);
        let (reaped_tx, reaped) = mpsc::sync_channel(1);
        let worker = std::thread::spawn(move || {
            let process = Process(
                std::process::Command::new("sleep")
                    .arg("60")
                    .spawn()
                    .unwrap_or_else(|e| panic!("spawn `sleep` from PATH: {e}")),
                false,
            );
            while !worker_stop.load(Ordering::Acquire) {
                std::thread::yield_now();
            }
            stopped_tx.send(()).unwrap();
            release.recv().unwrap();
            drop(process);
            reaped_tx.send(()).unwrap();
            worker_finished.store(true, Ordering::Release);
            drop(events_tx);
        });
        let (returned_tx, returned) = mpsc::sync_channel(1);
        let (tracker_tx, tracker) = mpsc::sync_channel(1);
        let main = std::thread::spawn(move || {
            // The native loop drops its app, then main may return.
            crate::with_local_shutdown(|workers| {
                let owner = Managed {
                    stop,
                    events,
                    finished,
                    exit: LocalExitObserver::default(),
                    worker: Some(worker),
                };
                let owner = workers.start(|| Ok(owner)).unwrap();
                tracker_tx.send(workers).unwrap();
                drop(owner);
            });
            returned_tx.send(()).unwrap();
        });
        stopped.recv_timeout(Duration::from_secs(2)).unwrap();
        let workers = tracker.recv_timeout(Duration::from_secs(2)).unwrap();
        // Stop was observed after app drop; wait until the outer drain has closed
        // admission, while its join is still held at the cleanup gate.
        let deadline = Instant::now() + Duration::from_secs(2);
        let admission_closed = loop {
            match workers.start(|| Err("admission still open".into())) {
                Err(error) if error == "Local session lifetime has ended" => break true,
                _ if Instant::now() >= deadline => break false,
                _ => (),
            }
            std::thread::yield_now();
        };
        let mut spawn_called = false;
        let closed_error = workers
            .start(|| {
                spawn_called = true;
                Err("spawn admitted during drain".into())
            })
            .err();
        let returned_before_cleanup = returned.recv_timeout(Duration::from_millis(100)).is_ok();
        release_tx.send(()).unwrap();
        main.join().unwrap();
        reaped.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(admission_closed, "drain did not close admission");
        assert!(!spawn_called, "drain admitted a new spawn");
        assert_eq!(
            closed_error.as_deref(),
            Some("Local session lifetime has ended")
        );
        assert!(
            !returned_before_cleanup,
            "main returned while its owned child was gated before reaping"
        );
    }
    #[test]
    fn closing_the_owner_signals_without_waiting_and_worker_reaps_child() {
        let stop = Arc::new(AtomicBool::new(false));
        let worker_stop = stop.clone();
        let (events_tx, events) = mpsc::sync_channel(2);
        let (started_tx, started_rx) = mpsc::sync_channel(1);
        let (done_tx, done_rx) = mpsc::sync_channel(1);
        std::thread::spawn(move || {
            let child = Process(
                std::process::Command::new("sleep")
                    .arg("60")
                    .spawn()
                    .unwrap_or_else(|e| panic!("spawn `sleep` from PATH: {e}")),
                false,
            );
            started_tx.send(()).unwrap();
            while !worker_stop.load(Ordering::Acquire) {
                std::thread::sleep(Duration::from_millis(1));
            }
            drop(child);
            done_tx.send(()).unwrap();
            drop(events_tx);
        });
        started_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        let fallback_stop = stop.clone();
        let owner = Managed {
            stop,
            events,
            finished: Arc::new(AtomicBool::new(false)),
            exit: LocalExitObserver::default(),
            worker: None,
        };
        let before = Instant::now();
        drop(owner);
        assert!(
            before.elapsed() < Duration::from_millis(50),
            "owner waited for the process"
        );
        let signalled = done_rx.recv_timeout(Duration::from_millis(100)).is_ok();
        fallback_stop.store(true, Ordering::Release);
        if !signalled {
            done_rx
                .recv_timeout(Duration::from_secs(2))
                .expect("fallback cleanup did not reap child");
        }
        assert!(signalled, "owner drop did not signal worker shutdown");
    }
    #[test]
    fn failed_launch_is_actionable_and_delivered_off_the_caller() {
        let managed = Managed::start(
            "source.sckpt".into(),
            Some("/missing/sc-companion".into()),
            Limits::default(),
        )
        .unwrap();
        let event = managed.events.recv_timeout(Duration::from_secs(2)).unwrap();
        let ManagedEvent::Failed(error) = event else {
            panic!("unexpected ready event")
        };
        assert_eq!(
            error,
            "Companion sc executable is missing at /missing/sc-companion. Supply --sc PATH to the matching sc executable."
        );
    }
}
