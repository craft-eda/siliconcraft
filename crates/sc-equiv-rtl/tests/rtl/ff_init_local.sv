// A block-local variable with an initial value in front of the reset `if`.
module ff_init_local (
    input  logic       clk,
    input  logic       rst_n,
    input  logic [3:0] d,
    output logic [3:0] q
);
  always_ff @(posedge clk or negedge rst_n) begin
    logic [3:0] t = 4'd3;
    if (!rst_n) q <= 4'd0;
    else q <= d + t;
  end
endmodule
