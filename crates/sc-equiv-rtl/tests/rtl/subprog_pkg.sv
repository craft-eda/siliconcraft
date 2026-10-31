// Package functions: loops, a constant bounded recursion, $clog2 of an argument that is a
// constant at the call, early returns under a condition.
package subprog_pkg_p;
  localparam int unsigned W = 4;

  function automatic int unsigned lg(input int unsigned v);
    return $clog2(v);
  endfunction

  function automatic logic [3:0] rev(input logic [3:0] a);
    logic [3:0] o;
    for (int i = 0; i < 4; i++) o[i] = a[3-i];
    return o;
  endfunction

  function automatic logic [3:0] first_set(input logic [7:0] v);
    for (int i = 0; i < 8; i++) if (v[i]) return 4'(i);
    return 4'd15;
  endfunction

  function automatic int unsigned fact(input int unsigned n);
    if (n <= 1) return 1;
    return n * fact(n - 1);
  endfunction

  function automatic logic [3:0] sel(input logic c, input logic [3:0] a, input logic [3:0] b);
    if (c) return a;
    else return b;
  endfunction
endpackage

module subprog_pkg (
    input  logic [7:0] v,
    input  logic [3:0] a,
    input  logic [3:0] b,
    input  logic       c,
    output logic [3:0] r,
    output logic [3:0] f,
    output logic [3:0] l,
    output logic [7:0] k,
    output logic [3:0] s
);
  import subprog_pkg_p::*;
  assign r = rev(a);
  assign f = first_set(v);
  assign l = 4'(lg(5));
  assign k = 8'(subprog_pkg_p::fact(4));
  assign s = sel(c, a, b);
endmodule
