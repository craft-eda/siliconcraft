// Two continuous assignments of different constants to one variable.
module hier_same_const_diff (output logic [1:0] y);
  assign y = 2'b01;
  assign y = 2'b10;
endmodule
