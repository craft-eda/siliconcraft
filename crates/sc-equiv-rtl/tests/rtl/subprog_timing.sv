// A task that waits for an event is not an inlinable subroutine.
module subprog_timing (
    input  logic       clk,
    input  logic [3:0] a,
    output logic [3:0] y
);
  task automatic wait_clk(input logic [3:0] v, output logic [3:0] o);
    @(posedge clk);
    o = v;
  endtask
  always @(posedge clk) wait_clk(a, y);
endmodule
