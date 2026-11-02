// A task with an output argument called from a clocked block: the copy-out is a blocking write
// to a temporary of the block.
module subprog_ff_task (
    input  logic       clk,
    input  logic       rst,
    input  logic [3:0] x,
    output logic [3:0] q
);
  task automatic dbl(input logic [3:0] a, output logic [3:0] o);
    o = a + a;
  endtask
  always_ff @(posedge clk) begin
    logic [3:0] t;
    dbl(x, t);
    if (rst) q <= 4'd0;
    else q <= t;
  end
endmodule
