// Assertions are ignored, concurrent and immediate.
module init_assert (input logic clk, input logic a, output logic z);
  assert property (@(posedge clk) a |-> z);
  always_comb begin
    assert (a || !a);
    z = a;
  end
endmodule
