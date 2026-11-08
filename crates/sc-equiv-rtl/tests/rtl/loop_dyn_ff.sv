// A clocked block with a break under a signal: the register holds the bits the loop does not
// reach.
module loop_dyn_ff (input logic clk, input logic [3:0] a, output logic [3:0] q);
  always_ff @(posedge clk) begin
    for (int i = 0; i < 4; i++) begin
      if (a[i]) break;
      q[i] <= ~q[i];
    end
  end
endmodule
