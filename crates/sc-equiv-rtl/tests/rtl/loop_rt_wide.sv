// The bound of the loop is a signal of 32 bits: nothing in the condition ends it early.
module loop_rt_wide (input logic [31:0] n, output logic [7:0] y);
  always_comb begin
    y = '0;
    for (int unsigned i = 0; i < n; i++) y[i[2:0]] = 1'b1;
  end
endmodule
