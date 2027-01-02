// A labeled concurrent assertion at module level (IEEE 1800-2023 16.5): slang writes a
// sequential block named by the label around the assertion. It is ignored like one without a
// label.
module init_assert_label (input logic clk, input logic a, output logic z);
  a_implies_z: assert property (@(posedge clk) a |-> z)
    else $error("a without z");
  assign z = a;
endmodule
