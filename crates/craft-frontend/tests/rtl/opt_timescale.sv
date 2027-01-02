// One design element with a `timescale and one without, in two compilation units. IEEE
// 1800-2023 asks for a time scale on all or on none; the request always gives a default one
// (`SLANG_SETTINGS`), so slang does not report MissingTimeScale and there is no option for it.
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
