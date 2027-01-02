// A latch that holds on some paths of its transparent branch only: more than one latch condition.
module ff_latch_partial (
    input  logic       clk_i,
    input  logic       c,
    input  logic [3:0] d,
    output logic [3:0] q
);
  always_latch begin
    if (!clk_i) begin
      if (c) q = d;
    end
  end
endmodule
