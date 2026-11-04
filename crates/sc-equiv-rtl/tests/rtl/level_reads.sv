// Which reads of a level-sensitive block the event list has to name (IEEE 1364.1-2002 5.1).
module level_reads (
  input  bit [3:0] a, b, k,
  output logic [3:0] y1, y2, y3, y4, y5,
  output logic [1:0] c1, c0
);
  integer i;
  logic [3:0] t;
  function automatic logic [3:0] f();
    return b;
  endfunction
  // No note: the block assigns i and t before it reads them.
  always @(a) for (i = 0; i < 4; i = i + 1) y1[i] = a[i];
  always @(a or b) begin t = a ^ b; y2 = t; end
  // Note for k: a signal in a case label.
  always @(a) case (a) k: y3 = 4'd1; default: y3 = 4'd0; endcase
  // Note for b: read in the body of a called function.
  always @(a) y4 = a & f();
  // No note: $bits(b) reads no value, and a concatenation is a target.
  always @(a) begin y5 = a + 4'($bits(b)); {c1, c0} = a[3:2]; end
endmodule
