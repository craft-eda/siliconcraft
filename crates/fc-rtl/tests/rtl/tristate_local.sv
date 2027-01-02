// The value of an assignment in a function names its local variable and its argument.
module tristate_local (
    input  logic [3:0] a,
    output logic [3:0] y
);
  function automatic logic [3:0] f(input logic [3:0] x);
    logic [3:0] t;
    t = x;
    return t;
  endfunction
  assign y = f(a);
endmodule
