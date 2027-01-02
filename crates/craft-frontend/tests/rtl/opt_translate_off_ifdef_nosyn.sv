// The sources of `translate_off_ifdef` read with `synthesis_define = false`: the `ifndef SYNTHESIS
// branch is the active one, and its region is the one region skipped.
module opt_translate_off_ifdef_nosyn (
    input  logic a,
    output logic y
);
`ifndef SYNTHESIS
  // synopsys translate_off
  logic sim_only;
  // synopsys translate_on
  assign y = ~a;
`else
  // pragma translate_off
  logic dead;
  // pragma translate_on
  assign y = a;
`endif
endmodule
