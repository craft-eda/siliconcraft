//! The power intent of a design: the record, the view of the design for the UPF reader, the
//! read, and the hook that keeps the names of the record valid.
#![allow(
    unreachable_pub,
    reason = "ratchet in xtask/ratchet.toml: make the item pub(crate) or re-export it"
)]

pub mod codes;
mod guard;
mod hook;
mod paths;
mod read;
mod record;
mod view;

pub use codes::CODES;
pub use guard::guard;
pub use hook::check_change;
pub use read::{Counts, FolderFiles, MAX_FILE_BYTES, MAX_TOTAL_BYTES, read_upf};
pub use record::{FORMAT, POWER_INTENT, PowerIntent};
pub use view::{DesignViewOf, MAX_DEPTH};
