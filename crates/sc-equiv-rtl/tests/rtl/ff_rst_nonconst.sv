// The reset branch assigns a value that is not a constant.
module ff_rst_nonconst (
    input  logic       clk,
    input  logic       rst_n,
    input  logic [3:0] r,
    input  logic [3:0] d,
    output logic [3:0] q
);
  always_ff @(posedge clk or negedge rst_n) begin
    if (!rst_n) q <= r;
    else q <= d;
  end
endmodule
