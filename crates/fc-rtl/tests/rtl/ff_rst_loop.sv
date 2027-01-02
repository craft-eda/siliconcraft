// A loop in the reset branch and in the clocked branch (loops are mapped by the loop rules).
module ff_rst_loop (
    input  logic       clk,
    input  logic       rst_n,
    input  logic [3:0] d,
    output logic [7:0] q
);
  always_ff @(posedge clk or negedge rst_n) begin
    if (!rst_n) begin
      for (int i = 0; i < 2; i++) q[i*4+:4] <= 4'(i + 3);
    end else begin
      for (int i = 0; i < 2; i++) q[i*4+:4] <= d + 4'(i);
    end
  end
endmodule
