// A latch transparent while its enable is high: not the clock gate form.
module ff_latch_other (
    input  logic       en,
    input  logic [3:0] d,
    output logic [3:0] q
);
  always_latch begin
    if (en) q = d;
  end
endmodule
