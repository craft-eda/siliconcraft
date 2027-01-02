//! Unit tests of the persistent checked execution that need the Session internals.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::pedantic,
    reason = "test code"
)]
#![allow(clippy::disallowed_methods, reason = "test code")]

use super::*;

#[cfg(test)]
mod tests {
    use super::*;
    use craft_cmd_base::BuildId;
    use craft_worker::Workers;
    use std::sync::Arc;

    #[derive(serde::Deserialize, schemars::JsonSchema)]
    #[serde(rename_all = "snake_case")]
    enum ReadonlyAction {
        Commit,
        Replace,
        Compact,
        Reserve,
        Query,
        Observed,
    }
    #[derive(serde::Deserialize, schemars::JsonSchema)]
    struct ReadonlyParams {
        /// The deliberate design action.
        action: ReadonlyAction,
    }
    struct ReadonlyQuery;
    impl craft_api::command::Command<craft_kernel::Ctx> for ReadonlyQuery {
        type Params = ReadonlyParams;
        type Output = u32;
        fn meta(&self) -> craft_api::command::CommandMeta {
            craft_api::command::CommandMeta::new(
                "test.readonly",
                "Exercise the design read-only boundary.",
                craft_api::command::CommandKind::Query,
                craft_api::command::Stability::Experimental,
                &[],
                &[],
            )
            .with_stub_help()
            .with_optional_phases(&["integration"])
        }
        fn run(
            &self,
            ctx: &mut craft_kernel::Ctx,
            params: ReadonlyParams,
        ) -> Result<u32, Diagnostic> {
            match params.action {
                ReadonlyAction::Commit => {
                    let mut txn = ctx.db.begin();
                    txn.add_module("committed");
                    let _ = txn.commit("misclassified query");
                }
                ReadonlyAction::Replace => ctx.db = craft_db::Db::new(),
                ReadonlyAction::Compact => {
                    ctx.db.compact()?;
                }
                ReadonlyAction::Reserve => {
                    ctx.db.begin().add_module("reserved");
                }
                ReadonlyAction::Query => (),
                ReadonlyAction::Observed => {
                    let _phase = ctx.env.live.phase("integration");
                    ctx.env.events.metric(None, "integration.value", 7.0);
                    ctx.env.emit(Diagnostic::new(
                        craft_api::diag::API0005,
                        "integration observation",
                    ));
                }
            }
            Ok(ctx.db.snapshot().design.modules.len())
        }
    }
    pub(super) fn readonly_fixture() -> (Session, RunOptions, tempfile::TempDir) {
        use craft_api::command::Registry as _;
        let build = BuildId::from_parts("0.0.0", Some("abc"), false);
        let registry = Arc::new(
            Registry::standard_with_extra(&build, |registry| registry.add(Box::new(ReadonlyQuery)))
                .unwrap(),
        );
        let options = RunOptions {
            from: None,
            to: None,
            set: Vec::new(),
            hermetic: false,
            python: false,
            build: build.clone(),
            workers: Workers::default(),
        };
        let dir = tempfile::tempdir().unwrap();
        let run = crate::rundir::RunDir::create(&dir.path().join("run")).unwrap();
        let mut session = Session::new(registry, build.clone(), &options.workers).unwrap();
        session
            .replace_store(Box::new(crate::store::CheckpointStore::new(
                &run,
                None,
                &build,
                &options.workers,
                false,
            )))
            .unwrap();
        session
            .enable_interactive(SessionHistoryPolicy::new(4).unwrap())
            .unwrap();
        (session, options, dir)
    }
    pub(super) fn readonly_step(action: &str) -> Step {
        Step {
            path: StepPath::parse("command").unwrap(),
            command: "test.readonly".into(),
            params: serde_json::json!({"action":action}),
            knobs: toml::Table::new(),
            pipeline: None,
            enabled: true,
            input: None,
            pre: Vec::new(),
            post: Vec::new(),
        }
    }
    #[test]
    fn readonly_boundary_rejects_commit_replace_compact_and_dropped_reservations_before_save() {
        for action in ["commit", "replace", "compact", "reserve"] {
            let (mut session, options, dir) = readonly_fixture();
            let key = session.canonical_command_key().unwrap();
            let facts = session.accepted_facts();
            let result = session
                .run_interactive_with_access(
                    key,
                    readonly_step(action),
                    &options,
                    &mut [],
                    ExecutionAccess::DesignReadOnly,
                )
                .unwrap();
            assert_eq!(
                result.disposition,
                InteractiveDisposition::Rejected,
                "{action}"
            );
            assert_eq!(result.recovery, InteractiveRecovery::Restored, "{action}");
            assert_eq!(
                result.readiness,
                InteractiveReadiness::RecoveryBaselinePending,
                "{action}"
            );
            assert!(result.output.is_none());
            let error = result
                .diagnostics
                .iter()
                .find(|diagnostic| diagnostic.code().as_str() == "APP1115")
                .unwrap();
            assert_eq!(
                error.message,
                "command changed the design across a read-only execution boundary"
            );
            assert_eq!(session.accepted_facts(), facts);
            assert!(session.interactive_history().unwrap().records().is_empty());
            assert!(session.db().history().is_empty());
            assert_eq!(session.db().snapshot().design.modules.len(), 0);
            assert!(!dir.path().join("run/checkpoints/command.sckpt").exists());
            assert!(!dir.path().join("run/checkpoints/command.alias").exists());
        }
    }
    #[test]
    fn ordinary_query_keeps_readwrite_behavior_and_readonly_query_succeeds() {
        let (mut session, options, _dir) = readonly_fixture();
        let result = session
            .run_interactive(
                session.canonical_command_key().unwrap(),
                readonly_step("commit"),
                &options,
                &mut [],
            )
            .unwrap();
        assert_eq!(
            result.disposition,
            InteractiveDisposition::Accepted,
            "{:?}",
            result.diagnostics
        );
        assert_eq!(result.recovery, InteractiveRecovery::NotNeeded);
        let mut step = readonly_step("query");
        step.path = StepPath::parse("query").unwrap();
        let result = session
            .run_interactive_with_access(
                session.canonical_command_key().unwrap(),
                step,
                &options,
                &mut [],
                ExecutionAccess::DesignReadOnly,
            )
            .unwrap();
        assert_eq!(result.disposition, InteractiveDisposition::Accepted);
        assert_eq!(result.output, Some(serde_json::json!(1)));
    }

