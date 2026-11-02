// The sources of `opt_timescale` read with `default_timescale = 1ns/1ns`
// (`opt_timescale_default.options.json`).
`timescale 1ns / 1ps
module opt_timescale_default (
    input  logic a,
    output logic y
);
  opt_timescale_default_leaf u (
      .a(a),
      .y(y)
  );
endmodule
