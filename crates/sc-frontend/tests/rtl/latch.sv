// Latches: a level-sensitive enable and a latch with a reset.
module latch (
    input  logic       en,
    input  logic       clr,
    input  logic [3:0] d,
    output logic [3:0] q,
    output logic [3:0] q_clr
);
  always_latch begin
    if (en) q = d;
  end

  always_latch begin
    if (clr) q_clr = 4'd0;
    else if (en) q_clr = d;
  end
endmodule
