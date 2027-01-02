// The arms of the reset branch assign different constants: the value depends on a signal.
module ff_rst_diff (
    input  logic       clk,
    input  logic       rst_n,
    input  logic       mode,
    input  logic [3:0] d,
    output logic [3:0] q
);
  always_ff @(posedge clk or negedge rst_n) begin
    if (!rst_n) begin
      if (mode) q <= 4'h5;
      else q <= 4'h6;
    end else begin
      q <= d;
    end
  end
endmodule
