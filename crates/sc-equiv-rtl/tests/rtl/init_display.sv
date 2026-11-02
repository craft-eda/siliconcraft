// System task calls in mapped code are ignored.
module init_display (input logic clk, input logic [3:0] d, output logic [3:0] q, output logic [3:0] y);
  always_ff @(posedge clk) begin
    $display("q=%d", d);
    q <= d;
  end
  always_comb begin
    $display("y=%d", d);
    y = d;
  end
endmodule
