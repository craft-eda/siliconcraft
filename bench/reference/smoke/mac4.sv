// Smoke design of the reference script (`bench/reference/synth.ys`): a 4 by 4 multiplier that accumulates into
// a 12 bit register with an asynchronous reset. It has an arithmetic cone and flops, so
// every pass of the reference script has work.
module mac4 (
    input  logic        clk,
    input  logic        rst_n,
    input  logic [3:0]  a,
    input  logic [3:0]  b,
    output logic [11:0] acc
);
  always_ff @(posedge clk or negedge rst_n) begin
    if (!rst_n) acc <= 12'd0;
    else acc <= acc + 12'(a * b);
  end
endmodule
