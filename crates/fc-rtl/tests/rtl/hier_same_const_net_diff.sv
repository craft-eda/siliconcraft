// Two continuous assignments of different constants to a net: the first bit is x (Table 6-2).
module hier_same_const_net_diff (output wire [1:0] y);
  assign y = 2'b01;
  assign y = 2'b00;
endmodule
