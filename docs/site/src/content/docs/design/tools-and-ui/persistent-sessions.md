---
title: Persistent checked sessions
description: Trusted live execution, bounded accepted replay and owned recovery provenance.
---

`Session::run_interactive` runs an assembled step against the accepted live database. It shares command preparation, the run pool, environment, hooks, guarded registry calls, diagnostic projection, severity policy and checkpoint save with the ordinary flow runner. Ordinary flows still acquire their input, call `start_step` and reload after failure. Persistent execution keeps the journal and uses the explicit [command checkpoint](/design/platform/command-recovery/) boundary.

The optional local observation owner has one boxed mutable relay. It moves from Session into the root environment and back before final policy and caller-boundary handling. Queries never borrow the active engine or cancellation mutex. They sample the actual root Job's work counters; children keep independent counters and total zero means unknown. An attempt starts at the public execution boundary, including early admission/preparation failures. Final current state uses the actual accepted/restored key, readiness and publication state. A sink failure after acceptance adds a boundary receipt while command disposition, key and caller error priority remain unchanged.

Ordinary execution carries an invocation-local completed-step fact to `run_prepared`. Earlier nonterminal steps finalize once before the next attempt; the final/error step emits its late sink receipt before its one final progress/state pair after `finish_all`. A global failure before any `run_step` changes neither a prior retained summary nor its watermark or receipts. The local fact comes from actual execution rather than attempt-ID changes, so an exhausted stream with `attempt:null` still publishes the new run's fixed final state. Existing command and sink error priority is preserved.

The unique relay owns the supplied registry Arc while the Session producer exists. Reader-shared state and copied pages retain only truly static `CodeInfo.summary` and `CommandMeta.id` strings, so readers cannot prolong the dynamic registry baseline after producer drop. A weak-owner test drops the producer with both a reader and copied safe page retained, checks registry release, and serializes the static code/summary/label afterward.

The producer-private fixed state has no query accessor and no second emitting handle. Session uses it only while the unique relay is outside Env. All accesses try the mutex and recover acquired poison; readers never contend for this mutex. Summary publication sets SeqCst write intent before its at-most-once two-cell scan, writes a complete summary/watermark, Release-publishes its cell index while locked, unlocks, then clears intent. RAII clears intent on unwinding. One capture guard admits at most one reader, which checks intent, selects only the authoritative cell, copies fixed state and samples Job progress, then rechecks intent and index while still holding that cell. It returns the validated cut or Busy, without fallback, retry or a query-owned Job clone. This closes both reader handoff and delayed-selection races [@rust-mutex] [@rust-arc].

Retained lane capacity is `min(transient_entries, (transient_bytes-fixed_backing)/slot_layout)` with checked arithmetic and at least one slot required. The fixed certificate includes the relay Box, shared Arc layout, all mutex backing and four complete root Job allocation bounds for summary/root replacement overlap. `Job::retained_bytes` owns the private Inner and cancellation Arc layout calculation. Clone operations add no allocation; shared cancellation can be conservatively charged more than once. All lane backing remains charged until the last actual shared owner drops [@rust-arc-layout] [@rust-box-layout] [@rust-mutex-pthread-layout] [@rust-oncebox-layout]. Producer offers allocate no text or event tree. Query copies, raw frames and parser scratch have separate ordinary view/client/output owners; this is requested backing, not process RSS.

On the pinned Darwin layout, fixed backing is 1,512 bytes, each slot is 256 bytes and one complete root Job retains 80 bytes. With the existing 1,024-entry/1,048,576-byte limits the derived lane capacity is 1,024 and retained credit is 263,656 bytes. The root-replacement witness measures 263,464 peak requested bytes and zero final live bytes; it creates and destroys every measured owner inside its window. A warmed offer loop has zero requested allocation. A raw page's fixed immutable owner is 120 bytes in addition to original frame capacity. The strict validator retains no record tree, including pages with many small real/gap records. These layout-dependent numbers change only with the source/target certificate and are checked at the exact fixed-minus-one and fixed-plus-one-slot boundaries.

