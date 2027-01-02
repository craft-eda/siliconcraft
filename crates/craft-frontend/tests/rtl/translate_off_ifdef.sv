// A translate-off region inside the inactive branch of an `ifndef SYNTHESIS is not a region
// that was skipped: the branch is not read, so the count is the one region of the active branch.
module translate_off_ifdef (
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
