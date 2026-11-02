// The reset branch assigns `q` only where `en` is 1: `RTL0262`. Where `en` is 0 the process
// leaves `q` as it was.
module ff_reset_partial_signal (
    input  logic       clk,
    input  logic       rst_n,
    input  logic       en,
    input  logic [7:0] d,
    output logic [7:0] q
);
  always_ff @(posedge clk or negedge rst_n) begin
    if (!rst_n) begin
      if (en) q <= 8'h00;
    end else begin
      q <= d;
    end
  end
endmodule
