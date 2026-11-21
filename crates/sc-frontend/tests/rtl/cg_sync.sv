// A 4-bit register with an enable and a synchronous reset that wins over the enable.
module cg_sync (
    input  logic       clk,
    input  logic       rst,
    input  logic       en,
    input  logic [3:0] d,
    output logic [3:0] q
);
  always_ff @(posedge clk) begin
    if (rst) q <= 4'd0;
    else if (en) q <= d;
  end
endmodule
