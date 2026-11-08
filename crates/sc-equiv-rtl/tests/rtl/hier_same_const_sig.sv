// A constant and a value that is not a constant.
module hier_same_const_sig (input logic [1:0] a, output logic [1:0] y);
  assign y = 2'b01;
  assign y = a;
endmodule
