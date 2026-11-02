// j is known when the loop starts; a write under a condition that is not a constant must make
// it unknown, also for the later branches.
module loop_branch (input logic c, input logic [3:0] a, output logic [3:0] y);
  always_comb begin
    int j;
    y = '0;
    j = 0;
    for (int i = 0; i < 2; i++) begin
      if (c) j = 3; else y[i] = a[j];
    end
  end
endmodule
