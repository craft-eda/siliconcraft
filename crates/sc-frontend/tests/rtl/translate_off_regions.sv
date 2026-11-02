// Text between the comment directives of `read_slang` is skipped: the six forms (`pragma`
// with `translate_off` and `synthesis_off`, `synopsys` with both, `synthesis translate_off` as a block
// comment, `xilinx translate_off`) and regions with a system call and a type that the frontend
// refuses. Six regions.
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
  // synopsys synthesis_off
  logic dead2;
  // synopsys synthesis_on
  // xilinx translate_off
  logic dead3;
  // xilinx translate_on
  assign y = a;
endmodule
