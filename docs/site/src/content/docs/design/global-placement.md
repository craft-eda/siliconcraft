---
title: Global placement
---

## Decision

`sc_place::gp` holds the global placement engine. Today it holds the spectral transforms of the electrostatic solver, `gp::spectral::Spectral`. They compute the potential and the field of a density map from Poisson's equation with cosine series.

**The equations.** ePlace15 (Lu et al., ACM TODAES 2015) section 4.2 expands the density map in cosines (Eq. 21 for the coefficients `a`, Eq. 22 for the series), divides each coefficient by `wu^2 + wv^2` for the potential (Eq. 23) and weights it by `wu` or `wv` for the two field components, which are sine over the axis of the derivative and cosine over the other (Eq. 24). DP21 (Lin et al., IEEE TCAD 2021) writes the same sequence in terms of four 1-D kernels (Eqs. 7a, 7b, 8a to 8e and 9a to 9d). The caller the caller sets the coefficient `a[0][0]` to zero and builds the quotients; `Spectral` owns the four transforms:

| Method | Meaning | Use |
| --- | --- | --- |
| `dct2` | DCT of both axes, DP21 Eq. 7a, no scale | coefficients `a`, Eq. 21, DP21 Eq. 9a |
| `idct2` | exact inverse of `dct2` | potential, Eq. 23, DP21 Eq. 9b |
| `idxst_idct` | sine over the first index, cosine over the second, inverse scale | field `x`, Eq. 24, DP21 Eq. 9c |
| `idct_idxst` | cosine over the first index, sine over the second, inverse scale | field `y`, Eq. 24, DP21 Eq. 9d |

**The scaling convention.** For a sequence of length `N`:

- the forward transform is `X_k = sum_n x_n cos(pi (n + 1/2) k / N)` (DP21 Eq. 7a), with no scale;
- the inverse is `x_n = (2/N) (X_0 / 2 + sum_{k >= 1} X_k cos(pi (n + 1/2) k / N))` (Makhoul80 Eq. 15; DP21 Eq. 7b is the bracket), so `idct2(dct2(a)) == a` up to rounding, with no factor left for the caller (tested at a relative error of 1e-12);
- the sine transform is `(2/N) sum_n X_n sin(pi n (k + 1/2) / N)` (DP21 Eq. 8a with the factor of the inverse), so a series summed by `idct2` and the field summed by `idxst_idct` have the same scale, which `field_is_minus_the_gradient_of_the_potential` checks against a finite difference of the potential for one mode.

The frequencies are `wu = pi u / m` for bin index `u` (the cosine basis of Eq. 7a, a period of `2m` after the even extension that ePlace15 describes in section 4.2). ePlace15 (before Eq. 21), DP21 (Eq. 5) and DP19 all write `wu = 2 pi u / m`; DP21 Eq. 7 defines no `wu`. The kernel `cos(pi (n + 1/2) k / N)` of Eq. 7a, which is the period-`2m` even extension of ePlace15 section 4.2, forces `wu = pi u / m`. With `2 pi u / m` the quotients of Eqs. 23 and 24 would have the wrong scale and the field would come out twice the true `-grad psi`; `field_is_minus_the_gradient_of_the_potential` pins the factor. With `x` at bin centres and `wu = pi u / m`, the ePlace15 coefficient `a = (1/m^2) sum rho cos cos` of Eq. 21 is `dct2(rho) / m^2`; the caller chooses its own overall scale of `a`, and the factor `(2/m)^2` of the inverse is part of `idct2`.

`wu`, `wv` and the returned field are per bin. For physical units the caller uses `pi u / (m bin_w)` and `pi v / (m bin_h)`; the bins are rectangular when the region is not square.

A map is `m * m` values in row-major order. The first index (the row) is `x` and the second (the column) is `y`. `m` is a power of two from 2 to 4096 (`BINS_MAX`, the largest side timed in DP21 Fig. 11); any other value is `PLC0301`.

