// Only a reset branch reads a variable whose initial value is not a constant.
module ff_rst_init (
    input  logic       clk,
    input  logic       rst_n,
    input  logic [3:0] d,
    output logic [3:0] q
);
  logic [3:0] start = d;
  always_ff @(posedge clk or negedge rst_n) begin
    if (!rst_n) q <= start;
    else q <= d;
  end
endmodule
