// A 4-bit register with an enable and an asynchronous active-low reset, for clock gating.
module cg_async (
    input  logic       clk,
    input  logic       rst_n,
    input  logic       en,
    input  logic [3:0] d,
    output logic [3:0] q
);
  always_ff @(posedge clk or negedge rst_n) begin
    if (!rst_n) q <= 4'd0;
    else if (en) q <= d;
  end
endmodule
