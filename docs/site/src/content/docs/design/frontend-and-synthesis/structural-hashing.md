---
title: Structural hashing
description: How strash merges equal gates, folds, recovers XOR shapes and keeps the roles of the datapath regions on the stored body of the Bit IR, in parallel and with the same result at any thread count.
---

## Decision

`strash` is a pass of the Bit IR. It works on the stored body of each module (the session of `sc_bit::BitBody` in `Counts` mode), in two passes, and writes the module back with one parallel commit. It has no jobs and no splice: the cost follows the body, and the result does not depend on the thread count or on the order of the work.

- **Pass 1: merges and folds.** Gates with the same key (kind, operands in literal order, region tag) are one gate. The trivial folds are those of `create_and` and `create_xor` of mockturtle and `Abc_AigAnd` and `Gia_ManHashXorReal` of ABC [@mockturtle-repo; @abc-repo]. An AND also gets the two-level identities of `Aig_And` of ABC, which are the rules of Brummayer and Biere (contradiction, subsumption, idempotence, substitution) [@brummayer06; @abc-repo]. An XOR is stored over uncomplemented operands, with the parity on its readers.
- **Pass 2: XOR recovery.** A three-AND shape (`!p & !q` over `p = x & y` and `q = !x & !y`) is `x ^ y` (`Aig_ObjIsExorType` of ABC [@abc-repo]). It becomes one XOR gate when the gain is positive: `and2 * (1 + private) - xor2`, where `private` counts the inner ANDs that only the top reads and that have the tag of the top. The prices are `StrashOpts::prices`, one each by default (a gate count). A shape whose inner AND holds a role of a datapath region is not recovered. The readers of what the recovery replaced are hashed again, so a merge or a fold that the recovery makes possible is found, and a shape that a merge makes possible is recovered in a later round.
- **The representative.** For equal gates the first gate in topological order stays: the lowest wave (level of the gate graph) and then the lowest local id. This is the rule of ABC `Abc_NtkStrash` and of the build of mockturtle `cleanup_dangling`, where the first node made in a topological build wins [@abc-repo; @mockturtle-repo]. A test shows it across waves.
- **Regions.** The tag of a datapath region is part of the key, so gates of different regions never merge. A fold reads the operands of an operand only in the region of the gate. A new XOR takes the tag of its top. A made XOR that is decided again stays when its operands are unchanged or have changed evenly to nodes below its own id (a made gate reads lower ids only); otherwise it is made again. Gates of an array read region merge inside their region like any other.
- **Roles.** A role of an arithmetic region is one reference on its holder, kept in the count of references. No delete path of the session frees a node that holds one, and every replacement moves the role to the node that takes over (with the polarity). So no region loses a role in this pass, and `Committed::roles_dropped` is 0.

## Method

**Pass 1.** One levelised sweep. The successor lists of the gate graph are built with atomics, `sc_kernel::levels` gives the level of each gate (a gate without a level is on a loop: `BIT0103`), and the waves are the gates of one level. For each wave, in two phases over units cut by cost (a gate costs one plus one for each operand that is a gate; a wave under `INLINE_WAVE` runs on the calling thread):

1. Each gate is decided on its current operands and folded. A key goes to the striped table of the session as a pending entry (bit 31), and the lowest gate of the wave keeps it; an entry of an earlier wave stays.
2. Each gate is decided again (the state it reads is that of earlier waves, so the answer is the same and no buffer the width of a wave is kept) and reads the holder of its key. A loser is replaced by the holder with its own polarity. A winner whose fold changed its operands (the substitution rule) keeps them in a map that later gates read.

One `BitBody::apply` writes the result: the replacements, the new operands and the flips. It recounts the references, removes the gates that nothing reads in frontiers claimed by the call of `fetch_sub` that takes a count to 0 (mockturtle `take_out_node`, ABC `Abc_AigDeleteNode`), and moves the role references.

**Pass 2.** The reader lists are built once with atomics. Round 0 scans all ids for the tops of shapes (the one O(n) step). Each round decides the candidates on the state of the round before, offers the XOR keys to the table (the lowest id makes the XOR; the other tops, and the tops whose XOR exists, are replaced by it), and then runs steps until nothing is left to replace. A step:

1. takes the table key from the readers of the replaced gates and from the replaced gates;
2. gives each operand of a replaced gate its reference back, and passes the count of a replaced gate (readers, slots and roles) to its replacement;
3. removes what nothing reads any more, in frontiers;
4. decides the readers again (and the readers of those, because the two-level folds read the operands of an operand) and offers their keys: a gate that loses its key or folds is replaced; an AND that holds a key over other operands (the substitution rule) reads them from then on; an XOR whose operands now carry an odd number of complements is replaced by a fresh XOR (no gate is flipped by this pass).

