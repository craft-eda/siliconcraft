// A write to the loop variable after a continue under a condition that is not a constant: the
// path of the continue comes back at the step with the old value, so the variable is not a
// constant any more and the bound is refused.
module loop_dyn_cont_write (input logic [3:0] a, output logic [3:0] y);
  always_comb begin
    y = '0;
    for (int i = 0; i < 4; i++) begin
      if (a[i]) continue;
      y[i] = 1'b1;
      i = i + 1;
    end
  end
endmodule
