// A clock gate whose latch output passes through a combinational block with a nonblocking
// assignment (IEEE 1800-2023 10.4.2).
module comb_nb (
  input  logic       clk,
  input  logic       en,
  input  logic [3:0] d,
  output logic [3:0] q
);
  logic held, clk_en, gclk;
  always @(clk or en) begin
    if (!clk) held <= en;
  end
  always @(held) begin
    clk_en <= held;
  end
  assign gclk = clk && clk_en;
  always @(posedge gclk) q <= d;
endmodule
