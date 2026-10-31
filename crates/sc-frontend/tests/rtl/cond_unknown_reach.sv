// Which unknown constants reach a condition that is not a constant. A constant subexpression is
// judged by its own value: a known select of an unknown parameter, `===` and a conjunction that
// a known 0 decides are known; the right side of `==?` and `!=?` and the set of `inside` hold
// wildcards. An unknown part of `==`, a select of an unknown bit and a value with an unknown
// bit and no known 1 bit as an operand of `&&` reach the condition and are warned.
module cond_unknown_reach #(
    parameter logic       Cfg = 1'bx,
    parameter logic [3:0] Pat = 4'b1x0x
) (
    input  logic       en,
    input  logic [3:0] a,
    input  logic [3:0] b,
    output logic [3:0] y_weq,
    output logic [3:0] y_wne,
    output logic [3:0] y_in,
    output logic [3:0] y_eq,
    output logic [3:0] y_hi,
    output logic [3:0] y_lo,
    output logic [3:0] y_case,
    output logic [3:0] y_zero,
    output logic [3:0] y_true,
    output logic [3:0] y_land,
    output logic [3:0] y_or,
    output logic [3:0] y_ne,
    output logic [3:0] y_not,
    output logic [3:0] y_nand,
    output logic [3:0] y_split,
    output logic [3:0] y_opq,
    output logic [3:0] y_opmix,
    output logic [3:0] y_dead
);
  always_comb begin
    if (en && (a ==? Pat)) y_weq = a;
    else y_weq = b;
  end

  always_comb begin
    if (en && (a !=? Pat)) y_wne = a;
    else y_wne = b;
  end

  always_comb begin
    if (en && (a inside {Pat})) y_in = a;
    else y_in = b;
  end

  always_comb begin
    if (en && (a == Pat)) y_eq = a;
    else y_eq = b;
  end

  always_comb begin
    if (en && Pat[3]) y_hi = a;
    else y_hi = b;
  end

  always_comb begin
    if (en && Pat[0]) y_lo = a;
    else y_lo = b;
  end

  always_comb begin
    if (en && (Cfg === 1'bx)) y_case = a;
    else y_case = b;
  end

  always_comb begin
    if (en && (1'b0 && Cfg)) y_zero = a;
    else y_zero = b;
  end

  always_comb begin
    if (en && Pat) y_true = a;
    else y_true = b;
  end

  always_comb begin
    if (Cfg &&& en) y_land = a;
    else y_land = b;
  end

  // Three-valued: `en || x` is true where en is 1; `a != Pat` is true where a known bit of
  // Pat differs from a; `!(a == Pat)` is the same.
  always_comb begin
    if (en || (a == Pat)) y_or = a;
    else y_or = b;
  end

  always_comb begin
    if (en && (a != Pat)) y_ne = a;
    else y_ne = b;
  end

  always_comb begin
    if (en && !(a == Pat)) y_not = a;
    else y_not = b;
  end

  // `!(en && x)` is true where en is 0; `(en && x) || (!en && x)` is never a known 1.
  always_comb begin
    if (!(en && Cfg)) y_nand = a;
    else y_nand = b;
  end

  always_comb begin
    if ((en && Cfg) || (!en && Cfg)) y_split = a;
    else y_split = b;
  end

  // `<` against x bits is not three-valued: the unknown bits are don't-cares, and the whole
  // condition is lowered once as it is, also next to a part that is three-valued.
  always_comb begin
    if (en && (a < Pat)) y_opq = a;
    else y_opq = b;
  end

  always_comb begin
    if ((en && Cfg) || (a < Pat)) y_opmix = a;
    else y_opmix = b;
  end

  // The part `a != Pat` is three-valued but `a < Pat` is not: no op of the first is built.
  always_comb begin
    if ((a != Pat) || (a < Pat)) y_dead = a;
    else y_dead = b;
  end
endmodule
