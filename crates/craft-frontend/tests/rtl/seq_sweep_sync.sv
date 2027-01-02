// Two registers with the same synchronous reset and the same data: the register correspondence
// merges them, and neither has an asynchronous reset.
module seq_sweep_sync (
    input  logic       clk,
    input  logic       rst,
    input  logic [3:0] d,
    output logic [3:0] a,
    output logic [3:0] b
);
  always_ff @(posedge clk) begin
    if (rst) begin
      a <= 4'd0;
      b <= 4'd0;
    end else begin
      a <= d;
      b <= d;
    end
  end
endmodule
