// Recursion ended by constants: 30 nested calls.
module subprog_depth (
    input  logic [7:0] a,
    output logic [7:0] y,
    output logic [7:0] z
);
  function automatic logic [7:0] sum(input int unsigned n, input logic [7:0] x);
    if (n == 0) return x;
    return sum(n - 1, x + 8'd1);
  endfunction
  assign y = sum(30, a);
  assign z = a;
endmodule
