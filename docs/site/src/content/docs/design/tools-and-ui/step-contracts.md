---
title: Step contracts
---

## Decision

Each command declares the design facts it requires, provides and invalidates. The facts come from a fixed vocabulary in `sc-api` (`Fact`). The registry rejects contradictory contracts: a command that provides and invalidates the same fact, a query that provides or invalidates a fact, or a fact listed twice (`APP0013` to `APP0015`).

`prepare` derives the facts from the root of the flow and rejects a flow whose facts do not line up, before any step runs:

- The walk starts with no facts at each root. The facts before a step are the facts after its input step, so an `after` branch sees the facts at its branch point.
- Within a step the order is pre hooks, the command, then post hooks. Each one checks its `requires`, then adds its `provides` and removes its `invalidates`.
- A step that requires a fact that does not hold is `APP0701`. The message names the step and the fact, and the nearest step on its input chain that provides the fact, or says it is provided by a step on another branch.
- A disabled step passes its input through and changes no facts. Its own `requires` are not checked. If a later step needs a fact that the disabled step (or one of its hooks) would provide, the error is `APP0702` and it names the disabled step. It takes precedence over `APP0701`.
- The start facts are always derived from the root, also with `--from`. They are never read from a file.

Checkpoints record the facts that hold. They are part of the step output, not of the checkpoint hash. A resume input must record the derived facts, otherwise the run stops with `APP0704`. If the facts recorded after a step differ from its contract, that is `APP0703`, a bug in the runner or the store.

Commands still check their own preconditions at run time. The contracts find mistakes early; they do not replace the checks.

## Evidence

- Spec section 5: a run can start from or stop at any step, and steps have an enable switch. Without contracts, a disabled or skipped step passes on a design that later steps cannot use, and the flow fails late inside an engine.
- Tests in `sc-app` (`contract.rs`): `chain_ok`, `missing_fact`, `provider_on_other_branch`, `disabled_provider_breaks_later_step`, `disabled_hook_provider`, `disabled_step_requires_not_checked`, `disabled_optional_step_ok`, `after_branch_uses_branch_point_facts`, `start_facts_derived_from_root`, `invalidates_removes_fact`, `hook_provides_fact` and `hooks_run_in_order`.

## Revisit when

- A fact needs a scope (per corner, per region, per block).
- Facts should be derived by checking the design instead of declared.
- Commands need facts outside the vocabulary of `sc-api`.
