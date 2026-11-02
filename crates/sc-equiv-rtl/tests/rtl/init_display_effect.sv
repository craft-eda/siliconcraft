// The argument of an ignored task has a side effect.
module init_display_effect (input logic clk, input logic [3:0] d, output logic [3:0] q);
  logic [3:0] cnt;
  always_ff @(posedge clk) begin
    $display("%d", cnt++);
    q <= d;
  end
endmodule
