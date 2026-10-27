---
title: Global placement
---

## Decision

`sc_place::gp` holds the global placement engine: the spectral transforms of the electrostatic solver (`gp::spectral::Spectral`), the weighted-average wirelength (`gp::wa::wa`) and the state the optimiser moves (`gp::GpState`). The transforms compute the potential and the field of a density map from Poisson's equation with cosine series.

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

**The objective.** ePlace15 (Lu et al., ACM TODAES 2015) Eq. 9 and Eq. 15 minimise `f(v) = W(v) + lambda N(v)`, the wirelength `W` plus a penalty factor times the density energy `N`, with the gradient `grad f = grad W + lambda grad N` (Eq. 16). The wirelength term is `gp::wa::wa`; the density term is the field of the transforms above. `wa` returns the value and the gradient of `W` and nothing else; the caller owns `lambda`.

**The wirelength model.** `wa` evaluates the weighted-average model of Hsu et al. (WA11, DAC 2011, section 4.1.2, p. 666; WA13, IEEE TCAD 2013, section IV-A-2, pp. 500 to 502). The weighted average of the pin coordinates of a net with weights `exp(x_i / gamma)` approximates the maximum and the one with weights `exp(-x_i / gamma)` the minimum (WA11 Eqs. 5 to 7, p. 666; WA13 Eqs. 5 to 7, p. 500); the wirelength is their difference, summed over `x` and `y` and over the nets (WA13 Eq. 8, p. 501; ePlace15 section 2.3, Eq. 6, writes the horizontal term). The model never exceeds the HPWL, and the gap per axis is at most a constant times `gamma` that depends on the pin count (WA13 Theorem 1, p. 501, with `x = (x_max - x_min) / gamma`; the constants are 0.46, 0.60, 0.81 and 1.16 for 2, 3, 5 and 10 pins, p. 502). The model is continuously differentiable and smooth (WA13 p. 501). It is not convex beyond a pin distance of about `2.4 gamma`, although WA11 Lemma 1 (p. 666) claims it: for two pins `d` apart the second derivative is `sech^2(r) (1 - r tanh r) / gamma` with `r = d / (2 gamma)`, which is negative for large `r`. The optimiser must not rely on convexity. The smoothing parameter `gamma` is the caller's; `wa` refuses one that is not positive and finite (`PLC0202`).

**The numerically safe form.** `exp(x / gamma)` overflows for a large coordinate or a small `gamma`. WA13 (section IV-A-3, Eq. 13, p. 502) subtracts the net maximum from the exponent of the maximum term; DP19 (Lin et al., DAC 2019, section 3.1, the transform before its Eq. 4) does the same and also subtracts the net minimum from the exponent of the minimum term. The ratios do not change. With `u_i = (x_i - x_max) / gamma`, `a_i = exp(u_i)`, `v_i = (x_min - x_i) / gamma`, `b_i = exp(v_i)`, `A = sum a_i`, `B = sum b_i`, `mA = sum u_i a_i / A` and `mB = sum v_i b_i / B`:

- value per axis: `(x_max - x_min) + gamma (mA + mB)`;
- partial per pin: `a_i / A (1 + u_i - mA) - b_i / B (1 + v_i - mB)`, which is the gradient of DP19 Eq. 4 in the shifted variables (our algebra; the finite-difference test below checks it).

The largest `a_i` and `b_i` are 1, so `A` and `B` are at least 1. Writing the value as the HPWL plus a correction keeps the digits when the coordinates are large. A term whose `a_i` underflows to 0 is dropped, so a pin far from the maximum cannot make `0 * inf`.

**Pin positions.** A pin sits at the lower-left corner of its object plus the offset `pin_off2 / 2` in the orientation of the snapshot (`m.objs.orient`), the convention of `hpwl_f64`. Nets with fewer than two pins contribute 0.

**Parallelism and determinism.** Nets are cut into chunks of `grain` nets. Each chunk owns its net values and its per-pin partials (disjoint slices, `for_chunks_mut`, one chunk per task), so no float sum crosses tasks. A second pass gathers the partials per object in `obj_pins` order, and the total is the sum of the net values in net order. The bits depend on neither the thread count nor `grain`; `exp` is `libm::exp`, so they do not depend on the platform maths library either. Net weights (`Option<&[f64]>`, one per net) multiply the value and the partials of a net. A position that is NaN or infinite stops the call with `PLC0203`, which names the lowest such object, whether or not its nets are live. A net whose value or partial is not finite (a weight that is NaN or infinite, or an overflowing sum) stops the call with `PLC0201`, which names the lowest such net by number, pin count and the object of its first pin.

**The state.** `GpState` holds the lower-left `x` and `y` of every object of the model followed by the fillers, the range `fillers`, and the ascending list `movable` of movable object indices (fixed instances sit between movable ones in model order, so the movable objects are not one range). Fillers have no pins; `wa` takes the first `fillers.start` entries and sets the gradient entries after them to zero.

**Provenance of the wirelength code.** Written from the papers named above. No code of another placer was read for it.

**Crate choice.** `rustfft` 6.4.1 (MIT OR Apache-2.0, pinned with `=`) with `num-complex`, `num-integer`, `num-traits`, `primal-check`, `strength_reduce` and `transpose`; `cargo deny check` passes. `rustdct` 0.7.1 offers DCT types 1 to 4 and DST types on `rustfft`, but not the mixed sine-cosine transforms of Eq. 24, and its planner builds `FftPlanner`, which dispatches on the instruction set of the host; the scalar plans are needed for the bit identity. `realfft` 3.5.1 gives the real transforms of DP21 Algorithm 3 and saves half of the work; the complex form is used until a measurement shows the transforms cost enough to matter.

