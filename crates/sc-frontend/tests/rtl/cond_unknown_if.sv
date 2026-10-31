// A procedural if and a generate if whose condition is a parameter set to 1'bx. IEEE 1800-2023
// 12.4 and 27.5: the condition is false and the else branch is taken. Each condition raises a
// warning. A condition with a known 1 bit among x bits is true and raises nothing.
module cond_unknown_if #(
    parameter logic Cfg = 1'bx,
    parameter logic [3:0] Mix = 4'b1x0x
) (
    input  logic [3:0] a,
    input  logic [3:0] b,
    output logic [3:0] y_proc,
    output logic [3:0] y_gen,
    output logic [3:0] y_mix,
    output logic [3:0] y_dec
);
  always_comb begin
    if (Cfg) y_proc = a;
    else y_proc = b;
  end

  if (Cfg) begin : g_then
    assign y_gen = a;
  end else begin : g_else
    assign y_gen = b;
  end

  always_comb begin
    if (Mix) y_mix = a;
    else y_mix = b;
  end

  // A known 0 decides the conjunction, whatever the unknown bits of Mix: the else branch.
  always_comb begin
    if (Mix &&& 1'b0) y_dec = a;
    else y_dec = b;
  end
endmodule
