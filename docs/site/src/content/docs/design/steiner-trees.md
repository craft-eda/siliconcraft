---
title: Steiner trees
---

## Decision

`sc_timing::wire::steiner::steiner(pins, knobs, lut)` builds the routing tree of one net. `pins[0]` is the driver; the tree is rooted at it. Pins are sorted by `(x, y, pin ID)` before the build, so the tree does not depend on the input order. The result is a `Tree`: the pins first in input order, then the Steiner points, and `(parent, child)` edges in depth-first preorder from node 0.

- **FLUTE** for nets with at most `timing.pd_degree` pins (11, `proposed`). It follows FLUTE08 (Chu and Wong, IEEE TCAD 27(1), 2008): degree 2 and 3 are solved directly, degree 4 to 9 come from the lookup tables (exact), and larger nets are broken. Net breaking follows FLUTE08 section VI: the optimal break of theorems 3 and 4 if a corner cluster exists, else the heuristic score of section VI-B with accuracy `A = 3` (section VI-C). The two sub-trees are joined at the breaking pin, the redundant edges at the pin are removed, and the tree around the pin is rebuilt from the tables if it has at most 9 pins. `A` is a constant of the code, not a knob. Where the paper is open, the code chooses:
  - The pins at which a net may be broken are `delta n <= r <= n - delta n + 1`, the range of section VI-B, with `delta = 1/4` (measured below), and never below pin 3 or above pin `n - 2` (the range of the experiments of section VII).
  - Of several optimal breaks (theorems 3 and 4) the most even split is taken, the lower one if two are equal.
  - The local refinement at the breaking pin runs at every accuracy. The paper's implementation skips it for `A <= 4` to save time.
- **Prim-Dijkstra** for larger nets, with `timing.pd_alpha` (0.45, `proposed`): the PD18 rule `alpha * path length + distance` (Alpert et al., ISPD 2018), ties by pin ID, then a Steinerisation that removes the overlap of the edges at each node, leaves first. The Steinerisation is our own formulation, not HVW (Ho, Vijayan and Wong, whose text was not read). PD18 section 5 and FLUTE08 section VI-B describe the idea only in prose. It is sound by its stated properties: the median point of three points lies in the box of each pair, so the paths from the node to the two neighbours keep their length, the tree stays a tree, and its length falls by the gain, so the loop ends. The pool of the nearest 64 neighbours per node (`OVERLAP_POOL`) and the two passes are `proposed`, not measured. The flip step PD-II and the detour-aware step DAS of PD18 are not implemented, nor its sparsified neighbour graph, so a net of `n` pins takes `O(n^2)` work.
- **BI1S** (`bi1s.rs`, Kahng and Robins, IEEE TCAD 11(7), 1992) is the length oracle of the tests and is built only for tests. The exact reference of the optimality tests is a Dreyfus-Wagner search on the Hanan grid (Networks 1(3), 1971; Hanan, SIAM J. Appl. Math. 14(2), 1966).

`steiner_counted` also returns the work: sorting steps, table solutions evaluated, nodes scanned and edge pairs compared. It depends on the pins only; the caller charges it to the job. Nothing here reads a clock or a thread count.

### The FLUTE tables

`POWV9.dat` (2.9 MB) and `POST9.dat` (6.6 MB) hold the potentially optimal wirelength vectors and Steiner trees of every group of nets up to degree 9 (FLUTE08 sections II to IV). They are BSD-3-Clause files of OpenROAD (`src/stt/src/flt/etc`, from FLUTE 3.1 as received in FastRoute 4.1). They are not in the repository.

- `nix/flute-tables.nix` fetches both files from the OpenROAD commit of `nix/openroad-rev.nix` (the commit that `nix/openroad.nix` builds) with `fetchurl` and a hash each, so the fetch is fixed-output.
- The default dev shell sets `SC_FLUTE_TABLES` to that output, as it does for `SC_SKY130_HD`. CI runs `nix develop -c cargo xtask ci` in the default shell, so it has the files; `cargo xtask cache --gcroots` roots the package with the sky130 files.
- `crates/sc-timing/build.rs` reads `SC_FLUTE_TABLES`, fails the build with a message if the variable or a file is missing or empty, and passes the two paths to `include_bytes!`. A build outside `nix develop` fails; there are never empty tables. An editor and `rust-analyzer` must be started through `nix develop` or direnv.
- `Lut::load()` parses the embedded bytes once (`OnceLock`) into flat arrays. A fault in the data is `TIM0402` with the file, the line and the byte offset. The parser checks every value that the lookup indexes with, so it never panics on the data.
- `THIRD_PARTY.md` credits FLUTE and OpenROAD and holds the OpenROAD and Iowa State University licence texts, because the binary embeds the tables.
- Provenance of the code: `lookup` in `flute.rs` follows OpenROAD `src/stt/src/flt/flute.cpp` (BSD-3-Clause), function `flutes_low_degree` (`flutes_LD` in FLUTE 3.1). That function defines how the tables are read: the group index, the horizontal flip, the numbering of the gaps and nodes, and the swap of the neighbours of the top pair and the bottom pair. The net breaking, the refinement and the Prim-Dijkstra tree are written from the papers.

