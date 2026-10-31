---
title: RTL mapping of arrays
description: How the equivalence check maps unpacked arrays, array ports, register arrays, constant tables and instance arrays on the gold side, and what a write costs.
---

`map::array` and the expression, statement and hierarchy rules map fixed-size unpacked arrays of packed elements, in one or more dimensions, and instance arrays. The rules follow IEEE 1800-2023 clauses 7.4, 7.6, 11.5.1 and 23.3.2 [@ieee1800-2023].

## Rules

- An unpacked array has one signal of `elements * element width` bits, laid out as the packed array of the same dimensions: the first declared element holds the most significant bits. This is the order of an array assignment, which copies the leftmost element of the source to the leftmost element of the target whatever the declared indices [@ieee1800-2023, clause 7.6]. Reads, slices, whole-array assignment and `foreach` then follow the rules of packed arrays.
- A read with a constant index is a slice of the element. An index that is x or outside the array reads x, and a two-state element reads 0 [@ieee1800-2023, clause 11.5.1, p. 295]. A computed index is a dynamic slice. A slice such as `a[1:2]` or `a[i+:2]` and a whole array are ranges of elements.
- A write follows the write rule of the combinational blocks: the index is read at its place in the block, an index outside the array writes nothing, an index that may be x merges the elements it can name, and a possibly-x index into a two-state array is `EQV0151`.
- The name of an array signal is one item with a range for each dimension (`mem[0:3][7:0]`), so the name of a bit is the name of the element and the bit (`mem[3][5]`). A port and a register are named for each element, with the indices as declared: `mem[3][7:0]`, `m[1][2][7:0]`.
- A port of an unpacked array is one port for each element, paired by the miter on the key `mem[3]` and the width. An input element port is a signal of its own and the signal of the array is their concatenation; an output element port is a slice of the signal of the array. An instance connects the element ports from slices of the connected array. An array port with a direction other than input and output is `EQV0133`.
- An array of registers is one register for each element that a block writes, named by its indices. An asynchronous reset written as a `foreach` over the array folds to one constant for each element.
- A parameter that is an array is a table: its value is read from the printed assignment pattern, the first value being the first declared element, nested for several dimensions. A read of a table with a constant index is a constant.
- An instance array is one instance for each element, named by the declared index (`u[5]`, `u[2][1]`). slang lists the elements by increasing index and splits the connections, so the instance with the highest index of a descending range takes the most significant bits of a wider connection [@ieee1800-2023, clause 23.3.3.5].
- An array whose elements are not packed (for example unpacked structures) is `EQV0133`. Dynamic arrays, queues and associative arrays are `EQV0111`.

## Cost

`N` is the number of elements and `W` the width of one. A constant read is one slice. A read with a computed index is one dynamic slice of `O(N * W)` bits. A write with a computed index is one select for each element, `index == k ? new : old`, which is five nodes of at most `W` bits for each element and one concatenation: `O(N)` nodes and `O(N * W)` bits. It is never a select for each bit of the array, and the number of nodes does not depend on `W`. A packed array of rows costs the same. Naming the element ports and registers is `O(N)`.

Measured on `array_scale_d8`, `array_scale_d16` and `array_scale_d32` (a write through a computed index into an unpacked array and into a packed array of rows, with the initialising loops): 212, 412 and 812 nodes for 8, 16 and 32 rows. `tests/map_array.rs` requires a ratio between 1.7 and 2.3 for each doubling, at most 26 nodes per row, and no growth with the row width (16 rows of 8 bits and of 32 bits).

## Fixtures

The cases are `tests/rtl/array_*.sv`; `tests/map_array.rs` maps them, evaluates the model on four-state inputs and checks names and refusals.
