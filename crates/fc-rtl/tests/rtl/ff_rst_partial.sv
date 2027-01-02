// The reset branch assigns the register on some paths only: no constant value.
module ff_rst_partial (
    input  logic       clk,
    input  logic       rst_n,
    input  logic       mode,
    input  logic [3:0] d,
    output logic [3:0] q
);
  always_ff @(posedge clk or negedge rst_n) begin
    if (!rst_n) begin
      if (mode) q <= 4'h5;
    end else begin
      q <= d;
    end
  end
endmodule