    #[test]
    fn stale_key_is_rejected_before_output_file_or_epoch_change() {
        let (mut session, options, dir) = readonly_fixture();
        let output = dir.path().join("stale.def");
        let mut step = readonly_step("query");
        step.command = "io.write_def".into();
        step.params = serde_json::json!({"out":output,"def_version":"5.8"});
        let before = session.db().command_revision();
        let facts = session.accepted_facts();
        let key = session.canonical_command_key().unwrap();
        assert!(matches!(
            session.run_interactive_with_access(
                StateKey {
                    epoch: key.epoch + 1,
                    ..key
                },
                step,
                &options,
                &mut [],
                ExecutionAccess::DesignReadOnly
            ),
            Err(InteractiveAdmissionError::StaleState)
        ));
        assert!(!output.exists());
        assert_eq!(session.db().command_revision(), before);
        assert_eq!(session.accepted_facts(), facts);
        assert!(session.interactive_history().unwrap().records().is_empty());
        assert!(!session.recovery.pending);
        assert!(session.recovery.current.is_none());
    }
    #[test]
    fn materialized_baseline_is_ready_after_preparation_refusal_despite_pending_flag() {
        let (mut session, options, _dir) = readonly_fixture();
        let result = session
            .run_interactive_with_access(
                session.canonical_command_key().unwrap(),
                readonly_step("commit"),
                &options,
                &mut [],
                ExecutionAccess::DesignReadOnly,
            )
            .unwrap();
        assert_eq!(
            result.readiness,
            InteractiveReadiness::RecoveryBaselinePending
        );
        let mut step = readonly_step("query");
        step.path = StepPath::parse("missing_facts").unwrap();
        step.command = "place.check".into();
        step.params = serde_json::json!({"require":"legal"});
        let error = session
            .run_interactive_with_access(
                session.canonical_command_key().unwrap(),
                step,
                &options,
                &mut [],
                ExecutionAccess::DesignReadOnly,
            )
            .unwrap_err();
        let InteractiveAdmissionError::Diagnostic(error) = error else {
            panic!("expected missing-facts diagnostic")
        };
        assert_eq!(error.code().as_str(), "APP0701");
        assert!(session.recovery.pending);
        assert!(session.accepted.as_ref().unwrap().origin.is_some());
        assert_eq!(
            session.interactive_state().readiness,
            InteractiveReadiness::Ready
        );
    }

