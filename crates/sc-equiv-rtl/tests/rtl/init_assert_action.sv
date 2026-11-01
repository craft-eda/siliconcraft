// The else branch of an assertion assigns: ignoring it would leave the target undriven.
module init_assert_action (input logic a, input logic b, output logic err);
  always_comb begin
    err = 1'b0;
    assert (a == b) else err = 1'b1;
  end
endmodule
