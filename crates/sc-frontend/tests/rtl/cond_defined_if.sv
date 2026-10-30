// A defined condition raises no unknown-condition warning, in a procedure or a generate if.
module cond_defined_if #(
    parameter logic Cfg = 1'b1
) (
    input  logic [3:0] a,
    input  logic [3:0] b,
    output logic [3:0] y_proc,
    output logic [3:0] y_gen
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
endmodule
