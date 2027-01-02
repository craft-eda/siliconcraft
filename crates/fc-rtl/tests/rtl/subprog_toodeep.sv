// Recursion ended by constants, but deeper than the mapping follows.
module subprog_toodeep (
    input  logic [7:0] a,
    output logic [7:0] y
);
  function automatic logic [7:0] sum(input int unsigned n, input logic [7:0] x);
    if (n == 0) return x;
    return sum(n - 1, x + 8'd1);
  endfunction
  assign y = sum(40, a);
endmodule
