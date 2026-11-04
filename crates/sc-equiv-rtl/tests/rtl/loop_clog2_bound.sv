// A loop whose bound is a call of a system function on a parameter, not under any branch: the
// bound is a constant (IEEE 1800-2023 12.7.1, 20.8.1).
module loop_clog2_bound #(
  parameter int unsigned N = 4
) (
  input  logic [3:0] a,
  output logic [3:0] y
);
  always_comb begin
    y = 4'b0;
    for (int unsigned lvl = 0; lvl < $clog2(N); lvl++) y[lvl] = a[lvl];
  end
endmodule
