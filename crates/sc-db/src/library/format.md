Compiled library model and the `.sclib` file format.

A compiled library is the immutable result of a lib build. The model types live in
[`model`]; the file format lives in [`mod@format`].

# File layout

All integers are little-endian.

| Offset | Field | Size |
| --- | --- | --- |
| 0 | magic `SCLIB\0\0\0` | 8 |
| 8 | format version | 4 |
| 12 | input hash | 32 |
| 44 | body blake3 | 32 |
| 76 | body length | 8 |
| 84 | metadata length | 4 |
| 88 | metadata (postcard) | metadata length |
| after | body (postcard of `Library`) | body length |

The body is the postcard encoding of `Library`. The metadata block holds the tool
version and the input paths. It is outside the hash, so the same inputs built by another
tool version or from another path give the same body.

# Input hash

The input hash hashes the build inputs, not the output. It is the blake3 of the tag
`sclib-input\0`, the format version, each input (role byte, length, bytes) in the given
order, and the lib-build knob bytes (length, bytes). Paths are never hashed.

# Format version

Any change to lib-build output bytes bumps `FORMAT_VERSION`. This covers a change to the
model, to the encoding, and to what the lib build computes from the same inputs.

# Reading

`decode` checks the magic, the version, all lengths and the body hash, decodes the body,
runs `Library::validate`, and checks that encoding the decoded value gives the same
bytes. `encode` runs `Library::validate` first, so it never writes a file that `decode`
rejects.

# Units

Time is `f64` ps, capacitance `f64` fF, resistance `f64` kOhm. Per-length values are
`r_kohm_per_um` and `c_ff_per_um`. Coordinates are `i32` DBU. Every stored `f64` is
finite and `-0.0` is stored as `0.0`.

# Fitted delay model

Each arc can carry a linear fit `d = a + b·h` per edge, with `h` the electrical effort
(load capacitance over input capacitance). It follows the logical effort form
`d = p + g·h`. `a_ps` is the intercept, `b_ps` the slope, `rms_ps` the root mean square
of the residuals and `points` the number of table points used.

The model is the linear form of logical effort, `d = p + g * h` (Sutherland, Sproull and
Harris, "Logical Effort: Designing Fast CMOS Circuits", 1999), with the process time
constant folded in: `d = a + b * h`, where `a` (ps) plays the role of `tau * p` and `b` (ps)
of `tau * g`. `h = C_load / C_in`, with `C_in` the `cap_ff` of the arc's `from` pin. For each
of `cell_rise` and `cell_fall` separately, every table point `(slew_i, load_j, d_ij)` gives
one sample `(h_j, d_ij)`; the slew axis is not a regressor, so its spread shows up in
`rms_ps`. Ordinary least squares over the `n` samples:

```text
h_mean = sum(h) / n,  d_mean = sum(d) / n
b = sum((h - h_mean) * (d - d_mean)) / sum((h - h_mean)^2)
a = d_mean - b * h_mean
rms = sqrt(sum((d - a - b * h)^2) / n)
```

With one distinct load, `b = 0` and `a = d_mean` (lib build warning `LB0009`). With
`C_in <= 0` there is no fit (`LB0010`). A constant table, a table without a load axis or a
missing `cell_rise` or `cell_fall` also gives no fit, with note `LB0027`. Sums run in table
order, so the result is deterministic.
