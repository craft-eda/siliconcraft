// A return in a nested block that goes on only partly: exact when the conditions are defined.
module subprog_nested_ret (
    input  logic       a,
    input  logic       b,
    input  logic [3:0] x,
    output logic [3:0] y
);
  function automatic logic [3:0] f(input logic p, input logic q, input logic [3:0] v);
    if (p) begin
      if (q) return 4'd1;
    end
    return v;
  endfunction
  assign y = f(a, b, x);
endmodule
