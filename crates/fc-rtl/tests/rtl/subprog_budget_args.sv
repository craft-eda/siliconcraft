// Two argument calls that are each under the inlining budget, together over it.
module subprog_budget_args (
    output logic [31:0] y
);
  function automatic int unsigned fib(input int unsigned n);
    if (n < 2) return n;
    return fib(n - 1) + fib(n - 2);
  endfunction
  function automatic int unsigned add2(input int unsigned a, input int unsigned b);
    return a + b;
  endfunction
  assign y = add2(fib(22), fib(22));
endmodule