    #[test]
    fn recovery_sequence_exhaustion_has_its_own_diagnostic_without_a_file_owner() {
        let build = BuildId::from_parts("0.0.0", Some("abc"), false);
        let mut session = Session::new(
            Arc::new(Registry::standard(&build).unwrap()),
            build,
            &Workers::default(),
        )
        .unwrap();
        session.recovery.pending = true;
        session.recovery.next = u64::MAX;
        let error = session.ensure_recovery().unwrap_err();
        assert_eq!(error.code().as_str(), "APP1108");
        assert!(error.message.contains("identity counter exhausted"));
        assert!(session.recovery.current.is_none());
    }
    #[test]
    fn rollback_failure_keeps_original_diagnostic_and_revokes_command_authority() {
        let build = BuildId::from_parts("0.0.0", Some("abc"), false);
        let reg = Arc::new(Registry::standard(&build).unwrap());
        let mut session = Session::new(reg, build, &Workers::default()).unwrap();
        session
            .enable_interactive(SessionHistoryPolicy::new(2).unwrap())
            .unwrap();
        let key = session.canonical_command_key().unwrap();
        let before = session.accepted.clone().unwrap();
        let mut checkpoint = session.ctx.db.begin_command_checkpoint();
        checkpoint.restore(&mut session.ctx.db).unwrap();
        let mut diags = Vec::new();
        push_late(
            &mut diags,
            Diagnostic::new(craft_api::diag::API0001, "original failure"),
            "a",
        );
        session.reject_interactive(checkpoint, before, &mut diags, "a");
        assert_eq!(diags[0].2.message, "original failure");
        assert_eq!(diags[1].2.code().as_str(), "APP1106");
        assert!(diags[1].2.message.contains("already resolved"));
        assert!(session.failed_checkpoint.is_some());
        assert!(session.accepted.is_none());
        assert_eq!(session.canonical_command_key(), None);
        assert_ne!(session.canonical_command_key(), Some(key));
        assert_eq!(
            session.interactive_state().readiness,
            InteractiveReadiness::InvalidCurrent
        );
    }

