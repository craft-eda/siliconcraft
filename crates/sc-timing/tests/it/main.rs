//! The integration tests of `sc-timing`: one binary, one module per former test file.
#![allow(
    unreachable_pub,
    reason = "ratchet in xtask/ratchet.toml: make the item pub(crate) or re-export it"
)]

mod async_checks;
mod block_constraints;
mod block_cut;
mod block_exchange;
mod block_placed;
mod ccs_measure;
mod ceff_measure;
mod ceff_sky130;
mod clock_pass;
mod common;
mod determinism;
mod dont_touch_keep;
mod estimate_tree;
mod golden;
mod incremental;
mod inputs;
mod io_latency;
mod latency_annotations;
mod layer_rc;
mod output_arcs;
mod pin_func;
mod report_golden;
mod sky130;
mod source_trait;
mod stage_calc;
mod stage_nets;
mod wave_measure;
mod wave_residual_measure;
mod wave_sink_measure;
mod wire_c_table;

/// The folder of this crate, read at run time: `env!` keeps the path of the worktree whose build
/// was cloned for a new worktree (`cargo xtask ci` checks that tests do not use it).
fn manifest_dir() -> &'static str {
    static DIR: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    DIR.get_or_init(|| {
        std::env::var("CARGO_MANIFEST_DIR").unwrap_or_else(|_| {
            panic!("CARGO_MANIFEST_DIR is not set: run the tests with cargo test or nextest")
        })
    })
}

thread_local! {
    /// The estimator of each timer `from_db` made, by estimator ID, so every sync of a timer
    /// gets the estimator it was built with, as an optimiser holds it.
    static PARAS: std::cell::RefCell<std::collections::BTreeMap<u64, sc_timing::Estimator>> =
        const { std::cell::RefCell::new(std::collections::BTreeMap::new()) };
}

/// The estimator the cursor of `t` names, or a new one when it has none.
fn take_para(t: &sc_timing::Timer) -> sc_timing::Estimator {
    t.para_cursor()
        .and_then(|(id, _)| PARAS.with(|m| m.borrow_mut().remove(&id)))
        .unwrap_or_default()
}

fn put_para(p: sc_timing::Estimator) {
    PARAS.with(|m| m.borrow_mut().insert(p.id(), p));
}

/// Tests: a timer on the committed placement of its database, with the estimator it was
/// built with (`from_db`).
pub(crate) trait Committed {
    /// [`sc_timing::Timer::sync`] on the committed placement of `db`.
    fn sync_db(
        &mut self,
        db: &craft_db::Db,
        job: &craft_kernel::Job,
    ) -> Result<(), craft_api::diag::Diagnostic>;
    /// [`sc_timing::Timer::evaluate`] on the committed placement of `db`.
    fn evaluate_db(
        &mut self,
        db: &craft_db::Db,
        mv: &sc_timing::Move,
        limit: u32,
        job: &craft_kernel::Job,
    ) -> Result<sc_timing::Delta, craft_api::diag::Diagnostic>;
}

impl Committed for sc_timing::Timer {
    fn sync_db(
        &mut self,
        db: &craft_db::Db,
        job: &craft_kernel::Job,
    ) -> Result<(), craft_api::diag::Diagnostic> {
        let snap = db.snapshot();
        let at = craft_db::DesignPlacement::of(db.id(), &snap);
        let mut p = take_para(self);
        let r = self.sync(db, &at, &mut p, job);
        put_para(p);
        r
    }

    fn evaluate_db(
        &mut self,
        db: &craft_db::Db,
        mv: &sc_timing::Move,
        limit: u32,
        job: &craft_kernel::Job,
    ) -> Result<sc_timing::Delta, craft_api::diag::Diagnostic> {
        let snap = db.snapshot();
        let at = craft_db::DesignPlacement::of(db.id(), &snap);
        let mut p = take_para(self);
        let r = self.evaluate(mv, sc_timing::Scenario(0), limit, &at, &mut p, job);
        put_para(p);
        r
    }
}

/// Tests: [`sc_timing::Timer::from_db`] on the committed placement of `db`.
pub(crate) fn from_db(
    db: &craft_db::Db,
    knobs: &sc_timing::TimingKnobs,
    wire: &sc_timing::WireKnobs,
    job: &craft_kernel::Job,
) -> Result<(sc_timing::Timer, Vec<craft_api::diag::Diagnostic>), craft_api::diag::Diagnostic> {
    let snap = db.snapshot();
    let at = craft_db::DesignPlacement::of(db.id(), &snap);
    let mut p = sc_timing::Estimator::new();
    let r = sc_timing::Timer::from_db(db, &at, &mut p, knobs, wire, job);
    put_para(p);
    r
}
