---
title: Accepted command recovery
description: Explicit database recovery with the complete accepted undo and redo journal.
---

`Db::begin_command_checkpoint` captures accepted database state before a serialized command runs. It changes only the diagnostic epoch base at entry. The existing journal, redo tail and change log remain available during execution. The caller holds at most one active checkpoint per command, projects failure diagnostics before recovery, and completes the token explicitly after command, policy and save acceptance.

`CommandCheckpoint` is opaque, non-cloneable and marked `must_use`. `accept` discards its saved owners without changing the resulting database. Dropping it releases those owners without recovery. `restore` restores accepted data and the complete journal, including groups that rejected commits truncated or pruned. It does not add an undo group. A successful restore resolves the token; a second restore returns `AlreadyResolved`.

Whole-command Rust Session actions use this same checkpoint owner once around all journal moves and candidate baseline save. Preflight checks the complete original span and reserves every move epoch plus one recovery epoch before effects. A successful zero-group action changes facts and logical authority without publishing a database epoch. Action failure uses the same restore path and retains the checkpoint if recovery refuses. The Session installs its new actual-state seed and logical branch only after the recovery-owned candidate save succeeds.

`Db::discard_redo` removes only unapplied groups. It preserves the applied prefix, data, source, high-water marks, issued/published epochs and change log. Session uses it for accepted non-transparent rebranching that commits no transaction.

## Source and allocator identity

Recovery selects one of two cases using the exact equality-only `DbSourceIdentity` and the saved design generation:

| Current database | Recovery | Names, IDs and epochs |
|---|---|---|
| Same source and generation | Restore in place and return `SameSource` | Keep live names, all high-water marks and issued epochs, including rejected committed and dropped transactions. |
| Replaced source or changed generation | Construct and install a fresh database and return `NewSource` | Rebuild accepted names in original `NameId` order and restore accepted high-water marks. Rejected reservations belong to the abandoned identity. |

Compaction resets high-water marks and changes the generation. Rejected compaction therefore restores accepted old-generation IDs under a fresh identity. Accepted compaction and replacement keep their ordinary behavior.

Both cases publish recovery at the next checked epoch. In-place recovery advances the live issued counter; fresh-source recovery advances the saved accepted counter. Epoch numbers can repeat across sources. Overflow returns `EpochExhausted` before changing either the saved state or current database. Earlier source handles observe in-place recovery. They do not become readers of a fresh replacement. Snapshots held elsewhere stay immutable.

Each recovery restarts the change log. `changes_since` returns `None` for older epochs and empty `Dirty` for the recovery epoch. Later commits, undo and redo publish increasing epochs and normal dirty sets. Recovery restores the saved diagnostic epoch base, undo limit and change-log length.

## Saved owners

The token retains the accepted snapshot, all journal groups and their applied boundary, names, high-water marks, issued epoch, diagnostic base and history/log limits. It does not save old change-log entries. In-place recovery attaches the current full name column. Fresh-source recovery uses the accepted names.

Capture uses the existing copy-on-write Design/column handles and owned `Vec` and `String` values. It adds no dependency or general transaction mechanism: these owners already implement database history. Full journal cloning costs memory proportional to groups, operation payloads and labels. It retains every historical design version. Rebuilding a replacement interner allocates storage proportional to accepted names. These are ordinary engine allocations, without a strict checkpoint budget or physical allocation-failure recovery guarantee.

On the pinned compiler and `x86_64-unknown-linux-gnu`, `command_checkpoint_cost::measure_checkpoint_owned_cost` measures one module/name operation per group and no redo (run on a loaded 28-core host, 2026-11-09; requested bytes do not depend on load). Requested-byte probes give:

| Groups, operations, names | Additional owned capture bytes | Capture requested bytes | Fresh recovery requested bytes |
|---|---|---|---|
| 0 | 0 | 0 | 9,824 |
| 1 | 3,687 | 3,687 | 9,860 |
| 32 | 117,984 | 117,984 | 10,160 |

The token itself occupies 176 inline bytes on this target. Every probe is valid, acceptance returns to its pre-capture owned byte count, and all owners are released inside the measurement window. These fixture measurements exclude other stack storage, allocator rounding, fragmentation and RSS. Operation payloads and retained design versions change the cost; these numbers set no engine history default or GUI limit.

## Evidence and boundary

The database witnesses restore exact group labels, original commit epochs, operations, before/after values, applied boundary and actual redo after rejected multi-commit work destroys redo and prunes old groups. Other witnesses cover dropped-transaction reservations, source replacement at equal generation/epoch, rejected compaction, checked epoch refusal and conservative invalidation. The application witness uses the existing kernel guard to check the exact panic diagnostic after commits, then exercises the same recovery for modeled policy and save rejection.

Ordinary flow `start_step` clears history and uses checkpoint reload on failure. This database capability does not dispatch Session commands, restore filesystem effects, own facts. Reconsider the saved-owner representation if measurements show journal copying dominates command execution or an existing maintained container API can reduce owned copying while preserving these identity and recovery guarantees.
