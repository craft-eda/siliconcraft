// Two drivers of the same constant and a third of another one.
module hier_same_const_three (output logic [1:0] y);
  assign y = 2'b01;
  assign y = 2'b01;
  assign y = 2'b11;
endmodule
