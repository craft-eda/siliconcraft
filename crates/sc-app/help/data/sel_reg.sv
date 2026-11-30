// Help example of `lower` stage: a select between two bitwise functions, into a register with an
// enable and an asynchronous reset. It has no arithmetic, so it lowers as it is.
module sel_reg (
    input  logic       clk,
    input  logic       rst_n,
    input  logic       en,
    input  logic       sel,
    input  logic [3:0] a,
    input  logic [3:0] b,
    output logic [3:0] q
);
  always_ff @(posedge clk or negedge rst_n) begin
    if (!rst_n) q <= 4'd0;
    else if (en) q <= sel ? (a & b) : (a ^ b);
  end
endmodule
