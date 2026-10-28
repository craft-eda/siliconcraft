# sc-render

## Purpose

Layer 6 fixture canvas for the native workstation scaffold. Geometry is illustrative and immutable. It is not derived from a design checkpoint.

## Invariants

- Object IDs are assigned in creation order and do not change between runs.
- Picking follows visible painting order. Hidden layers cannot be picked.
- Viewport pan and zoom keep world and screen coordinates consistent.
- Painting uses egui's painter and only objects inside the canvas clip rectangle.
