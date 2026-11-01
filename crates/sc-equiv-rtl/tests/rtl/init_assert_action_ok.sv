// The action blocks of an assertion hold only ignored system tasks.
module init_assert_action_ok (input logic a, input logic b, output logic y);
  always_comb begin
    assert (a == b) $display("ok"); else $error("bad");
    y = a;
  end
endmodule
