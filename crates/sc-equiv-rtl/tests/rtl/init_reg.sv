// The initialiser of a variable that becomes a register is ignored: a four-state register
// starts at a free value, a two-state register at 0 (IEEE 1800-2023 Table 6-7).
module init_reg (input logic clk, input logic [3:0] d, output logic [3:0] q, output bit [3:0] r);
  logic [3:0] a = 4'd5;
  bit [3:0] b = 4'd6;
  always_ff @(posedge clk) begin
    a <= d;
    b <= d;
  end
  assign q = a;
  assign r = b;
endmodule
