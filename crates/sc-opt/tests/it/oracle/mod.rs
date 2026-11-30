//! The oracle bench of the timing optimisation engine: cases whose best result is known by
//! construction, by a closed form or by exhaustive search, graded against the code as it is.
//! `bench/reference/opt-oracle.toml` holds one row per case (today's value, the best known, the
//! source of the best). A case that gets better or worse than its row fails, so a change of the
//! engine shows here in seconds and the row is rewritten on purpose.

mod cases;
mod chains;
mod limits;
mod model;
mod nets;
mod removal;
