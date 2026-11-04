// An always block with a level-sensitive event list (no edge) is combinational. The first list
// names every signal the body reads; the second leaves out b.
module level_event (
  input  bit [3:0] a, b,
  output logic [3:0] y, z
);
  always @(a or b) y = a & b;
  always @(a) z = a | b;
endmodule
