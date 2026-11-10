//! The fixtures of the crate: a checkpoint, a run directory, a running server.

pub use sc_server::testing::{
    Running, options, run_dir, start, wired_db, write_checkpoint, write_wired_checkpoint,
};
