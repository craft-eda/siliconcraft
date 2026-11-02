// The same with a condition that may be x.
module subprog_nested_ret_x (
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
  logic ab;
  assign ab = a ? b : 1'bx;
  assign y = f(a, ab, x);
endmodule