Deterministic checks use seed 20261025 and the same registered command at one and four threads, with observations off, attached, full and stopped. Outputs, checkpoints, event/metric files, hashes, history and complete terminal diagnostics remain byte-identical. Replay bytes are identical across observer modes at each fixed thread count. Across thread counts the decoded replay changes only the explicitly requested `run.threads` setting; replay retains that request for reconstruction.

## Admission and acceptance

The local command service imports a verified copied checkpoint through the same reader and build/worker checks as resume. It reads Db, facts and hash from that reader and saves a fresh owned `session_input.initial` before recording exact provenance. The source file is unchanged. Checkpoint service Query commands use `DesignReadOnly` at the shared execution boundary. A source, generation, epoch, allocator or name change emits `APP1115` before save and enters ordinary command recovery. Query exports may write their explicit destinations. Ordinary ReadWrite execution retains its existing behavior.

Interactive results explicitly distinguish restore not needed, restored and failed. Readiness distinguishes ready, recovery baseline pending, invalid current, unavailable and ended. It reads actual accepted origin and pending cleanup, so a successful baseline followed by preparation refusal is ready. Publication closure or loss of a key never substitutes for restore outcome.

The Session owns accepted facts, an input hash and an optional exact store origin. A new empty Session has known empty facts and the ordinary empty root hash. Successful ordinary loads and saves update this seed. Failed ordinary recovery invalidates it. Callers cannot supply a fact set or turn an arbitrary database into a trusted input.

Enabling persistent history requires a store that explicitly supports recovery baselines. The caller selects positive accepted-command and record-byte limits. The shared normal command limit is 200, matching the terminal shell. The record limit comes from resolved JSON policy at the calling boundary. `SessionHistoryPolicy::startup_note` supplies both selected numbers as `APP1107`. Enabling history again preserves the same policy, records, capacity and logical revision. Only first enable in a new Session lifetime initializes that revision to zero. Source changes and ordinary recovery/input acquisition never reset it.

`Session::replace_store` installs a store during fresh ordinary construction. Once persistent history is enabled or recovery owns state, replacement refuses with `APP1112` before dropping the original store or changing its origin. The same Session, temporary files, baseline owners, history and capacity remain usable after refusal.

`CommandStateKey` pairs the complete canonical `ViewKey` with a logical revision. Every accepted persistent command, including a transparent query or source barrier, and every accepted action advances that revision once. Admission reserves its checked successor before baseline, scratch, checkpoint or command effects (`APP1121`). Failed attempts retain the revision. `record_saved_seed` records provenance without advancing it. Ordinary `run_flow` steps do not create accepted interactive records.

Undo and redo require exact command state authority. A different complete view refuses as `StaleView`; an equal view with a different logical revision refuses as `StaleCommandState`, projected as `APP1123` and local typed error `-32009`. Ordinary `run_interactive` retains its expected `ViewKey` contract and trusted-fact preparation. Rust results and required nullable JSON 1.7 status/terminal fields expose the current command state or no authority. The local writer routes undo and redo through the same serialized slot and prepaid terminal as registry commands. Live capability flags advertise method support, including empty history and Busy; read-only and ended owners advertise false.

An attached Session publisher supplies expected-key authority. The actual canonical key reads the current database generation and epoch and the Session design identity without cloning a snapshot. Publication admission and execution eligibility are separate: a refused publication does not erase this key.

```mermaid
flowchart TD
  request["Expected key and assembled step"] --> gates["Eligibility, exact key and record capacity"]
  gates --> typed["Typed main and hook parameters"]
  typed --> record["Normalize declared paths and reserve canonical replay backing"]
  record --> baseline["Finish pending recovery provenance"]
  baseline --> prepare["Prepare with trusted facts and actual input hash"]
  prepare --> capture["Capture accepted command checkpoint"]
  capture --> execute["Shared hooks, command and severity policy"]
  execute --> save["Save or exact-origin alias"]
  save --> accept["Accept checkpoint and retain replay record"]
  accept --> publish["Publish Accepted"]
  execute --> reject["Restore accepted data and full journal"]
  save --> reject
  reject --> seed["Invalidate exact origin and derive actual-state seed"]
  seed --> restored["Publish Restored or revoke execution authority"]
```

