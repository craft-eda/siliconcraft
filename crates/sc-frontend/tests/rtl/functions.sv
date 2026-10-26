// Functions and tasks: arguments, return values, locals, an output argument, a call in a
// constant expression.
module functions (
    input  logic [7:0] a,
    input  logic [7:0] b,
    output logic [7:0] big,
    output logic [3:0] pop,
    output logic [7:0] swapped,
    output logic [7:0] tab_sel
);
  function automatic logic [7:0] max2(input logic [7:0] x, input logic [7:0] y);
    if (x > y) return x;
    return y;
  endfunction

  function automatic logic [3:0] popcount(input logic [7:0] x);
    logic [3:0] n;
    n = 4'd0;
    for (int i = 0; i < 8; i++) n = n + {3'd0, x[i]};
    return n;
  endfunction

  function automatic void split(input logic [7:0] x, output logic [3:0] hi, output logic [3:0] lo);
    hi = x[7:4];
    lo = x[3:0];
  endfunction

  function automatic int width_of(int n);
    return $clog2(n);
  endfunction
  localparam int WID = width_of(200);

  logic [3:0] h, l;
  always_comb begin
    split(a, h, l);
  end

  assign big = max2(a, b);
  assign pop = popcount(a);
  assign swapped = {l, h};
  assign tab_sel = WID[7:0];
endmodule
