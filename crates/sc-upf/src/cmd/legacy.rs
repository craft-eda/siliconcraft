//! Commands of earlier UPF versions, and (in later tasks) the legacy and deprecated commands
//! of Annex D.

use sc_tclcore::{MoltResult, Value};

use crate::codes::UPF0002;
use crate::interp::{I, host};

/// A command that UPF 1.0, 2.0 or 2.1 had and 1801-2018 does not define.
pub(super) fn earlier_version(interp: &mut I, argv: &[Value]) -> MoltResult {
    let name = argv[0].as_str().to_owned();
    Err(host(interp).raise(
        UPF0002,
        &format!("`{name}` is a command of an earlier UPF version that IEEE Std 1801-2018 does not define"),
    ))
}
