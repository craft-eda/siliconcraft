---
title: Masks and spacing of cell shapes
---

## Decision

The compiled library keeps the mask data of the LEF files: the mask count of each layer, the mask of each pin, obstruction and fixed via shape, `FIXEDMASK`, the layer mask shift statements and the mask clauses of the rules it reads [@lefdef60, p. 49; @lefdef58wn, pp. 9 to 11]. The fields are listed on the [LEF page](/formats/lef/#masks) and in the library format of `craft-db`. The floorplan reads the masks of the pins to choose the masks of the [routing tracks](/design/floorplan/routing-tracks/), the [detailed router](/design/routing/detailed-routing/#masks) gives its wires the masks of their tracks, and the [rule checker](/design/routing/rule-checker/#masks) judges a masked layout. Nothing places by the masks and cuts are given none; the warning `DB0041` and the notes `DRC0101` name what a technology holds and is not honoured.

- **A field of the shape.** `Shape::mask` is part of every library shape, not a side list by index, so a shape and its mask cannot come apart when shapes are copied, sorted or filtered.
- **No mask is a value.** A shape without `MASK` is `None`. It is not mask 1: the reference leaves the mask of such a shape open, so a later colouring step must still choose it.
- **One mask without `MASK` on the layer.** A layer without the statement has one mask, so `MASK 1` is legal on it and a higher number is an error (`LB0170`). The library load rejects the same data.
- **`FIXEDMASK`.** A shape without a mask that the macro may not shift is a warning (`LB0171`), not an error: the reference says the shapes should all have a mask [@lefdef60, p. 23]. A layer named by a mask shift statement for the macro is exempt, and so is an obstruction with its own `SPACING`. The library statement covers the macros of its `MACROCLASS` classes, and every macro without the clause.
- **Fixed via cuts.** The cuts of a fixed via all have a mask or none does (`LB0172`) [@lefdef60, p. 88].
- **A rule with a mask clause is not an unconditional rule.** The checker judges it by the masks of the shapes. The router judges it by mask on the layers where its wires have one. It gives cuts none, so it does not check a cut class table with `SAMEMASK`; on a layer without track masks it holds a keep-out rule with `MASK`, `DIFFMASK` or `SAMEMASK` on wires of every mask, which is stricter than the reference, and says so.

`LAYER layerName SPACING minSpacing` and `LAYER layerName DESIGNRULEWIDTH value` in an `OBS` give the spacing that other shapes keep to the obstruction [@lefdef60, p. 49]. The library has no place for an obstruction spacing, so the reader skips the clause and its value with the folded note `LEF0003` (context `OBS LAYER`). The shapes after the clause are kept. On a pin port layer both clauses are an error before LEF 6.0 and are skipped with `LEF0010` in a 6.0 file.

## Evidence

- The mask clauses are part of the 5.8 syntax of layers, macros and vias [@lefdef58wn, pp. 9 to 11].
- A mask is a field of each shape in the encoding, one byte for a shape without a mask.
- Tests: `crates/sc-libbuild/tests/it/masks.rs` builds the synthetic two-mask technology (`crates/sc-io/testdata/lef/synth/two_mask_*.lef`, invented values), asserts every stored mask after a round trip through the file, and each diagnostic; `crafted_masks_rejected` (`craft-db`) asserts that the load rejects each bad value.

## Revisit when

Another tool of the flow reads masks: a mask-aware pin access or a router that gives cuts masks. That tool then takes its names off the list of `DB0041`. An obstruction spacing is stored when the router or the checker honours it.

## Extension points

| Point | Interface |
|---|---|
| Masks of routed wires and vias | `Seg::mask` and `Via::mask`, read from the DEF and checked against `Layer::mask_count` ([Route segments](/design/platform/route-segments/)) |
| Masks of tracks | `TrackPattern::mask_of` of [Routing tracks](/design/floorplan/routing-tracks/), with the same mask numbers against `Layer::mask_count` |
| Same-mask checks and colouring | `Shape::mask` with `None` as the value to choose; `fixed_mask` and `mask_shift` say what may move. The checks are `Tech::new` of [Rule checker](/design/routing/rule-checker/#masks), with `SpacingPair::mask` |
