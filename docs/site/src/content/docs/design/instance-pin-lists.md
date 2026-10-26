---
title: Instance pin lists
---

## Decision

Each instance keeps a backward-linked list of the pins added to it. `InstTable.last_pin` holds the newest pin of the instance and `PinTable.prev_in_inst` holds the pin added to the same instance before it, both `u32::MAX` for none. `Design::pins_of` walks the list and returns the live pins in ascending ID order. `Txn::delete_inst` kills exactly the pins on that list, so its cost depends on the pins of the instance and not on the size of the pin table.

The two columns are derived. They are not checkpoint sections and `content_eq` ignores them. `Txn::add_pin` extends the list. Checkpoint load and compaction rebuild both columns from `pins.inst` in pin-ID order, linking live pins only: a dead pin carries instance 0 as padding and does not enter the list of instance 0.

## Evidence

Our own bench, `crates/sc-db/benches/delete_inst.rs` (divan, 20 samples): delete 10k instances with 4 pins each in one transaction.

- 1M pins: median 2.44 ms.
- 4M pins: median 4.12 ms.
- Cost: 4 bytes per pin and 4 bytes per instance.

A full scan of the pin table per deleted instance would cost 10k times the table size.

## Revisit when

Copy-on-write of table chunks dominates delete time, since the time still grows 1.7x for 4x the pins.
