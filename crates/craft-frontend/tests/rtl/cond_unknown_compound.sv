// Unknown parameters in conditions that are not a constant x: a compound condition reads the
// parameter and is warned (it is not folded); `&&&` joins its conditions, so a known 0 decides
// them and an x operand makes the condition false; an else-if generate condition that slang
// never evaluates (the first branch is taken) is not warned; a generate condition that is not
// a plain constant tree is warned too. A parameter that reaches a condition through a variable
// is not detected. The z and x bits of a parameter in a wildcard comparison or the set of an
// inside are wildcards and raise nothing.
module cond_unknown_compound #(
    parameter logic Cfg = 1'bx,
    parameter logic On = 1'b1,
    parameter logic Off = 1'b0,
    parameter logic [3:0] Pat = 4'b1z0x
) (
    input  logic       en,
    input  logic [3:0] a,
    input  logic [3:0] b,
    output logic [3:0] y_and,
    output logic [3:0] y_dec,
    output logic [3:0] y_land,
    output logic [3:0] y_var,
    output logic [3:0] y_elif,
    output logic [3:0] y_elif2,
    output logic [3:0] y_inside,
    output logic [3:0] y_wild
);
  always_comb begin
    if (en && Cfg) y_and = a;
    else y_and = b;
  end

  always_comb begin
    if (1'b0 &&& Cfg) y_dec = a;
    else y_dec = b;
  end

  always_comb begin
    if (Cfg &&& 1'b1) y_land = a;
    else y_land = b;
  end

  logic t;
  always_comb begin
    t = Cfg;
    if (t) y_var = a;
    else y_var = b;
  end

  if (On) begin : g_on
    assign y_elif = a;
  end else if (Cfg) begin : g_cfg
    assign y_elif = b;
  end else begin : g_off
    assign y_elif = ~a;
  end

  if (Off) begin : g_off2
    assign y_elif2 = a;
  end else if (Cfg) begin : g_cfg2
    assign y_elif2 = b;
  end else begin : g_else2
    assign y_elif2 = ~a;
  end

  always_comb begin
    if (en && (a ==? Pat) && (a inside {Pat})) y_wild = a;
    else y_wild = b;
  end

  if (Cfg inside {1'b1}) begin : g_in
    assign y_inside = a;
  end else begin : g_out
    assign y_inside = b;
  end
endmodule
