// A named event in the event list is not a level-sensitive signal: the block runs when the
// event is triggered, which hardware has no meaning for.
module level_named_event (
  input  bit [3:0] a,
  output logic [3:0] y
);
  event ev;
  always @(ev) y = a;
endmodule
