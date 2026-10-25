//! The knobs of the application itself: the run and the diagnostic policy.

use std::collections::BTreeMap;

sc_api::knobs! {
    /// Knobs of a run.
    pub struct RunKnobs in "run" {
        /// The run seed.
        seed: i64 = 1, range(0, i64::MAX), proposed, stable, semantic;
        /// Worker threads. 0 uses all cores.
        threads: i64 = 0, range(0, 4096), proposed, stable, non_semantic;
        /// Work units a step may use. 0 means no limit.
        work_budget: i64 = 0, range(0, i64::MAX), proposed, stable, non_semantic;
    }
}

sc_api::knobs! {
    /// Knobs of the severity policy.
    pub struct DiagKnobs in "diag" {
        /// The policy per diagnostic code: `allow`, `warn` or `deny`.
        policy: BTreeMap<String, String> = BTreeMap::new(), one_of("allow", "warn", "deny"), proposed, stable, semantic;
        /// Treat every warning as an error.
        deny_warnings: bool = false, any, proposed, stable, semantic;
    }
}
