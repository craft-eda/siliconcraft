---
title: Verilog netlists
---

## Decision

The Verilog reader, loader and writer handle structural gate-level netlists. These rules are fixed:

- **Exact widths.** A connection or an `assign` whose two sides differ in width is an error (`VLG0104`). The padding and truncation of the language standard ([@ieee1800-2023, clause 10.7]) are not applied. Library cell pins are one bit wide.
- **Join name.** An `assign` of a net to a net joins the two before any row exists. The joined net keeps the name of the first port that is in the class, or else the name of the left side. A note (`VLG0113`) counts the bits that lost their name.
- **Stub modules.** A module whose name is a library cell and that has only port and direction declarations is a stub. The loader drops it and uses the library cell, with a note (`VLG0116`). A module with that name and any instance, assign or wire is an error (`VLG0117`).
- **Size limit.** `MAX_NET_BITS = 1 << 26` (67,108,864). A load that would make more net bits, port rows, pin rows and assign bits than that fails with `VLG0006` before it makes the rows.
- **Net declaration assignment.** `wire w = b;` is supported and means the same as `wire w; assign w = b;` ([@ieee1800-2023, clause 10.3.1]). It follows the same width and join rules.
- **Uniquify.** `design.uniquify` visits instances in ascending ID order. The lowest instance of a shared module keeps the original; each later instance gets a copy named `<name>_<k>`, with the smallest `k >= 1` that no live module and no library cell uses.

## Evidence

- IEEE 1800-2023 cl. 10.7 (pp. 258 and 259) pads an assignment whose right side is narrower than the left side and truncates one whose right side is wider. The loader does neither, because a netlist from a synthesis tool has equal widths on both sides, and a mismatch there is almost always a lost bit. An error shows the mistake; silent padding hides it.
- IEEE 1800-2023 cl. 10.3.1 (p248) defines a net declaration assignment as a continuous assignment placed on the net in the statement that declares it. The loader therefore treats `wire w = b;` as `wire w; assign w = b;`.
- The join name is our choice. Taking a port first keeps the interface names of a module stable. Taking the left side next is deterministic and needs no other context.
- A stub module is the usual way a netlist declares a library cell for tools that do not read the library. Using the cell of the loaded library keeps one master per name.
- `MAX_NET_BITS` is a bound chosen from the size of the row tables, not a measurement. It is far above the netlists in the test suite and keeps one load within the memory of a development machine.
- Uniquify takes IDs in ascending order so the result depends on the design alone. Skipping the names of library cells keeps a copy from being read as a library cell when the design is written and read again.

## Revisit when

A flow needs the padding of the standard for a netlist it cannot change. A netlist from a real flow has more than `MAX_NET_BITS` bits and loads fine with a higher limit. A published naming rule for joined nets exists. A flow needs the copy of a shared module to keep a name other than `<name>_<k>`.
