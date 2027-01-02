// A static local with an initial value is set once, not at each call: the construct record
// `static`.
module static_init (
    input  logic [3:0] x,
    output logic [3:0] y
);
  function logic [3:0] g(input logic [3:0] a);
    static logic [3:0] s = 4'd3;
    g = a + s;
  endfunction

  assign y = g(x);
endmodule
