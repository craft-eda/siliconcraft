// A static subroutine variable with an initialiser.
module init_static (input logic [3:0] a, output logic [3:0] y);
  function logic [3:0] f(input logic [3:0] x);
    static logic [3:0] t = 4'd1;
    return x + t;
  endfunction
  always_comb y = f(a);
endmodule
