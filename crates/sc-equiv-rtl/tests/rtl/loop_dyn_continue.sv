// A continue under a condition that is not a constant skips the rest of the body; the step and
// the later iterations still run (IEEE 1800-2023 12.8).
module loop_dyn_continue (input logic [3:0] a, output logic [3:0] y, output logic [2:0] n);
  always_comb begin
    y = '0;
    n = '0;
    for (int i = 0; i < 4; i++) begin
      if (a[i]) continue;
      y[i] = 1'b1;
      n = n + 3'd1;
    end
  end
endmodule
