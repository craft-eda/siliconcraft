// Several continuous assignments of the same constant to a net and to a part of one.
module hier_same_const_net (output wire [1:0] y, output wire [2:0] z);
  assign y = 2'b01;
  assign y[1:0] = 1;
  assign z[2] = 1'b1;
  assign z[1:0] = 2'b01;
  assign z[1:0] = 2'b01;
endmodule
