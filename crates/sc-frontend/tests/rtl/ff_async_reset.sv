// Flip-flops with an asynchronous active-low reset, an enable and two clock edges.
module ff_async_reset (
    input  logic       clk,
    input  logic       rst_n,
    input  logic       en,
    input  logic [7:0] d,
    output logic [7:0] q,
    output logic [7:0] q_neg
);
  always_ff @(posedge clk or negedge rst_n) begin
    if (!rst_n) q <= 8'd0;
    else if (en) q <= d;
  end

  always_ff @(negedge clk, posedge en) begin
    if (en) q_neg <= 8'hff;
    else q_neg <= d;
  end
endmodule
