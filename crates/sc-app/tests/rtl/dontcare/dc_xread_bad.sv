// The defined read is wrong.
module dc_xread (
  input  bit e,
  input  bit [1:0] s,
  input  bit [7:0] v,
  output bit [7:0] y_x, y_def,
  output bit b_x
);
  localparam bit [7:0] T[4] = '{8'd1, 8'd2, 8'd3, 8'd4};
  assign y_x = T[{s[1], 1'b0}];
  assign y_def = T[{s[0], s[1]}];
  assign b_x = v[{s, 2'b00}];
endmodule