The replacements of one step are the input of the next, so a merge that cascades through its readers takes one step for each level. The pass keeps its own counts by atomic deltas and works on the striped table of the session, the one pass 1 filled (it does not build a table of its own). At the end one `apply` carries the replacements (resolved to their final literals), the rows of the XOR gates whose operands changed, the AND gates that read other operands, the gates made and the gates removed. A gate made that was replaced or removed afterwards keeps its id as a dead slot of the batch (`Batch::dead_made`), so the ids of the other gates stay as the pass numbered them. A replacement that nothing reads after the count has moved to it is removed in the same step. `apply` recounts the references and sweeps; debug builds assert that the counts the pass kept equal the recount of the session.

**Commit.** `BitBody::commit_with` validates the lists by blocks, makes the top and node levels of the columns unique once (O(n / chunk)) and writes every changed chunk in its own task. Rows that died stay dead (no compaction); the gates made that are alive get rows in the order they were made.

## Parallel work and memory

- **Result.** Identical at any thread count. Every claim set is a sorted list, every winner is the lowest id, the ids of the gates made follow the order of their makers, and the tables are reserved by item count.
- **Parallel.** The levels, each wave, the scan of round 0, the decisions, the offers, the removal and the commit are per node, per block of ids or per unit of 256 items (pass 2) or of the cost of a task (pass 1).
- **Serial, and why that is allowed.** The fork and join of each wave or phase (constant). The narrow waves of a flat body (inherently ordered: a wave needs the one before). The sorting and joining of the claim sets, the extension of the arrays by the gates made, the map of readers that replacements add and the map of the roles: all are sized by the edits (the readers of the replaced gates, the gates made, the roles of the module). The cascade of a merge is ordered by its depth.
- **Memory per node of the module, in bytes.** Session: `ops` 8, references 4, table 19 to 39, tags 0 or 4. Pass 1: successor lists 12 and 4 transient, levels 8, waves 8, replacements 4, moved bits 1/8. Pass 2: reader lists 12 and 4 transient, a copy of the references 4 (kept by atomic deltas), replacements 4, dead bits 1/8. Nothing of the size of the module grows in pass 2: the replacements, references and removed flags of the gates made are in arrays of their own, sized by the gates made (edit-sized), so no array of the module is ever copied to make room. Debug builds also build the kept counts (8 for each node) for the check. The peak above the session is about 28 during the build of the levels. Per thread: one unit and its lists, a constant.

## Evidence

The rules are published: the trivial folds and the XOR storage [@mockturtle-repo; @abc-repo], the two-level identities [@brummayer06], the topological first-wins rule [@abc-repo; @mockturtle-repo]. What is ours: the pending-entry scheme that keeps the first gate of a wave in parallel, the pricing of the shape by the private inner ANDs (`recover_xors` of `sc-logic` is the same rule on a network), the rounds of pass 2 and the role references.

Tests, each rule with a fault that fails it:

- `sc-logic` `tests/it/body_strash.rs` (pass 1: every fold, the representative across waves, the roles, a wide net split into tasks at 1, 8 and 16 threads, every XAG of up to four gates on three inputs, random XAGs by an `sc-sat` miter, the parity inputs against `Xag::from_aig`) and `tests/it/body_strash_xor.rs` (pass 2: the shape and its polarity, shared inner ANDs and the price, regions, the rehash and its two-level folds, a shape that a merge makes, nested shapes (each XOR made once), a gate made that is made again over a first row that the pass edits, a replacement that nothing reads, an array read region with its role, the five cases of roles, a second run that changes nothing, the thread count).
- `sc-synth` `tests/passes/strash/` (fourteen cases, each with the fault that its rule has) and `tests/it/strash.rs` (a lowered module is a fixed point and keeps its function, the roles of marked adders and `lost_regions`, equal results at 1, 8 and 16 threads by digest, the numbering of the rows, the check `RewriteRefinement` refusing a stub that merges two different gates).

The two-level identities of `Aig_And` choose by the order of the node numbers of the two operands. This is the rule of ABC and it is kept as published, so with them on the structure of the result depends on the numbering of the rows (the function never does). The test of the numbering therefore runs with them off: merges, trivial folds, recovery and the rehash give the same structure for any topological numbering.

## What would change it

- A measured loss of priced gates against the pass it replaces, on a design where the shapes that pass 2 refuses (a role on an inner AND, a shared inner AND) are common: the price would take the cost of the role into account.
- A flat body whose narrow tail waves dominate the wall time of pass 1: the tail would move to a rebuild in topological order with the table of the session.
- A measured share of the wall time in the serial sorting of the claim sets of pass 2 at the size of the target designs: the sets would be merged in parallel.
