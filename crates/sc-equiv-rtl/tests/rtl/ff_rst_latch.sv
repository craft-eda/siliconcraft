// Only a reset branch reads a variable that a combinational block assigns on some paths only.
module ff_rst_latch (
    input  logic       clk,
    input  logic       rst_n,
    input  logic       en,
    input  logic [3:0] d,
    output logic [3:0] q
);
  logic [3:0] start;
  always @* begin
    if (en) start = 4'h3;
  end
  always_ff @(posedge clk or negedge rst_n) begin
    if (!rst_n) q <= start;
    else q <= d;
  end
endmodule
