// The reset value depends on a signal: `RTL0206`. The asynchronous reset of a Word IR register
// has a constant value.
module ff_reset_if_signal (
    input  logic       clk,
    input  logic       rst_n,
    input  logic       mode,
    input  logic [7:0] d,
    output logic [7:0] q
);
  always_ff @(posedge clk or negedge rst_n) begin
    if (!rst_n) begin
      if (mode) q <= 8'h11;
      else q <= 8'h22;
    end else begin
      q <= d;
    end
  end
endmodule
