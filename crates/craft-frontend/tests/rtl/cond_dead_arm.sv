// A conditional operator whose condition is a constant takes one operand; the other is never
// selected. Its operand may read the net that the operator drives, as the tag flow of a
// pipeline written for all stages does for stage 0: that is no combinational loop, the arm is
// dead.
module cond_dead_leaf (
    input  logic d,
    output logic q
);
  assign q = ~d;
endmodule

module cond_dead_arm #(
    parameter int unsigned First = 0
) (
    input  logic [3:0] a,
    input  logic       b,
    output logic [3:0] y,
    output logic       z
);
  // The dead arm reads the net itself.
  logic [3:0] x;
  assign x = (First == 0) ? a : ~x;
  assign y = x;

  // The dead arm reads an output of the instance that reads the net.
  logic t, s;
  assign t = (First == 0) ? b : s;
  cond_dead_leaf u (
      .d(t),
      .q(s)
  );
  assign z = s;
endmodule
