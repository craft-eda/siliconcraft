// A reset port that is also data: two registers without a reset that load it are equal, and
// neither is a constant, although the reset is low in the reset phase.
module seq_sweep_reset_data (
    input  logic       clk,
    input  logic       rst_n,
    input  logic [3:0] d,
    output logic [3:0] q,
    output logic       p1,
    output logic       p2
);
  always_ff @(posedge clk or negedge rst_n) begin
    if (!rst_n) q <= 4'd0;
    else q <= d & {4{rst_n}};
  end
  always_ff @(posedge clk) begin
    p1 <= rst_n;
    p2 <= rst_n;
  end
endmodule
