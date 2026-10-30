//! The server owner performs every process, directory and diagnostic read on its worker.
use super::serve_command;
use sc_view::{
    client::{Client, LocalTarget},
    limits::Limits,
};
use std::{
    io::{ErrorKind, Read},
    path::PathBuf,
    process::{Child, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, SyncSender},
    },
    time::{Duration, Instant},
};
pub enum ManagedEvent {
    Started(Box<Client>),
    Failed(String),
}
pub struct Managed {
    stop: Arc<AtomicBool>,
    events: Receiver<ManagedEvent>,
    pub finished: Arc<AtomicBool>,
}
impl Managed {
    pub fn start(
        checkpoint: PathBuf,
        executable: Option<PathBuf>,
        limits: Limits,
    ) -> Result<Self, String> {
        let stop = Arc::new(AtomicBool::new(false));
        let worker_stop = stop.clone();
        let finished = Arc::new(AtomicBool::new(false));
        let worker_finished = finished.clone();
        let (tx, events) = mpsc::sync_channel(2);
        std::thread::Builder::new()
            .name("checkpoint-owner".into())
            .spawn(move || {
                let result = run(&checkpoint, executable, &limits, &worker_stop, &tx);
                worker_finished.store(true, Ordering::Release);
                if let Err(error) = result {
                    let _ = tx.try_send(ManagedEvent::Failed(error));
                }
            })
            .map_err(|e| format!("Cannot start checkpoint owner: {e}"))?;
        Ok(Self {
            stop,
            events,
            finished,
        })
    }
    pub fn poll(&self) -> Option<ManagedEvent> {
        self.events.try_recv().ok()
    }
    pub fn stop(&self) {
        self.stop.store(true, Ordering::Release);
    }
}
impl Drop for Managed {
    fn drop(&mut self) {
        self.stop();
    }
}
struct Process(Child);
impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
fn run(
    checkpoint: &std::path::Path,
    executable: Option<PathBuf>,
    limits: &Limits,
    stop: &AtomicBool,
    tx: &SyncSender<ManagedEvent>,
) -> Result<(), String> {
    let executable = executable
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
    let mut process = Process(
        serve_command(&executable, checkpoint, directory.path())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("Cannot launch {}: {e}", executable.display()))?,
    );
    let mut stderr = process
        .0
        .stderr
        .take()
        .ok_or("Missing server diagnostics pipe")?;
    let flags = rustix::fs::fcntl_getfl(&stderr).map_err(|e| e.to_string())?;
    rustix::fs::fcntl_setfl(&stderr, flags | rustix::fs::OFlags::NONBLOCK)
        .map_err(|e| e.to_string())?;
    let started = Instant::now();
    let mut output = Vec::new();
    let mut connected = false;
    loop {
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
        if let Some(status) = process.0.try_wait().map_err(|e| e.to_string())? {
            // One last bounded drain after exit retains final registered diagnostic text.
            for _ in 0..16 {
                match stderr.read(&mut bytes) {
                    Ok(0) | Err(_) => break,
                    Ok(count) => {
                        let remaining = 65536_usize.saturating_sub(output.len());
                        output.extend_from_slice(&bytes[..count.min(remaining)]);
                    }
                }
            }
            return Err(format!(
                "Local server exited ({status}).\n{}",
                String::from_utf8_lossy(&output)
            ));
        }
        if stop.load(Ordering::Acquire) {
            return Ok(());
        }
        if !connected && directory.path().join("session.json").is_file() {
            let client = Client::connect_local(
                LocalTarget {
                    executable: executable.clone(),
                    run: directory.path().to_owned(),
                },
                limits.clone(),
            )
            .map_err(|e| e.to_string())?;
            tx.try_send(ManagedEvent::Started(Box::new(client)))
                .map_err(|_| "Checkpoint owner was closed".to_string())?;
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
    #[test]
    fn closing_the_owner_signals_without_waiting_and_worker_reaps_child() {
        let stop = Arc::new(AtomicBool::new(false));
        let worker_stop = stop.clone();
        let (events_tx, events) = mpsc::sync_channel(2);
        let (started_tx, started_rx) = mpsc::sync_channel(1);
        let (done_tx, done_rx) = mpsc::sync_channel(1);
        std::thread::spawn(move || {
            let child = Process(
                std::process::Command::new("/bin/sleep")
                    .arg("60")
                    .spawn()
                    .unwrap(),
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