    struct CountCommand {
        id: &'static str,
        kind: craft_api::command::CommandKind,
        undoable: bool,
        calls: Arc<std::sync::atomic::AtomicUsize>,
    }
    impl craft_api::command::Command<craft_kernel::Ctx> for CountCommand {
        type Params = ReadonlyParams;
        type Output = ();
        fn meta(&self) -> craft_api::command::CommandMeta {
            let meta = craft_api::command::CommandMeta::new(
                self.id,
                "Exercise whole-command actions.",
                self.kind,
                craft_api::command::Stability::Experimental,
                &[],
                &[],
            )
            .with_undoable(self.undoable)
            .with_stub_help();
            if self.id == "test.consumer" {
                meta.with_facts(&[craft_api::fact::Fact::Constraints], &[], &[])
            } else if self.kind == craft_api::command::CommandKind::Mutation {
                meta.with_facts(&[], &[craft_api::fact::Fact::Constraints], &[])
            } else {
                meta
            }
        }
        fn run(&self, ctx: &mut craft_kernel::Ctx, p: ReadonlyParams) -> Result<(), Diagnostic> {
            self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            match p.action {
                ReadonlyAction::Commit => {
                    for label in ["first", "middle", "last"] {
                        let mut tx = ctx.db.begin();
                        let module = tx.add_module(label);
                        let inst = tx.add_inst(
                            craft_db::ROOT_SCOPE,
                            label,
                            module,
                            craft_db::tables::MasterRef::Module(module),
                        )?;
                        let x = match label {
                            "first" => 10,
                            "middle" => 20,
                            _ => 30,
                        };
                        tx.place(
                            inst,
                            craft_core::geom::Point { x, y: 5 },
                            craft_core::geom::Orient::N,
                            craft_db::tables::PlaceStatus::Placed,
                        )?;
                        let _ = tx.commit(label);
                    }
                }
                ReadonlyAction::Replace => ctx.db = craft_db::Db::new(),
                _ => (),
            }
            Ok(())
        }
    }
    fn action_fixture() -> (
        Session,
        RunOptions,
        tempfile::TempDir,
        Arc<std::sync::atomic::AtomicUsize>,
    ) {
        use craft_api::command::{CommandKind, Registry as _};
        let (mut session, options, dir) = readonly_fixture();
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        session.reg = Arc::new(
            Registry::standard_with_extra(&options.build, |registry| {
                for (id, kind, undoable) in [
                    ("test.mutation", CommandKind::Mutation, true),
                    ("test.barrier", CommandKind::Mutation, false),
                    ("test.count_query", CommandKind::Query, false),
                    ("test.fact_query", CommandKind::Query, false),
                    ("test.consumer", CommandKind::Query, false),
                ] {
                    registry.add(Box::new(CountCommand {
                        id,
                        kind,
                        undoable,
                        calls: Arc::clone(&calls),
                    }));
                }
            })
            .unwrap(),
        );
        (session, options, dir, calls)
    }
    fn action_step(path: &str, command: &str, action: &str) -> Step {
        let mut step = readonly_step(action);
        step.path = StepPath::parse(path).unwrap();
        step.command = command.into();
        step
    }
    fn accept_action_step(
        session: &mut Session,
        options: &RunOptions,
        path: &str,
        command: &str,
        action: &str,
    ) {
        let result = session
            .run_interactive(
                session.canonical_command_key().unwrap(),
                action_step(path, command, action),
                options,
                &mut [],
            )
            .unwrap();
        assert_eq!(
            result.disposition,
            InteractiveDisposition::Accepted,
            "{:?}",
            result.diagnostics
        );
    }
    #[test]
    fn ordinary_command_revision_exhaustion_precedes_effects() {
        let (mut session, options, dir, calls) = action_fixture();
        session.interactive.as_mut().unwrap().revision = u64::MAX;
        session.recovery.pending = true;
        let token = session.command_state_key();
        for command in ["test.mutation", "test.count_query"] {
            let error = session
                .run_interactive(
                    session.canonical_command_key().unwrap(),
                    action_step("refused", command, "commit"),
                    &options,
                    &mut [],
                )
                .unwrap_err();
            let InteractiveAdmissionError::Diagnostic(d) = error else {
                panic!("diagnostic required")
            };
            assert_eq!(d.code(), codes::ACTION_REVISION_EXHAUSTED);
            assert_eq!(
                d.message,
                "logical command revision exhausted before effects"
            );
            assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 0);
            assert_eq!(session.command_state_key(), token);
            assert!(session.interactive_history().unwrap().records().is_empty());
            assert!(session.db().history().is_empty());
            assert!(session.recovery.current.is_none());
            assert!(matches!(
                &session.scratch,
                crate::session::Scratch::Temp(None)
            ));
            assert_eq!(
                std::fs::read_dir(dir.path().join("run/checkpoints"))
                    .unwrap()
                    .count(),
                0
            );
        }
    }
    #[test]
    fn source_changed_command_keeps_monotonic_revision_and_reenable_acquire_preserve_counter() {
        let (mut session, options, _dir, _calls) = action_fixture();
        accept_action_step(&mut session, &options, "a", "test.mutation", "commit");
        let first = session.command_state_key().unwrap();
        accept_action_step(
            &mut session,
            &options,
            "replace",
            "test.mutation",
            "replace",
        );
        let second = session.command_state_key().unwrap();
        assert_eq!(second.revision, first.revision + 1);
        assert!(second.state.design > first.state.design);
        accept_action_step(&mut session, &options, "q", "test.count_query", "query");
        let third = session.command_state_key().unwrap();
        assert_eq!(third.revision, second.revision + 1);
        let d = session
            .undo_interactive(third)
            .unwrap_err()
            .diagnostic()
            .unwrap();
        assert_eq!(d.code(), codes::ACTION_UNCERTIFIED_SPAN);
        assert!(d.message.contains("source or generation changed"));
        session
            .enable_interactive(SessionHistoryPolicy::new(4).unwrap())
            .unwrap();
        assert_eq!(
            session.command_state_key().unwrap().revision,
            third.revision
        );
        let ordinary = Flow {
            knobs: toml::Table::new(),
            steps: vec![action_step("ordinary", "test.count_query", "query")],
        };
        session.run_flow(&ordinary, &options, &mut []).unwrap();
        assert_eq!(
            session.command_state_key().unwrap().revision,
            third.revision
        );
        assert_eq!(session.interactive_history().unwrap().records().len(), 3);
    }
    #[test]
    fn action_revision_exhaustion_and_pruned_span_refuse_without_candidate() {
        let (mut session, options, dir, _calls) = action_fixture();
        accept_action_step(&mut session, &options, "a", "test.mutation", "commit");
        session.interactive.as_mut().unwrap().revision = u64::MAX;
        let before = session.db().command_revision();
        let d = session
            .undo_interactive(session.command_state_key().unwrap())
            .unwrap_err()
            .diagnostic()
            .unwrap();
        assert_eq!(d.code(), codes::ACTION_REVISION_EXHAUSTED);
        assert!(d.message.contains("before effects"));
        assert_eq!(session.db().command_revision(), before);
        session.interactive.as_mut().unwrap().revision = 1;
        let Err(error) =
            session.plan_action_with_epoch(session.command_state_key().unwrap(), false, u64::MAX)
        else {
            panic!("epoch exhaustion must refuse the preflight")
        };
        let d = error.diagnostic().unwrap();
        assert_eq!(d.code(), codes::ACTION_EPOCH_EXHAUSTED);
        assert!(d.message.contains("one recovery epoch"));
        assert_eq!(session.db().command_revision(), before);
        assert!(session.recovery.candidate.is_none());
        let mut groups = session.db().history().to_vec();
        groups[1].epoch = groups[0].epoch;
        let d = crate::session::interactive_actions::validate_original_groups(&groups, 0, 1)
            .unwrap_err();
        assert_eq!(d.code(), codes::ACTION_UNCERTIFIED_SPAN);
        assert!(d.message.contains("group epoch differs"));
        session.ctx.db.set_undo_limit(2);
        let before = session.db().command_revision();
        let d = session
            .undo_interactive(session.command_state_key().unwrap())
            .unwrap_err()
            .diagnostic()
            .unwrap();
        assert_eq!(d.code(), codes::ACTION_UNCERTIFIED_SPAN);
        assert!(d.message.contains("pruned"));
        assert_eq!(session.db().command_revision(), before);
        assert_eq!(session.db().history_state().applied, 2);
        assert!(session.recovery.candidate.is_none());
        assert!(
            !dir.path()
                .join("run/checkpoints/session_recovery.r1.sckpt")
                .exists()
        );
    }
    #[test]
    fn exact_stale_error_split_and_fact_consumer_contract() {
        let (mut session, options, _dir, calls) = action_fixture();
        let old = session.command_state_key().unwrap();
        accept_action_step(&mut session, &options, "fact", "test.mutation", "query");
        let current = session.command_state_key().unwrap();
        assert_eq!(old.state, current.state);
        let error = session.undo_interactive(old).unwrap_err();
        assert!(matches!(
            error,
            InteractiveAdmissionError::StaleCommandState
        ));
        let d = error.diagnostic().unwrap();
        assert_eq!(d.code(), codes::ACTION_STATE_STALE);
        assert!(d.message.contains("state matches"));
        let wrong = ActionKey {
            state: StateKey {
                epoch: current.state.epoch + 1,
                ..current.state
            },
            ..old
        };
        assert!(matches!(
            session.undo_interactive(wrong),
            Err(InteractiveAdmissionError::StaleState)
        ));
        session.undo_interactive(current).unwrap();
        let before = calls.load(std::sync::atomic::Ordering::SeqCst);
        let d = session
            .run_interactive(
                session.canonical_command_key().unwrap(),
                action_step("consumer", "test.consumer", "query"),
                &options,
                &mut [],
            )
            .unwrap_err()
            .diagnostic()
            .unwrap();
        assert_eq!(d.code(), codes::FACT_MISSING);
        assert!(d.message.contains("requires fact `constraints`"));
        assert_eq!(d.payload["fact"], "constraints");
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), before);
        assert_eq!(
            session.command_state_key().unwrap().revision,
            current.revision + 1
        );
        session
            .redo_interactive(session.command_state_key().unwrap())
            .unwrap();
        accept_action_step(&mut session, &options, "consumer", "test.consumer", "query");
    }
    #[test]
    fn precise_barriers_mutating_hook_and_python_classification() {
        use crate::session::{ActionBarrier, ActionClass};
        for (command, code, reason) in [
            (
                "test.barrier",
                codes::ACTION_NON_UNDOABLE,
                "mutation participant",
            ),
            (
                "test.fact_query",
                codes::ACTION_QUERY_CHANGED_STATE,
                "nominal query changed accepted state",
            ),
        ] {
            let (mut session, options, _dir, _calls) = action_fixture();
            accept_action_step(
                &mut session,
                &options,
                "barrier",
                command,
                if command == "test.fact_query" {
                    "commit"
                } else {
                    "query"
                },
            );
            let before = session.db().command_revision();
            let d = session
                .undo_interactive(session.command_state_key().unwrap())
                .unwrap_err()
                .diagnostic()
                .unwrap();
            assert_eq!(d.code(), code);
            assert!(d.message.contains(reason));
            assert_eq!(d.payload["sequence"], 1);
            assert_eq!(session.db().command_revision(), before);
            assert!(session.recovery.candidate.is_none());
        }
        let (mut session, options, _dir, _calls) = action_fixture();
        let mut step = action_step("hook", "test.count_query", "query");
        step.pre.push(Hook::Command {
            command: "test.mutation".into(),
            params: serde_json::json!({"action":"commit"})
                .as_object()
                .unwrap()
                .clone(),
        });
        let result = session
            .run_interactive(
                session.canonical_command_key().unwrap(),
                step,
                &options,
                &mut [],
            )
            .unwrap();
        assert_eq!(result.disposition, InteractiveDisposition::Accepted);
        assert_eq!(
            session.interactive_history().unwrap().records()[0].action,
            ActionClass::UndoableMutation
        );
        session
            .undo_interactive(session.command_state_key().unwrap())
            .unwrap();
        assert_eq!(session.db().history_state().applied, 0);
        let defensive = action_step("defensive", "test.count_query", "query");
        assert_eq!(
            crate::session::interactive_actions::classify(
                &session.reg,
                &defensive,
                crate::session::UndoEvidence::NoGroups,
                true,
                false
            ),
            ActionClass::Barrier(ActionBarrier::QueryChangedState)
        );
        let mut python = action_step("python", "test.count_query", "query");
        python.post.push(Hook::Python {
            python: "pass".into(),
        });
        assert_eq!(
            crate::session::interactive_actions::classify(
                &session.reg,
                &python,
                crate::session::UndoEvidence::NoGroups,
                true,
                true
            ),
            ActionClass::Barrier(ActionBarrier::PythonHook)
        );
    }
    #[test]
    fn no_group_action_allows_pruned_older_groups_and_admits_candidate_before_effects() {
        let (mut session, options, _dir, _calls) = action_fixture();
        accept_action_step(&mut session, &options, "a", "test.mutation", "commit");
        accept_action_step(&mut session, &options, "fact", "test.mutation", "query");
        session.ctx.db.set_undo_limit(2);
        let before = session.db().command_revision();
        let token = session.command_state_key().unwrap();
        let result = session.undo_interactive(token).unwrap();
        assert_eq!(result.disposition, InteractiveDisposition::Accepted);
        assert_eq!(session.db().command_revision(), before);
        assert_eq!(session.db().history_state().applied, 2);
        assert_eq!(
            session
                .interactive_history()
                .unwrap()
                .active_records()
                .map(|r| r.sequence)
                .collect::<Vec<_>>(),
            [1]
        );
    }
    #[test]
    fn ordinary_acquire_preserves_owned_current_and_candidate_then_repeated_reset() {
        let (mut session, options, dir, _calls) = action_fixture();
        accept_action_step(&mut session, &options, "a", "test.mutation", "commit");
        session
            .undo_interactive(session.command_state_key().unwrap())
            .unwrap();
        let hash = state_seed(&session.ctx.db, session.accepted_facts().unwrap()).unwrap();
        let path = recovery_path(2).unwrap();
        session
            .store
            .save_recovery_baseline(
                &path,
                hash,
                session.accepted_facts().unwrap(),
                &session.ctx.db,
            )
            .unwrap();
        session.recovery.candidate = Some(Baseline { number: 2, hash });
        session.recovery.next = 3;
        assert!(session.recovery.current.is_some());
        assert!(session.recovery.cleanup.is_none());
        for name in ["ordinary1", "ordinary2"] {
            let flow = Flow {
                knobs: toml::Table::new(),
                steps: vec![action_step(name, "test.count_query", "query")],
            };
            assert!(session.run_flow(&flow, &options, &mut []).unwrap().ok);
        }
        assert!(session.recovery.current.is_none());
        for number in [1, 2] {
            let path = recovery_path(number).unwrap();
            assert!(session.store.owns_recovery_baseline(&path, hash));
        }
        accept_action_step(&mut session, &options, "q", "test.count_query", "query");
        for number in [1, 2] {
            let path = recovery_path(number).unwrap();
            assert!(!session.store.owns_recovery_baseline(&path, hash));
            assert!(
                !dir.path()
                    .join("run/checkpoints")
                    .join(format!("session_recovery.r{number}.sckpt"))
                    .exists()
            );
        }
    }
}

