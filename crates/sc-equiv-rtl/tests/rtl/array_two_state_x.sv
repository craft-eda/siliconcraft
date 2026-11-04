// Reads of two-state tables (IEEE 1800-2023 11.5.1): an index with an x bit or outside the
// array reads 0, a defined index reads the element.
module array_two_state_x (
  input bit [1:0] s,
  output bit [7:0] y_x_all_equal, y_x_short, y_oob, y_def
);
  localparam bit [7:0] EQ[4] = '{8'hff, 8'hff, 8'hff, 8'hff};
  localparam bit [7:0] SHORT[3] = '{8'd1, 8'd2, 8'd3};
  logic [1:0] xi;
  assign xi = {s[1], 1'bx};
  assign y_x_all_equal = EQ[xi];
  assign y_x_short = SHORT[xi];
  assign y_oob = SHORT[s];
  assign y_def = EQ[s];
endmodule
