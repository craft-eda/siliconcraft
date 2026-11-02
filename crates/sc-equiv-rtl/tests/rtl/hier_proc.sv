// A combinational block.
module hier_proc (input logic a, output logic y);
  always_comb y = ~a;
endmodule