Stale requests, invalid typed parameters and full record capacity refuse before scratch access, checkpoint capture, baseline writes or command effects. Normalization can expand a relative file path, so admission checks the complete normalized representation. Typed validation uses the same serde decoder as execution and preserves `API0001` detail. Preparation uses the accepted facts and input hash in the existing contracts and StepKey calculation. It hashes only the new step's declared files, rather than re-preparing earlier accepted commands.

Only successful command execution, policy and save or alias accept the checkpoint and record. An alias requires the exact current stored origin and unchanged live database marker. Sink and publisher failures after save do not reject an accepted command. Rejection restores the earlier facts and complete journal, keeps the original diagnostic first and retains no failed record. Failed database recovery keeps its restore owner, invalidates latest publication and prevents further execution.

## Actual-state recovery provenance

Same-source recovery keeps names and high-water reservations used by rejected work. Therefore its old recipe hash no longer certifies the current allocator state. Every recovered command invalidates exact store origin and derives `checkpoint::state_seed` from the actual restored database and facts.

The seed and checkpoint writer share sorted section enumeration, aligned offsets, chunk-length checks and chunk digests. The seed encodes the existing Manifest with a zero recipe hash and empty tool version. BLAKE3 derive-key context `siliconcraft checkpoint state seed v1` hashes the little-endian schema version followed by those canonical Manifest bytes. The seed includes full names, high-water marks, facts and serialized sections. It excludes source identity, generation, epoch and journal, as the checkpoint format does. It introduces no second file format or dependency.

Before another command executes, the Session saves a real baseline under a checked `session_recovery.rN` path. Command paths cannot use that namespace. Saving does not reload the database, clear the journal or advance its epoch. A failed save retries the same path and hash after the next matching-key, typed-valid, capacity-admitted request. Encoding or save failure leaves restored data, history and canonical key inspectable.

Recovery has fixed current, cleanup and action-candidate slots. An action admits its exact candidate path and overlapping accepted-seed backing under the explicit record-byte policy before checkpoint capture or file access. The current baseline and one candidate coexist until save acceptance. Success installs the candidate and moves a superseded unreferenced current baseline to cleanup. Failure retains a candidate only when the store reports an exact Pending or Ready owner. Both cleanup owners drain before another identity is allocated. The creators therefore retain at most two unreferenced owners across the three fixed slots. Input reset is infallible and performs no file I/O: it retires a current owner into vacant cleanup, or into vacant candidate when cleanup is occupied. With no current owner, repeated reset preserves both retired owners. Slot vacancy is checked before taking an owner. Ordinary acquire and restore retain their existing install and publication ordering. Accepted records pin their origin baselines; referenced files remain unchanged.

`StepStore::owns_recovery_baseline` is a pure path/hash owner query, false for an unsupported store. A supporting store implements it for both Pending and Ready ownership. `CheckpointStore` looks only in its recovery owner map. File existence or matching bytes never grant ownership. A failed pre-publication owner has no destination file to remove, so cleanup preserves foreign bytes placed there later.

Dropping a Session, writer or store releases memory and handles under the existing close behavior. Persistent accepted checkpoints, aliases, referenced recovery baselines and the current accepted action baseline remain on disk. Only superseded unreferenced baselines or verified owned failed candidates enter ordinary cleanup. Temporary scratch retains its existing temporary-directory lifetime.

`CheckpointStore` has recovery-specific Pending and Ready owners bound to exact path and hash. Ordinary checkpoint or alias ownership does not authorize recovery overwrite or removal. Existing unowned files, including matching bytes and hashes, remain foreign. First publication uses the existing tempfile no-clobber primitive. A directory-sync failure after publication returns the created file owner; retry completes durability without rewriting the file. A pre-publication failure owns no destination. Cleanup removes only a retained matching recovery owner in the validated run directory. Failed cleanup retains that owner; successful cleanup removes it without a permanent tombstone.

