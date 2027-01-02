//! The knobs of the application itself: the run and the diagnostic policy.

use std::collections::BTreeMap;

craft_api::knobs! {
    /// Knobs of a run.
    pub struct RunKnobs in "run" {
        /// The run seed.
        seed: i64 = 1, range(0, i64::MAX), proposed, stable, semantic;
        /// Worker threads. 0 uses `RAYON_NUM_THREADS` when it is set, else all cores.
        threads: i64 = 0, range(0, 4096), proposed, stable, non_semantic;
        /// Work units a step may use. 0 means no limit. The work of the analyses that a step leases (the timer of a repair step: its build, its sync and its update) is not counted: it goes to a meter, so the budget stops a step at the same point whether its timer was built or kept from the step before.
        work_budget: i64 = 0, range(0, i64::MAX), proposed, stable, non_semantic;
        /// How much a step may spend before it stops on its own rules: `low` ends a lost case
        /// early, `normal` is the default, `high` spends at least as long as `normal`. A step
        /// with stop rules that depend on it maps the level to its own values (the repair of
        /// `route.detailed` is the first); a knob of the step that a flow table, a step table or
        /// `--set` gave a value (also its default value) wins over the level. Proposed: our own choice of levels.
        effort: String = "normal", one_of("low", "normal", "high"), proposed, experimental, semantic;
    }
}

craft_api::knobs! {
    /// Knobs of the severity policy.
    pub struct DiagKnobs in "diag" {
        /// The policy per diagnostic code: `allow`, `warn` or `deny`.
        policy: BTreeMap<String, String> = BTreeMap::new(), one_of("allow", "warn", "deny"), proposed, stable, semantic;
        /// Treat every warning as an error.
        deny_warnings: bool = false, any, proposed, stable, semantic;
    }
}
