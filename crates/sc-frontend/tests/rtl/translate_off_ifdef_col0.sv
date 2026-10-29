// A start comment in the first column, on the first line of an inactive branch, is not a region
// that was skipped: the branch is not read. The one region counted is the one in the active text.
module translate_off_ifdef_col0 (
    input  logic a,
    output logic y
);
`ifndef SYNTHESIS
// pragma translate_off
  logic dead1;
// pragma translate_on
`endif
`ifdef NOT_DEFINED
// synopsys translate_off
  logic dead2;
// synopsys translate_on
`endif
// pragma translate_off
  logic dead3;
// pragma translate_on
  assign y = a;
endmodule
