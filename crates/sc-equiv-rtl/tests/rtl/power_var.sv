// A power with the constant base 2 and an exponent that is not a constant (IEEE 1800-2023
// 11.4.3, Table 11-4): 1 shifted left by the exponent, 0 for a negative signed exponent or one
// that shifts the 1 out, x for an exponent with an x bit.
module power_var (
  input  bit [3:0] e,
  input  bit signed [3:0] se,
  input  bit [1:0] s,
  output logic [7:0] p_u, p_x, p_sx, p_base_s,
  output logic [15:0] p_s,
  output logic [3:0] p_narrow
);
  logic [3:0] xe;
  assign xe = {s, 1'bx, 1'b0};
  assign p_u = 8'd2 ** e;
  logic signed [3:0] sx;
  assign sx = {1'b1, s[0], 1'bx, 1'b0};
  assign p_s = 16'd2 ** se;
  assign p_sx = 8'd2 ** sx;
  assign p_x = 8'd2 ** xe;
  assign p_base_s = 8'sd2 ** e;
  assign p_narrow = 4'd2 ** e;
endmodule
