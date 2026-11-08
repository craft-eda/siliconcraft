// The same constant from a continuous assignment and a procedural block.
module hier_same_const_proc (output logic [1:0] y);
  assign y = 2'b01;
  always_comb y = 2'b01;
endmodule
