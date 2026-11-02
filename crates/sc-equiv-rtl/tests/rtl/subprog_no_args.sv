// A function without arguments (IEEE 1800-2023 13.4), called with an empty list: it reads a
// module variable.
module subprog_no_args (input logic [3:0] a, output logic [3:0] y);
  logic [3:0] m;
  assign m = a;
  function automatic logic [3:0] inv_m();
    return ~m;
  endfunction
  always_comb y = inv_m();
endmodule
