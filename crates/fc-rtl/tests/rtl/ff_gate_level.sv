// The same gate written with a level-sensitive event list: the list names the clock and the
// enable, so it is the latch of the clock gate, as with `always @*`.
module ff_gate_level (
    input  logic       clk_i,
    input  logic       en_i,
    input  logic [3:0] d,
    output logic [3:0] q
);
  logic en_latch;
  logic gclk;
  always @(clk_i or en_i) begin
    if (!clk_i) en_latch <= en_i;
  end
  assign gclk = clk_i & en_latch;
  always_ff @(posedge gclk) q <= d;
endmodule
