// Same ports as dc_conv. The defined bit s[1] is inverted in y_net, and y_inside is wrong where
// s[1] decides it.
module dc_conv (
  input  bit e,
  input  bit [1:0] s,
  output bit [1:0] y_net, y_blk, y_cast, y_arg,
  output bit y_inside
);
  assign y_net = {~s[1], 1'b0};
  assign y_blk = {s[1], 1'b0};
  assign y_cast = {s[1], 1'b0};
  assign y_arg = {s[1], 1'b0};
  assign y_inside = 1'b1;
endmodule
