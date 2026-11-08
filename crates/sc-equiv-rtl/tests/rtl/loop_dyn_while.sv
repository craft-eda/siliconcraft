// A while loop whose control variable is written after a break under a condition that is not a
// constant: the bound is the one of the path where no break ran.
module loop_dyn_while (input logic [3:0] a, output logic [2:0] k);
  always_comb begin
    logic [2:0] i;
    i = 3'd0;
    while (i < 3'd4) begin
      if (a[i]) break;
      i = i + 3'd1;
    end
    k = i;
  end
endmodule
