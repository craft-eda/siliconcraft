// Hierarchical names in constructs that the frontend ignores or does not read as logic: an
// assertion, an `initial` and a `final` procedure and the arguments of a system task. None of
// them is an error.
module hier_ref_ignored (
    input  logic clk,
    input  logic d,
    output logic y
);
  hier_ref_ignored_leaf u (.clk(clk), .d(d), .o(y));
  assert property (@(posedge clk) u.q |-> y);
  always_comb begin
    assert (u.q || !u.q);
  end
  initial begin
    $display("q=%b", u.q);
  end
  final $display("q=%b", u.q);
  always @(posedge clk) $display("q=%b", u.q);
endmodule
