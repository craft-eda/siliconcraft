// An automatic subroutine variable with an initialiser is no static initialiser.
module init_auto (input logic [3:0] a, output logic [3:0] y);
  function automatic logic [3:0] f(input logic [3:0] x);
    logic [3:0] t = 4'd1;
    return x + t;
  endfunction
  always_comb y = f(a);
endmodule
