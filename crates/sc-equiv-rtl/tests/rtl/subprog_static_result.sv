// The result of a static function that a path does not assign keeps its previous value.
module subprog_static_result (
    input  logic       c,
    input  logic [3:0] a,
    output logic [3:0] y
);
  function logic [3:0] g(input logic e, input logic [3:0] v);
    if (e) g = v;
  endfunction
  assign y = g(c, a);
endmodule
