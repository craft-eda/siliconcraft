// A read of a two-state array and vector with an index that may be x is a don't care; the
// defined read is compared.
module dc_xread (
  input  bit e,
  input  bit [1:0] s,
  input  bit [7:0] v,
  output bit [7:0] y_x, y_def,
  output bit b_x
);
  localparam bit [7:0] T[4] = '{8'd1, 8'd2, 8'd3, 8'd4};
  logic [1:0] xi;
  logic [3:0] xo;
  assign xi = {s[1], e ? 1'bx : s[0]};
  assign xo = {s, e ? 1'bx : 1'b0, 1'b0};
  assign y_x = T[xi];
  assign y_def = T[s];
  assign b_x = v[xo];
endmodule
