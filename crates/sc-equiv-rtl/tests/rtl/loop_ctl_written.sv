// The body of a loop nested under a branch writes its control variable under a condition that is
// not a constant: the trip count is not a constant, and the loop is refused.
module loop_ctl_written #(
  parameter int unsigned N = 4
) (
  input  logic       hit,
  input  logic       skip,
  input  logic [3:0] a,
  output logic [3:0] y
);
  always_comb begin
    y = 4'b0;
    if (hit) begin
      for (int unsigned lvl = 0; lvl < $clog2(N); lvl++) begin
        if (skip) lvl = lvl + 1;
        y[lvl] = a[lvl];
      end
    end
  end
endmodule
