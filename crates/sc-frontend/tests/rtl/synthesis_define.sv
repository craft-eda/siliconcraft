// `SYNTHESIS` is defined as 1, as in a synthesis read, so the code under `ifdef` is the logic
// and the code under `ifndef` is not read.
module synthesis_define (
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
