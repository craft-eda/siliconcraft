// Reads of two-state tables (IEEE 1800-2023 11.5.1): an index with an x bit or outside the
// array reads 0, a defined index reads the element.
module array_two_state_x (
  input bit [1:0] s,
  input bit [7:0] v,
  output bit [7:0] y_x_all_equal, y_x_short, y_oob, y_def,
  output bit b_x, b_oob,
  output bit [3:0] p_x, p_part, cnt
);
  localparam bit [7:0] EQ[4] = '{8'hff, 8'hff, 8'hff, 8'hff};
  localparam bit [7:0] SHORT[3] = '{8'd1, 8'd2, 8'd3};
  logic [1:0] xi;
  logic [3:0] xo;
  assign xi = {s[1], 1'bx};
  assign xo = {s, 1'bx, 1'b0};
  assign y_x_all_equal = EQ[xi];
  assign y_x_short = SHORT[xi];
  assign y_oob = SHORT[s];
  assign y_def = EQ[s];
  // Bit and part selects of a two-state vector.
  assign b_x = v[xo];
  assign p_x = v[xo +: 4];
  assign b_oob = v[{2'b10, s}];
  assign p_part = v[{s, 1'b1} +: 4];
  // A defined index leaves the select defined, so a bit count of it is mapped.
  assign cnt = $countones(v[{s, 1'b0} +: 4]);
endmodule
