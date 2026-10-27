// Two calls of one static function: the first writes the result on every path, the second
// does not, so the second is RTL0258.
module static_two_calls (
    input  logic a,
    input  logic b,
    input  logic c,
    output logic y1,
    output logic y2
);
  function logic f(input logic e, input logic d);
    if (e) f = d;
  endfunction

  assign y1 = f(1'b1, a);
  assign y2 = f(b, c);
endmodule
