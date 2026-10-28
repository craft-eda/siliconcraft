// The sources of `synthesis_define` read with `synthesis_define = false`: `SYNTHESIS` is not
// defined, so the code under `else` is the logic.
module opt_synthesis_define_off (
    input  logic a,
    input  logic b,
    output logic y
);
`ifdef SYNTHESIS
  assign y = a & b;
`else
  assign y = a | b;
`endif
endmodule
