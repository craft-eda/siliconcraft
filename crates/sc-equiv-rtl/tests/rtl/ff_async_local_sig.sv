// A reset value that reads a local which holds a signal is no constant.
module ff_async_local_sig (
  input  logic       clk,
  input  logic       rst_n,
  input  logic [3:0] d,
  output logic [3:0] q
);
  always_ff @(posedge clk or negedge rst_n) begin
    automatic logic [3:0] t = d;
    if (!rst_n) q <= t;
    else q <= t + 4'd1;
  end
endmodule
