module loop_dyn_break (input logic [3:0] a, output logic [3:0] y);
  always_comb begin
    y = '0;
    for (int i = 0; i < 4; i++) begin
      if (a[i]) break;
      y[i] = 1'b1;
    end
  end
endmodule
