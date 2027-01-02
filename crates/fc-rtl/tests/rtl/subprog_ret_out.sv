// The same with a four-state output, and a function with returns at two depths.
module subprog_ret_out (
    input  logic       e,
    input  logic       a,
    input  logic       b,
    input  logic [3:0] v,
    output logic [3:0] y,
    output logic [3:0] z
);
  task automatic t(input logic p, output logic [3:0] o);
    o = 4'b0101;
    if (p) return;
    o = 4'b0111;
  endtask
  function automatic logic [3:0] f(input logic p, input logic q, input logic [3:0] w);
    if (p) return 4'd1;
    if (q) return 4'd2;
    return w;
  endfunction
  always_comb t(e, y);
  assign z = f(a, b, v);
endmodule