#[cfg(test)]
mod integration_live_tests {
    use super::tests::{readonly_fixture, readonly_step};
    use crate::stream::{SpanKind, StreamEvent, StreamListener};
    use std::sync::{Arc, Mutex};

    #[derive(Default)]
    struct Collect(Mutex<Vec<StreamEvent>>);
    impl StreamListener for Collect {
        fn event(&self, event: &StreamEvent) {
            self.0.lock().unwrap().push(event.clone());
        }
    }

    #[test]
    fn serialized_command_keeps_live_events_diagnostics_and_final_metrics() {
        let (session, options, _dir) = readonly_fixture();
        let events = Arc::new(Collect::default());
        let mut session = session.with_live(events.clone());
        let key = session.canonical_command_key().unwrap();
        let result = session
            .run_interactive(key, readonly_step("observed"), &options, &mut [])
            .unwrap();
        assert_eq!(result.disposition, super::InteractiveDisposition::Accepted);
        assert_eq!(result.metrics.len(), 1);
        assert_eq!(result.metrics[0].name, "integration.value");
        assert_eq!(result.metrics[0].value.to_bits(), 7.0f64.to_bits());
        let live = events.0.lock().unwrap();
        assert_eq!(live.len(), 5, "{live:?}");
        assert!(
            matches!(&live[0], StreamEvent::StepBegin { command, .. } if command == "test.readonly")
        );
        assert!(
            matches!(&live[1], StreamEvent::Open { parent: None, span: SpanKind::Phase { name, .. }, .. } if name == "integration")
        );
        assert!(
            matches!(&live[2], StreamEvent::Metric(metric) if metric.name == "integration.value" && metric.value.to_bits() == 7.0f64.to_bits())
        );
        assert!(matches!(&live[3], StreamEvent::Close { .. }));
        assert!(matches!(&live[4], StreamEvent::StepEnd { step } if step == "command"));
        assert!(
            result
                .diagnostics
                .iter()
                .any(|d| d.code().as_str() == "API0005" && d.message == "integration observation")
        );
    }
}

