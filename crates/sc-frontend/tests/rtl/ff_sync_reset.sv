// Flip-flops with a synchronous reset, a counter and a nonblocking pipeline.
module ff_sync_reset (
    input  logic       clk,
    input  logic       rst,
    input  logic [7:0] d,
    output logic [7:0] q,
    output logic [3:0] count,
    output logic [7:0] stage2
);
  logic [7:0] stage1;

  always_ff @(posedge clk) begin
    if (rst) begin
      q <= 8'd0;
      count <= 4'd0;
    end else begin
      q <= d;
      count <= count + 4'd1;
    end
  end

  always @(posedge clk) begin
    stage1 <= d;
    stage2 <= stage1;
  end
endmodule
