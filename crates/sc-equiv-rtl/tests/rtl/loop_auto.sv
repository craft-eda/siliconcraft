// An automatic variable of a loop body starts fresh in each iteration (IEEE 1800-2023 6.21).
module loop_auto (input logic [3:0] a, output logic [3:0] y);
  always_comb begin
    y = '0;
    for (int i = 0; i < 4; i++) begin
      automatic int t;
      if (i == 1) y[0] = t[0];
      t = a[i];
    end
  end
endmodule