**Provenance of the code.** The code is written from the papers named above. No code of another placer was read for it.

## Evidence

- `dct_matches_naive_o_n2` and `idct_matches_naive_o_n2` compare `dct2` and `idct2` with the definition summed in `f64` in a fixed order for `m` from 2 to 16 (`dct2`) and 8 and 16 (`idct2`), relative error below 1e-12. `idxst_matches_naive` does the same for both mixed transforms. They fail when the reorder, the twiddle sign or the sign `(-1)^k` of Eq. 8e is wrong: removing `(-1)^k` fails `idxst_matches_naive` and `field_is_minus_the_gradient_of_the_potential`.
- `round_trip_identity` (m from 2 to 256) checks `idct2(dct2(a)) == a` and that `dct2` changed the map.
- `field_is_minus_the_gradient_of_the_potential` builds one mode, computes the potential with `idct2` and both field components with the mixed transforms, and compares the field with the central difference of the potential. The difference is within 0.5% of the peak, the size of a second-order difference at 64 bins and wave number 2; a wrong sign or a swapped axis is off by 100%.
- `dct_bits_1_8_16`: bit identity at 1, 8 and 16 threads for `m = 512`.
- `m_not_power_of_two_is_plc0301`: 0, 1, 3, 6, 12, 100 and 8192 are refused with the count in the message.

- `wa_two_pin_hand_value`: two pins `d` apart give `d tanh(d / (2 gamma))` per axis (derived from the model: the two weighted averages are `d e^r / (1 + e^r)` and `d / (1 + e^r)` with `r = d / gamma`) and a partial `tanh(r') + r' / cosh(r')^2` with `r' = d / (2 gamma)`. For `gamma = 1`, `dx = 3`, `dy = 4` the value is 6.571555081237866 and the partials are 1.1762082120303392 and 1.1053292297821458, within 1e-12.
- `wa_gradient_matches_finite_difference`: 120 cells, 160 nets of 1 to 5 pins, fixed seed, `gamma = 3`, coordinates in 0 to 60, central difference with step `h = 1e-4`. The model is smooth on the scale `gamma`, so the truncation error of the central difference is about `h^2 / (6 gamma^2)` per net term, below 1e-9; the rounding error is about `eps |W| / h`, near 2e-8 for `|W|` below 1e4. A partial is of order 1, so the tolerance is `1e-6 (1 + |g|)`, 50 times the larger error. Each partial of every object and axis is compared.
- `wa_tends_to_hpwl_as_gamma_shrinks`: the gap to `hpwl_f64` is never negative (WA13 Theorem 1), shrinks at `gamma` 8, 2, 0.5, 0.1, 0.01 and is below 1e-6 at the last.
- `one_pin_net_has_zero_gradient`: the object on a one-pin net only has the partial exactly 0; the two pins of a two-pin net have equal and opposite partials.
- `far_pins_no_overflow`: pins 1e9 apart in `x` and `y` at `gamma = 1` and at `gamma = 1e-300`; the value is the distance and every partial is finite.
- `weights_scale_value_and_gradient_per_net` and `bad_inputs_are_named_errors` (`PLC0201` with the net, pin count and first object in the message, for a weight that is not finite and for an overflowing sum; `PLC0202` with the value; `PLC0203` for a position that is not finite, also of an object on no live net).
- `filler_tail_of_the_gradient_is_zeroed`: a buffer filled with 9.0 and longer than the object count has zeros after the objects.
- `wa_bits_1_8_16`: 6000 weighted nets; the bits of the total and of every partial are equal at 1, 8 and 16 threads and at the grains 1, 7, 64 and 4096.
- Mutations that fail tests: the sign of the minimum term (`wa_two_pin_hand_value`, `wa_gradient_matches_finite_difference`, `far_pins_no_overflow`, `one_pin_net_has_zero_gradient`); dropping `mA` from the partial (hand value and finite difference); dropping the net weight from the partial (`weights_scale_value_and_gradient_per_net`); removing the shift of the maximum exponent (`far_pins_no_overflow` and five other tests).

## Revisit when

- The caller needs a different overall scale of the coefficients: the scale of `a` is the caller's, the scale of the inverses stays as written above.
- A profile of the placement loop shows the transforms at a visible share of an iteration: use the real FFT of DP21 Algorithm 3 or the 2-D FFT of its Algorithm 4, and reuse the scratch buffers (each call allocates its row buffers and one transposition buffer).
- Bit identity across platforms is needed: replace the `rustfft` plans by our own transform with `libm` twiddles, or pin the maths library.
- A profile shows `wa` at a visible share of an iteration: it allocates the per-pin partials, the per-net values and a pin-to-position table on every call; reuse the buffers across calls, or store the position table in the model.
- A net with many pins makes the chunk sizes uneven: cut the chunks by pin count instead of net count (the cut would still depend on the data only).
- The caller needs the orientation of an object to change during placement: pass an orientation array as `hpwl_f64` does.
- A grid larger than 4096 bins per side is wanted: raise `BINS_MAX` with a measurement.
