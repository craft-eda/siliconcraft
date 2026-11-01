---
title: Accepted command recovery
description: Explicit database recovery with the complete accepted undo and redo journal.
---

`Db::begin_command_checkpoint` captures accepted database state before a serialized command runs. It changes only the diagnostic epoch base at entry. The existing journal, redo tail and change log remain available during execution. The caller holds at most one active checkpoint per command, projects failure diagnostics before recovery, and completes the token explicitly after command, policy and save acceptance.

`CommandCheckpoint` is opaque, non-cloneable and marked `must_use`. `accept` discards its saved owners without changing the resulting database. Dropping it releases those owners without recovery. `restore` restores accepted data and the complete journal, including groups that rejected commits truncated or pruned. It does not add an undo group. A successful restore resolves the token; a second restore returns `AlreadyResolved`.

Whole-command Rust Session actions use this same checkpoint owner once around all journal moves and candidate baseline save. Preflight checks the complete original span and reserves every move epoch plus one recovery epoch before effects. A successful zero-group action changes facts and logical authority without publishing a database epoch. Action failure uses the same restore path and retains the checkpoint if recovery refuses. The Session installs its new actual-state seed and logical branch only after the recovery-owned candidate save succeeds.

`Db::discard_redo` removes only unapplied groups and their aligned nested certificates. It preserves the applied prefix, data, source, high-water marks, issued/published epochs and change log. Session uses it for accepted non-transparent rebranching that commits no transaction.

## Source and allocator identity

Recovery selects one of two cases using the exact equality-only `DbSourceIdentity` and the saved design generation:

| Current database | Recovery | Names, IDs and epochs |
|---|---|---|
| Same source and generation | Restore in place and return `SameSource` | Keep live names, name accounting, all high-water marks and issued epochs, including rejected committed and dropped transactions. |
| Replaced source or changed generation | Construct and install a fresh database and return `NewSource` | Rebuild accepted names in original `NameId` order and restore accepted high-water marks. Rejected reservations belong to the abandoned identity. |

Compaction resets high-water marks and changes the generation. Rejected compaction therefore restores accepted old-generation IDs under a fresh identity. Accepted compaction and replacement keep their ordinary behavior.

Both cases publish recovery at the next checked epoch. In-place recovery advances the live issued counter; fresh-source recovery advances the saved accepted counter. Epoch numbers can repeat across sources. Overflow returns `EpochExhausted` before changing either the saved state or current database. Earlier source handles observe in-place recovery. They do not become readers of a fresh replacement. Already leased snapshots stay immutable.

Each recovery restarts the change log. `changes_since` returns `None` for older epochs and empty `Dirty` for the recovery epoch. Later commits, undo and redo publish increasing epochs and normal dirty sets. Recovery restores the saved diagnostic epoch base, undo limit and change-log length.

## Saved owners and accounting

The token retains the accepted snapshot, all journal groups and their applied boundary, aligned before/after nested certificates, the current nested certificate and its work allowance, names and their bound, high-water marks, issued epoch, diagnostic base and history/log limits. It does not save old change-log entries. In-place recovery attaches the current full name column and recomputes the snapshot bound through the ordinary cached accounting path. Fresh-source recovery uses accepted names and their accounting. Unavailable extension accounting stays unavailable through recovery and later undo or redo.

Capture uses the existing copy-on-write Design/column handles and owned `Vec`, `String` and certificate maps. It adds no dependency or general transaction mechanism: these owners already implement database history and view accounting. Shared `Arc` storage follows the pinned standard library layout [@rust-arc-layout]. Full journal cloning costs memory proportional to groups, operation payloads, labels and certificate maps. It retains every historical design version. Rebuilding a replacement interner allocates storage proportional to accepted names. These are ordinary engine allocations outside view-budget admission, without a strict checkpoint budget or physical allocation-failure recovery guarantee.

On the pinned compiler and `aarch64-apple-darwin`, `command_checkpoint_cost::measure_checkpoint_owned_cost` measures one module/name operation per group, configured accounting and no redo. Requested-byte probes give:

| Groups, operations, names | Additional owned capture bytes | Capture requested bytes | Fresh recovery requested bytes |
|---|---|---|---|
| 0 | 0 | 0 | 13,048 |
| 1 | 6,879 | 6,879 | 13,244 |
| 32 | 220,150 | 220,150 | 18,092 |

The token itself occupies 328 inline bytes on this target, separate from the table's allocated backing. Every probe is valid, acceptance returns to its pre-capture owned byte count, and all owners are released inside the measurement window. These fixture measurements exclude other stack storage, allocator rounding, fragmentation and RSS. Operation payloads, nested maps and retained design versions change the cost; these numbers set no engine history default or GUI limit.

## Evidence and boundary

The database witnesses restore exact group labels, original commit epochs, operations, before/after values, applied boundary and actual redo after rejected multi-commit work destroys redo and prunes old groups. Other witnesses cover dropped-transaction reservations, source replacement at equal generation/epoch, rejected compaction, checked epoch refusal, conservative invalidation and constraints/library/immutable-extension accounting through undo/redo. The application witness uses the existing kernel guard to check the exact panic diagnostic after commits, then exercises the same recovery for modeled policy and save rejection.

Ordinary flow `start_step` clears history and uses checkpoint reload on failure. This database capability does not dispatch Session commands, restore filesystem effects, own facts or publish GUI keys. Reconsider the saved-owner representation if measurements show journal copying dominates command execution or an existing maintained container API can reduce owned copying while preserving these identity and recovery guarantees.
