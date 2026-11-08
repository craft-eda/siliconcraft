// Two continuous assignments of the same constant with an x bit: not a defined constant.
module hier_same_const_x (output logic [1:0] y);
  assign y = 2'b0x;
  assign y = 2'b0x;
endmodule