## Evidence

**Crates.** `steiner-tree` 0.0.5 is GPL-3.0-or-later and fails cargo-deny (checked 2026-10-27, see the timing engine page).

**Optimality up to degree 9.** For 200 random nets of degree 4 to 9 with coordinates in `0..64`, and 200 nets with coordinates in `0..5` (many ties and shared points), the length of the tree equals the Dreyfus-Wagner optimum. Every position sequence of degree 4 to 7 (every permutation, with random gaps between the grid lines) also equals it, so the whole group index, flip and swap mapping is covered. Dropping the swap of the two lowest pins' neighbours in the table lookup breaks these tests, so they can fail. Twenty nets of the form "five pins at the lower left, five at the upper right" equal the sum of the two exact sub-trees, as theorem 3 gives.

**FLUTE against BI1S**, nets of uniform random pins on a 1000 by 1000 grid, accuracy 3, 600 nets per degree (`measure_flute_against_bi1s`, ignored test). The breaking range of FLUTE08 section VI-B has a constant `delta` that the paper does not give. Over the same 600 nets per degree:

| `delta` | none (pin 3 to `n - 2`) | 1/8 | 1/5 | 1/4 |
|---|---|---|---|---|
| mean FLUTE / BI1S, degree 40 | 1.0170 | 1.0155 | 1.0143 | 1.0151 |
| max FLUTE / BI1S, degree 40 | 1.1829 | 1.0920 | 1.0723 | 1.0723 |
| max FLUTE / BI1S, degree 30 | 1.0819 | 1.0819 | 1.0933 | 1.0767 |

The data cannot separate `delta = 1/5` from 1/4 (degree 40 is equal, and each is better at a different degree). `delta = 1/4` stays: it has the lowest worst case over all seven degrees (1.0805, at degree 20) and a mean within 0.001 of the best. With `delta = 1/4`:

| Degree | 10 | 12 | 15 | 20 | 25 | 30 | 40 |
|---|---|---|---|---|---|---|---|
| mean FLUTE / BI1S | 0.9970 | 0.9973 | 0.9988 | 1.0012 | 1.0064 | 1.0088 | 1.0151 |
| max FLUTE / BI1S | 1.0286 | 1.0618 | 1.0534 | 1.0805 | 1.0643 | 1.0767 | 1.0723 |

BI1S is 0.35 to 0.56 percent above the optimum at these degrees (FLUTE08 Table IX), so the means agree with the 0.1 to 2.4 percent above optimum that FLUTE08 gives for degree 10 to 40 at accuracy 3. Without the range the worst of the sample was 18 percent above BI1S at degree 40; the same net with `delta = 1/4` is 7.2 percent above, as OpenROAD's FLUTE gives on it. The tests are one net at most 1.10 times BI1S and the mean of 56 fixed nets between 0.98 and 1.02.

**Prim-Dijkstra against FLUTE** (`measure_pd_tradeoff`, ignored test). This evidence is provisional: the placement is a stand-in and the decision rule is our own. Inputs: the eight ISPD 2005 benchmarks `adaptec1` to `adaptec4` and `bigblue1` to `bigblue4` (`SC_ISPD2005`, read with the Bookshelf reader of `sc-io`), 5.7 million nets. They ship no placement of the movable cells, and no placer is on the branch, so the nets are placed by a stand-in: random start, 20 sweeps that move each cell to the mean of the centres of its nets (nets of at most 100 pins), then x and y spread to a uniform distribution by rank, with the fixed cells unmoved. Nets of degree 4 to 9 are sampled every fourth net. Path length (PL) is the sum over sinks of the tree path from the driver, over the sum of the Manhattan distances; work is in the units of `steiner_counted`. Costs are PL(FLUTE) - 1 for FLUTE, whose wirelength is the reference, and (WL(PD) / WL(FLUTE) - 1) + (PL(PD) - 1) for PD at `alpha = 0.45`.

