// Two continuous assignments of a constant with an x bit to a net.
module hier_same_const_net_x (output wire [1:0] y);
  assign y = 2'b0x;
  assign y = 2'b0x;
endmodule
