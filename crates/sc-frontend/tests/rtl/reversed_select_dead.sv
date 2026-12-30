// With `W = 0` the select `x[W-1:0]` is against the direction of `x`, in branches that are never
// evaluated: slang raises no error there.
module reversed_select_dead #(
    parameter int W = 0
) (
    input  logic [3:0] x,
    input  logic [3:0] a,
    output logic [3:0] y,
    output logic [3:0] z,
    output logic [3:0] p
);
  assign y = W > 0 ? x[W-1:0] : 0;
  assign z = W > 0 ? x[W-1:0] : a;
  always_comb begin
    p = a;
    if (W > 0) p = x[W-1:0];
  end
endmodule