| Degree | Nets | Work FLUTE | Work PD | WL PD / FLUTE | PL FLUTE | PL PD | FLUTE shorter in WL and PL | Cost FLUTE | Cost PD |
|---|---|---|---|---|---|---|---|---|---|
| 4-5 | 156242 | 17 | 24 | 1.0066 | 1.0145 | 1.0086 | 82.2% | 0.0145 | 0.0152 |
| 6-7 | 58138 | 33 | 50 | 1.0135 | 1.0276 | 1.0197 | 68.0% | 0.0276 | 0.0332 |
| 8-9 | 28799 | 85 | 86 | 1.0180 | 1.0407 | 1.0271 | 56.2% | 0.0407 | 0.0452 |
| 10-11 | 68427 | 309 | 126 | 1.0240 | 1.0573 | 1.0333 | 45.7% | 0.0573 | 0.0573 |
| 12-13 | 36909 | 514 | 178 | 1.0311 | 1.0766 | 1.0392 | 35.8% | 0.0766 | 0.0703 |
| 14-15 | 25005 | 711 | 236 | 1.0356 | 1.0894 | 1.0449 | 31.5% | 0.0894 | 0.0805 |
| 16-17 | 26837 | 964 | 311 | 1.0386 | 1.0989 | 1.0463 | 27.3% | 0.0989 | 0.0849 |
| 18-19 | 18805 | 1195 | 379 | 1.0405 | 1.1060 | 1.0478 | 24.7% | 0.1060 | 0.0883 |
| 20-23 | 20857 | 1551 | 503 | 1.0461 | 1.1268 | 1.0524 | 20.3% | 0.1268 | 0.0986 |
| 24-31 | 30980 | 2341 | 814 | 1.0528 | 1.1543 | 1.0570 | 16.4% | 0.1543 | 0.1098 |
| 32-63 | 65062 | 4705 | 2067 | 1.0571 | 1.1776 | 1.0600 | 11.6% | 0.1776 | 0.1171 |
| 64-127 | 7938 | 9605 | 5543 | 1.0556 | 1.1730 | 1.0593 | 10.9% | 0.1730 | 0.1149 |
| 128-255 | 470 | 24656 | 20882 | 1.0707 | 1.2679 | 1.0639 | 3.2% | 0.2679 | 0.1346 |
| 256+ | 20 | 2006205 | 51900073 | 1.0620 | 2.2770 | 1.0406 | 0.0% | 1.2770 | 0.1026 |

- **`timing.pd_degree = 11`.** FLUTE and PD cost the same at degrees 10 and 11; from degree 12 PD costs less, and by more as the degree grows. Work does not decide it: PD takes less work than FLUTE between degree 10 and 255, and more above (about 26 times at 256 pins and up, 20 nets here). PD18 finds FLUTE shorter in both measures for 0.03 percent of the nets of 16 to 31 pins and none above, with its PD-II and DAS; with the PD here it is 27 percent of the nets at 16 to 17 pins.
- **`timing.pd_alpha = 0.45`.** The sweep of `alpha` from 0 to 1 in steps of 0.05 on the 224455 nets that PD builds at degree 12 to 63 has its smallest (WL - 1) + (PL - 1) at 0.45 (0.0963; 0.0968 at 0.50, 0.0973 at 0.40, 0.0988 at 1.00, 0.1698 at 0.00). The 8428 nets of degree 64 and more have it at 0.40 (0.1153; 0.1159 at 0.45); over all 232883 nets of degree 12 and more it is 0.45 (0.0970). PD18 finds a knee at 0.35 for its huge nets with PD-II and DAS.

Both knobs are `proposed`. The numbers come from a stand-in placement and from a rule that weighs wirelength and path length equally, which we chose; the PD here lacks PD-II and DAS. `measured` needs a real placement and a rule that the owner has approved.

## Revisit when

- The pinned design (#16) and a placer give real net shapes: rerun `measure_pd_tradeoff` on its nets, rewrite the table above and, with an approved rule, mark the knobs `measured`.
- The correlation work (#7, #15) shows that wire delay error depends on the tree: weigh the path length and the wirelength by their effect on Elmore delay and not equally.
- A net of 5000 pins or more must be built often: add the sparsified neighbour graph and PD-II of PD18 to bring PD from `O(n^2)` to near `O(n log n)`.
- The tail of FLUTE against BI1S matters: raise the accuracy `A` or break at the best of more pins, and re-measure.