#[cfg(test)]
mod integration_sink_tests {
    use super::tests::{readonly_fixture, readonly_step};
    use crate::sink::Sink;
    use craft_api::diag::Diagnostic;
    use craft_api::event::{Event, Metric};
    use std::sync::{Arc, Mutex};

    struct Delivery {
        id: usize,
        calls: Arc<Mutex<Vec<(usize, &'static str)>>>,
    }
    impl Sink for Delivery {
        fn events(&mut self, events: &[Event]) -> Result<(), Diagnostic> {
            assert_ne!(events, &[]);
            self.calls.lock().unwrap().push((self.id, "events"));
            if self.id == 0 {
                return Err(Diagnostic::new(craft_format::IO0002, "first events"));
            }
            Ok(())
        }
        fn metrics(&mut self, metrics: &[Metric]) -> Result<(), Diagnostic> {
            assert_eq!(metrics.len(), 1);
            assert_eq!(metrics[0].name, "integration.value");
            assert_eq!(metrics[0].value.to_bits(), 7.0f64.to_bits());
            self.calls.lock().unwrap().push((self.id, "metrics"));
            if self.id == 0 {
                return Err(Diagnostic::new(craft_format::IO0002, "first metrics"));
            }
            Ok(())
        }
        fn finish(&mut self) -> Result<(), Diagnostic> {
            self.calls.lock().unwrap().push((self.id, "finish"));
            Ok(())
        }
    }

    #[test]
    fn serialized_command_delivers_every_sink_and_metrics_before_returning_first_error() {
        let (mut session, options, _dir) = readonly_fixture();
        let calls = Arc::new(Mutex::new(Vec::new()));
        let mut sinks: Vec<Box<dyn Sink>> = (0..2)
            .map(|id| {
                Box::new(Delivery {
                    id,
                    calls: Arc::clone(&calls),
                }) as Box<dyn Sink>
            })
            .collect();
        let key = session.canonical_command_key().unwrap();
        let result = session
            .run_interactive(key, readonly_step("observed"), &options, &mut sinks)
            .unwrap();
        assert_eq!(result.disposition, super::InteractiveDisposition::Accepted);
        let error = result.sink_error.unwrap();
        assert_eq!(error.code(), craft_format::IO0002);
        assert_eq!(error.message, "first events");
        assert_eq!(
            *calls.lock().unwrap(),
            [
                (0, "events"),
                (0, "metrics"),
                (1, "events"),
                (1, "metrics"),
                (0, "finish"),
                (1, "finish"),
            ]
        );
    }
}
