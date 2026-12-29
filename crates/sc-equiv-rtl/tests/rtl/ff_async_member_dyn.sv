// The reset is a bit that a run-time index chooses: the edge also comes when the index changes.
module ff_async_member_dyn (
    input  logic       clk,
    input  logic [3:0] rst_n,
    input  logic [1:0] i,
    input  logic [3:0] d,
    output logic [3:0] q
);
  always_ff @(posedge clk or negedge rst_n[i]) begin
    if (!rst_n[i]) q <= 4'h0;
    else q <= d;
  end
endmodule
