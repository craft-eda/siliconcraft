// A function that writes a variable of the module has a side effect.
module subprog_modvar (
    input  logic [3:0] a,
    output logic [3:0] y
);
  logic [3:0] m;
  function automatic logic [3:0] f(input logic [3:0] x);
    m = x;
    return x;
  endfunction
  always_comb y = f(a);
endmodule
