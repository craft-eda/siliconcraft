// Two continuous assignments of the same constant to a net.
module hier_same_const_net (output wire [1:0] y);
  assign y = 2'b01;
  assign y = 2'b01;
endmodule
