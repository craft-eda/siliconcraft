// The active-high asynchronous reset with a signal-dependent path: `RTL0262`.
module ff_reset_high_partial (
    input  logic       clk,
    input  logic       rst,
    input  logic       en,
    input  logic [3:0] d,
    output logic [3:0] q
);
  always_ff @(posedge clk or posedge rst) begin
    if (rst) begin
      if (en) q <= 4'd0;
    end else begin
      q <= d;
    end
  end
endmodule
