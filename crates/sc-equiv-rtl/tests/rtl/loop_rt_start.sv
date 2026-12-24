// The loop variable starts at a signal, so the condition reads no variable with a known value.
module loop_rt_start (input logic [2:0] n, output logic [7:0] y);
  always_comb begin
    y = '0;
    for (int i = int'(n); i > 0; i--) y[i] = 1'b1;
  end
endmodule