## Replay and undo evidence

History owns one pre-reserved metadata vector, canonical encoded replay envelope byte boxes and exact path boxes. It retains no decoded Step, execution settings, Identity or JSON value tree. Each envelope contains the normalized Step and the original ordered typed `set` list, including duplicates, plus hermetic/Python policy flags, constructor build text/known and complete actual tool/architecture/ISA/worker-pin identity. Override ordering and precedence stay intact; run-scoped `run.threads` is not rewritten into Step knobs. Typed values retain their variants, including integral floats; non-finite floats refuse encoding and signed zero is normalized.

Interactive admission requires the requested build text/known and worker identity to match the actual Session constructor and workers before baseline, scratch or command effects (`APP1113`, `APP1114`). Build, architecture, ISA and worker pins are replay prerequisites. A replay caller supplies matching verified binaries and configuration externally; identity metadata does not reconstruct executables. Host worker executable and manifest paths are absent from the envelope. `encoded_replay` exposes the complete retained representation for explicitly admitted caller decoding.

Per-record admission includes the complete envelope bytes and both origin path backings. Fixed record metadata and actual vector capacity are counted separately. `interactive_retained_bytes` also includes the actual optional history/seed field slots, current accepted seed path, fixed recovery state and constructor BuildId metadata plus its actual text capacity. Temporary parameter decoding, normalization, replay-envelope construction, state encoding and command checkpoint journal copies are ordinary engine execution storage. Existing checkpoint store maps and file handles remain store storage, separate from this replay ownership count. This is not a GUI view-budget certificate or an allocation-failure recovery promise.

Each record keeps sequence and parent, current replay disposition, before and after facts, hashes and origins, fixed Session design namespaces, generations and undo evidence. It retains no source Weak handle. Records survive source replacement and count toward the same explicit command limit. Queries consume records without creating journal groups. Zero-group fact transitions remain recorded.

`NoGroups` records a command with no newly issued epoch. A `DenseEpochSpan` requires the same exact source and generation and every applied `Group.epoch` in the issued interval, in order. Matching counts alone do not certify a span. Missing or trimmed epochs and internal undo or redo make a fixed barrier. Source or generation replacement makes a source barrier. An action consumer must revalidate a dense span after later pruning. `Session::undo_interactive` and `redo_interactive` consume this evidence through the Rust API and the local serialized writer. The local service executes checked registry commands and actions through the Session boundary. The native live viewer has a command console and scoped canonical handover; frontend action controls and execution replay export are unavailable.

## Whole-command actions

Each accepted record has one fixed class. A transparent query must be registered as a query across all participants, keep the database marker and facts unchanged, and issue no groups. An undoable mutation has at least one Mutation participant, every Mutation participant declares undoable support, has no Python hook, and has `NoGroups` or dense evidence. Query participants need no undo declaration. Non-undoable mutations and Python hooks are barriers (`APP1118`); source/incomplete evidence is a barrier (`APP1119`); a nominal query that changes actual state is a barrier (`APP1120`). Registry validation independently refuses a Query contract that provides or invalidates facts (`APP0014`). `timing.write_spef` remains a non-undoable Mutation that provides parasitics.

Undo skips only transparent queries and selects the nearest mutation. All original groups move newest first; redo moves them oldest first. A `NoGroups` mutation is a real undo slot: facts and logical branch change without a fake transaction or epoch. Empty directions have distinct `APP1116` and `APP1117` diagnostics. Source barriers cannot be crossed.

Records remain a bounded audit in creation order, with immutable active-parent links. Undo marks the mutation and its later query tail Undone and links that original segment into the fixed redo chain. A query after undo preserves redo. Redo abandons intervening transparent queries and restores the original segment. Applied records are exactly the active parent chain; borrowed active iteration filters that disposition in creation order in one scan. Preflight checks that invariant with a bounded parent walk and count, without another ancestry cache. A successful non-transparent command abandons the entire redo chain. `Db::discard_redo` also truncates unapplied groups and aligned nested certificates when that command commits no group. Failed commands preserve both redo owners.

