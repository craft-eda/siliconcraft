// A streaming concatenation as an operand of another one (11.4.14.1), with the example of the
// standard (`{<<2{{<<{4'b1101}}}}` is 4'b1110) and variables.
module stream_nested (
    input  logic [3:0]  x,
    input  logic [7:0]  y,
    input  logic [3:0]  z,
    output logic [3:0]  std,
    output logic [3:0]  var2,
    output logic [11:0] cat
);
  assign std  = {<<2{{<<{4'b1101}}}};
  assign var2 = {<<2{{<<{x}}}};
  assign cat  = {<<4{{<<{y}}, {>>{z}}}};
endmodule
