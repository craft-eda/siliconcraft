// Functions are inlined per call site: input arguments are copies, the result is a variable.
module subprog_func (
    input  logic [3:0] a,
    input  logic [3:0] b,
    output logic [3:0] y,
    output logic [3:0] z,
    output logic [3:0] w
);
  function automatic logic [3:0] add1(input logic [3:0] x);
    logic [3:0] t;
    t = x + 4'd1;
    return t;
  endfunction

  function automatic logic [3:0] pick(input logic [3:0] p, input logic [3:0] q);
    if (p > q) return p;
    return q;
  endfunction

  assign y = add1(a);
  assign z = add1(add1(b));
  assign w = pick(a, b);
endmodule
