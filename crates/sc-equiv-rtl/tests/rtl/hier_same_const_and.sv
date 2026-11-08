// A value that is always 0 but is not written as a constant, and the constant 0.
module hier_same_const_and (input logic [1:0] a, output logic [1:0] y);
  assign y = a & 2'b00;
  assign y = 2'b00;
endmodule
