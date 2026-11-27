//! The files of the log of the sweep calls (`equiv.sweep_log`): `latches.tsv` (the register
//! name of each latch leaf of the dumps), `sweep-calls.tsv`, one row per
//! solver call of the sweeps of the induction (streamed through a buffer of 64 KiB), and one
//! dump `sweep-<loop>-<round>[-reset].bin` per sweep with the swept graph and the pairs whose
//! call ran out of conflicts (`sc_equiv_search::induct::write_dump`). A run overwrites these
//! names; a file of an earlier run under another name stays. It is a diagnostic: it changes no
//! result, and the first failure to write is the warning `EQV0031` at the end of the search (a
//! file of the run directory that cannot be written is the error `EQV0013`, which this is not).

use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use sc_api::diag::Diagnostic;
use sc_equiv_search::induct::{SweepEvent, TSV_HEADER, write_dump};

use crate::codes::EQV0031;

/// The open log of one run.
pub(crate) struct SweepLog {
    dir: PathBuf,
    calls: Mutex<BufWriter<File>>,
    error: Mutex<Option<Diagnostic>>,
}

fn fail(name: &str, e: &std::io::Error) -> Diagnostic {
    Diagnostic::new(EQV0031, format!("cannot write {name}: {e}"))
}

impl SweepLog {
    /// Makes the folder and `sweep-calls.tsv` with its header.
    pub(crate) fn open(dir: &Path) -> Result<SweepLog, Diagnostic> {
        std::fs::create_dir_all(dir).map_err(|e| fail("sweep-calls.tsv", &e))?;
        let file =
            File::create(dir.join("sweep-calls.tsv")).map_err(|e| fail("sweep-calls.tsv", &e))?;
        let mut w = BufWriter::with_capacity(1 << 16, file);
        w.write_all(TSV_HEADER.as_bytes())
            .map_err(|e| fail("sweep-calls.tsv", &e))?;
        Ok(SweepLog {
            dir: dir.to_owned(),
            calls: Mutex::new(w),
            error: Mutex::new(None),
        })
    }

    fn note(&self, name: &str, r: std::io::Result<()>) {
        if let Err(e) = r {
            let mut slot = self
                .error
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            slot.get_or_insert_with(|| fail(name, &e));
        }
    }

    /// Writes `latches.tsv`: per latch of the search AIG (the `latch<k>` leaves of the dumps)
    /// its side (`gold`, `impl`, or `-`) and register name with the bit (`-` for none).
    pub(crate) fn write_latches(&self, sides: &[u8], names: &[String]) {
        let mut out = String::from("latch\tside\tname\n");
        for (k, (s, n)) in sides.iter().zip(names).enumerate() {
            let side = match s {
                1 => "gold",
                2 => "impl",
                _ => "-",
            };
            let name = if n.is_empty() { "-" } else { n.as_str() };
            out.push_str(k.to_string().as_str());
            out.push('\t');
            out.push_str(side);
            out.push('\t');
            out.push_str(name);
            out.push('\n');
        }
        let r = std::fs::write(self.dir.join("latches.tsv"), out);
        self.note("latches.tsv", r);
    }

    /// Handles one event of the sweep, on the thread of the loop.
    pub(crate) fn event(&self, e: &SweepEvent<'_>) {
        match e {
            SweepEvent::Call(c) => {
                let r = self
                    .calls
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .write_all(c.tsv_line().as_bytes());
                self.note("sweep-calls.tsv", r);
            }
            SweepEvent::End(end) => {
                let r = self
                    .calls
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .flush();
                self.note("sweep-calls.tsv", r);
                let name = format!(
                    "sweep-{}-{}{}.bin",
                    end.loop_no,
                    end.round,
                    if end.reset { "-reset" } else { "" }
                );
                let r = File::create(self.dir.join(&name)).and_then(|f| {
                    let mut w = BufWriter::new(f);
                    write_dump(end, &mut w)?;
                    w.flush()
                });
                self.note(&name, r);
            }
        }
    }

    /// Flushes the rows and returns the first failure, if any.
    pub(crate) fn finish(self) -> Option<Diagnostic> {
        let r = self
            .calls
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .flush();
        self.note("sweep-calls.tsv", r);
        self.error
            .into_inner()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}
