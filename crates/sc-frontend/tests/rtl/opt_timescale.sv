// One design element with a `timescale and one without, in two compilation units: slang
// reports MissingTimeScale. `opt_timescale_default` reads the same sources with a default.
`timescale 1ns / 1ps
module opt_timescale (
    input  logic a,
    output logic y
);
  opt_timescale_leaf u (
      .a(a),
      .y(y)
  );
endmodule
