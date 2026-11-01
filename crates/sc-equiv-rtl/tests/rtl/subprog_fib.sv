// A recursion that stays under the depth cap but inlines millions of bodies.
module subprog_fib (
    output logic [31:0] y
);
  function automatic int unsigned fib(input int unsigned n);
    if (n < 2) return n;
    return fib(n - 1) + fib(n - 2);
  endfunction
  assign y = fib(30);
endmodule
