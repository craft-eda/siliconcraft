// A delay on a continuous assignment: the timing control is of a kind the mapping refuses, its
// parent is not.
module read_delay (
  output wire a
);
  assign #(1, 2, 3) a = 1'b1;
endmodule
