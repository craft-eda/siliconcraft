// Selects against the declared direction in a branch that is never evaluated.
module expr_dead_select #(
    parameter int W = 0
) (
    input  logic [3:0] x,
    input  logic [3:0] a,
    input  logic [0:3] r,
    output logic [3:0] zero,
    output logic [3:0] live,
    output logic [4:0] sum,
    output logic [3:0] ascending
);
  assign zero = W > 0 ? x[W-1:0] : 0;
  assign live = W > 0 ? x[W-1:0] : a;
  assign sum = x + (W > 0 ? x[W-1:0] : a);
  assign ascending = W == 0 ? a : r[0:W-1];
endmodule
