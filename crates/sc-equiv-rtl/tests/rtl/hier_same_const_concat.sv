// The same constant on the whole variable and on its bits one by one: not the same range.
module hier_same_const_concat (output logic [1:0] y);
  assign y = 2'b00;
  assign {y[1], y[0]} = 2'b00;
endmodule
