// A function and a task without `automatic` are static (IEEE 1800-2023 13.3.1, 13.4.2). Each
// call writes every static variable before it reads it, so a call lowers like an automatic one.
module static_subroutines (
    input  logic [3:0] x,
    output logic [3:0] y,
    output logic [3:0] z
);
  // The Verilog-2001 form: the result is assigned by name.
  function logic [3:0] f(input logic [3:0] a);
    f = ~a;
  endfunction

  task t(input logic [3:0] a, output logic [3:0] b);
    logic [3:0] s;
    s = a + 4'd1;
    b = s;
  endtask

  assign y = f(x);

  always_comb t(x, z);
endmodule