**The algorithm.** One 1-D transform is one complex FFT of `N` points with a reorder pass and a twiddle pass: Makhoul80 section III (Eq. 20 reorders to the even samples followed by the odd samples reversed; Eqs. 23 to 27 recover the cosine transform from the real part of the DFT times `W_4N^k`; Eqs. 28 and 30 invert it). DP21 section III-B3 (Algorithm 3) is the same `N`-point scheme with a real FFT; the code uses the complex FFT so that the forward and inverse steps are the two directions of one plan. The sine transform is DP21 Eq. 8e: `IDXST(x)_k = (-1)^k IDCT(x')_k` with `x'_0 = 0` and `x'_n = x_{N-n}`. A 2-D transform is the 1-D transform over every row, a blocked transposition, the 1-D transform over every row again and a second transposition (DP21 section III-B calls this row-column form the widely adopted one and uses a 2-D FFT instead, Algorithm 4; the code keeps the row-column form). Every row is one task (`for_chunks_mut`, one row per chunk) and the transposition is cut into blocks of 32 output rows, so the cut depends on the data and never on the thread count.

**Determinism.** The plans come from `FftPlannerScalar`, which has no vector kernels, so the bits do not depend on the vector kernels of the host. The twiddles of our reorder pass are tables from `libm` (`cos`, `sin`). The bits do not depend on the thread count. `rustfft` computes its own internal twiddles with the `f64::cos` and `f64::sin` of the platform maths library (`twiddles.rs`), so the bits can differ across platforms (glibc, macOS, musl). Each output element is written by one task and no float sum crosses tasks. `dct_bits_1_8_16` compares the bits of all four transforms of a 512 by 512 map at 1, 8 and 16 threads.

**Crate choice.** `rustfft` 6.4.1 (MIT OR Apache-2.0, pinned with `=`) with `num-complex`, `num-integer`, `num-traits`, `primal-check`, `strength_reduce` and `transpose`; `cargo deny check` passes. `rustdct` 0.7.1 offers DCT types 1 to 4 and DST types on `rustfft`, but not the mixed sine-cosine transforms of Eq. 24, and its planner builds `FftPlanner`, which dispatches on the instruction set of the host; the scalar plans are needed for the bit identity. `realfft` 3.5.1 gives the real transforms of DP21 Algorithm 3 and saves half of the work; the complex form is used until a measurement shows the transforms cost enough to matter.

**Provenance of the code.** The code is written from the papers named above. No code of another placer was read for it.

## Evidence

- `dct_matches_naive_o_n2` and `idct_matches_naive_o_n2` compare `dct2` and `idct2` with the definition summed in `f64` in a fixed order for `m` from 2 to 16 (`dct2`) and 8 and 16 (`idct2`), relative error below 1e-12. `idxst_matches_naive` does the same for both mixed transforms. They fail when the reorder, the twiddle sign or the sign `(-1)^k` of Eq. 8e is wrong: removing `(-1)^k` fails `idxst_matches_naive` and `field_is_minus_the_gradient_of_the_potential`.
- `round_trip_identity` (m from 2 to 256) checks `idct2(dct2(a)) == a` and that `dct2` changed the map.
- `field_is_minus_the_gradient_of_the_potential` builds one mode, computes the potential with `idct2` and both field components with the mixed transforms, and compares the field with the central difference of the potential. The difference is within 0.5% of the peak, the size of a second-order difference at 64 bins and wave number 2; a wrong sign or a swapped axis is off by 100%.
- `dct_bits_1_8_16`: bit identity at 1, 8 and 16 threads for `m = 512`.
- `m_not_power_of_two_is_plc0301`: 0, 1, 3, 6, 12, 100 and 8192 are refused with the count in the message.

## Revisit when

- The caller needs a different overall scale of the coefficients: the scale of `a` is the caller's, the scale of the inverses stays as written above.
- A profile of the placement loop shows the transforms at a visible share of an iteration: use the real FFT of DP21 Algorithm 3 or the 2-D FFT of its Algorithm 4, and reuse the scratch buffers (each call allocates its row buffers and one transposition buffer).
- Bit identity across platforms is needed: replace the `rustfft` plans by our own transform with `libm` twiddles, or pin the maths library.
- A grid larger than 4096 bins per side is wanted: raise `BINS_MAX` with a measurement.