Before moving any group, actions check full authority, active parent shape, accepted facts, adjacent original commit identities and every original epoch in the complete target suffix or prefix. Matching counts alone are insufficient. Pruned target groups refuse before the first move; unrelated older pruning does not block a zero-group target when its frontier still matches. The issued epoch counter must represent all moves plus one recovery epoch (`APP1122`), including rollback headroom for a zero-group action.

One existing command checkpoint owns recovery. The kernel guard covers moves, canonical state encoding and candidate save. The action derives a new actual-state seed with target facts, saves it through the recovery owner, then installs branch dispositions, links, accepted seed and revision and publishes through `SessionViews::publish`. Original execution hashes remain unchanged evidence. Save or panic rejection restores the full journal and facts before returning; failed recovery retains its checkpoint and revokes authority. Recovery can publish a new geometry key without advancing logical revision.

Geometry actions publish the actual undo/redo dirty sets and epochs. Fact-only actions keep the geometry key and change logical authority. Publication refusal remains accepted and retryable; existing exact leases remain frozen. Actions rerun no command, file output or timing analysis. Accepted facts govern the next prepared command; current timing commands build a fresh Timer. There is no retained timing cache to restore.

Execution export is unavailable. Removing allocation commands from a root recipe cannot reproduce monotonic IDs, and plain Flow does not encode every ordered per-command setting. The retained encoded envelopes and audit records preserve their original bytes and active dispositions; they are not an execution-export certificate.

## Evidence and choice

The implementation reuses maintained workspace dependencies `serde`, `serde_json`, `blake3` and `tempfile`, plus ordinary standard library vectors and exact boxed backing. A separate schema engine, journal container, checkpoint format or storage framework would duplicate existing decoding, layout and ownership boundaries. Vector ownership uses the pinned standard library layout [@rust-vec-layout]. Reconsider this choice if measured retained replay or temporary checkpoint cost dominates a command, or an existing maintained crate can preserve the same exact admission and recovery guarantees with less code.

On Rust 1.99.0 (`b940084d7`) and `x86_64-unknown-linux-gnu`, `retained_history_owns_only_canonical_bytes_and_exact_path_backing` uses cap=2, `t.grow n=1` at `a`, then query `q`. Actual layout and backing measurements are:

| Owner | Bytes |
| --- | ---: |
| One inline accepted record | 304 |
| Inline SessionHistory | 128 |
| Reserved record vector backing, capacity 2 | 608 |
| Empty enabled history, seed, recovery and constructor build ownership | 1,074 |
| Two canonical envelopes and their three exact origin path backings | 611 |
| Current accepted seed path backing | 1 |
| Total replay ownership after both commands | 1,686 |

The persistent action witness uses cap=32, one two-group mutation and query `q`, then 20 undo/redo cycles without new commands. It retains two unchanged encoded records throughout. Reported replay ownership changes from 10,805 to 10,824 bytes, exactly the 19 additional bytes of the current 20-byte baseline path. At most two unreferenced baseline files remain in the current/cleanup overlap. Persistent checkpoints, alias and baseline bytes survive Session/store close; the store owner is released.

These are actual requested backing and inline layout counts, excluding database storage, store maps/handles, results, temporary encoding and command checkpoint copies, allocator rounding, fragmentation and RSS. Existing standard vectors, boxes, journal and checkpoint owners supply the representation; no new dependency, storage format or history bank is added. Reconsider it if these bounded owners or temporary checkpoint costs no longer fit measured workloads.

Real Session witnesses compare ordinary and persistent hook output, events, metrics, work and hashes; reconstruct complete replay with ordered overrides and matching input; retain prior records/settings through source replacement; reject identity mismatches and stale exports before effects; preserve redo through policy, panic and save failures; distinguish reservation-dependent seeds and next StepKeys; and keep acceptance after publication or sink refusal. Storage witnesses cover matching foreign targets, partial publication, retry, failed cleanup, immutable referenced baselines and refused replacement that preserves the original store. A middle commit epoch mutation with unchanged group count makes a barrier.
