// Text between the comment directives of `read_slang` is skipped: three spellings, a block
// comment and a region with a system call and a type that the frontend refuses. Four regions.
module translate_off_regions (
    input  logic a,
    output logic y
);
  // pragma translate_off
  integer f;
  always @(posedge a) f = $fopen("trace.log", "w");
  // pragma translate_on
  // synopsys translate_off
  string s;
  // synopsys translate_on
  /* synthesis translate_off */
  real r;
  /* synthesis translate_on */
  // pragma synthesis_off
  logic dead;
  // pragma synthesis_on
  assign y = a;
endmodule
