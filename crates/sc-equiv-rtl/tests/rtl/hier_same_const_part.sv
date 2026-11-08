// The same constant on ranges that only overlap.
module hier_same_const_part (output logic [2:0] y);
  assign y[1:0] = 2'b00;
  assign y[2:1] = 2'b00;
endmodule
