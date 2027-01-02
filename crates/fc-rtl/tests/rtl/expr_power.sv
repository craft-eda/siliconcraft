// The power operator (IEEE 1800-2023 11.4.3, Table 11-4) of constant operands, and of a value
// that is not a constant (refused).
module expr_power #(
  parameter int N = 3,
  parameter int M = -2,
  parameter int K = -3
) (
  input  logic [3:0] a,
  output logic [7:0] p_pos,
  output logic [7:0] p_wrap,
  output logic [7:0] p_neg,
  output logic [7:0] p_m1_even,
  output logic [7:0] p_m1_odd,
  output logic [7:0] p_one,
  output logic [7:0] p_zero,
  output logic [7:0] p_zz,
  output logic [3:0] p_var
);
  assign p_pos = 8'd3 ** N;
  assign p_wrap = 8'd5 ** 4;
  assign p_neg = 8'sd2 ** M;
  assign p_m1_even = (-8'sd1) ** M;
  assign p_m1_odd = (-8'sd1) ** K;
  assign p_one = 8'sd1 ** K;
  assign p_zero = 8'sd0 ** M;
  assign p_zz = 8'd0 ** 0;
  assign p_var = a ** 4'd2;
endmodule
