// A clocked concurrent assertion with `disable iff` and an implication, as the PULP FPU writes it.
module init_assert_prop (input logic clk, input logic rst_n, input logic a, input logic b, output logic z);
  assert_ab: assert property (@(posedge clk) disable iff (!rst_n) (a && b) |-> z)
    else $error("a without z");
  assign z = a | b;
endmodule
