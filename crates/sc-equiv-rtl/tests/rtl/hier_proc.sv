// A procedural block is not mapped by this task.
module hier_proc (input logic a, output logic y);
  always_comb y = ~a;
endmodule
