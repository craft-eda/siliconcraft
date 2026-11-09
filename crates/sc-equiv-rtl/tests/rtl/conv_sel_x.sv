// A two-state variable that holds an x from a conversion is not defined: `if`, `case` and `?:`
// on it merge (x where the branches differ, defined where they agree), a no-match of `unique`
// is x for a two-state variable, and a function whose two-state selector may be x takes the
// statements after its `case` into each arm.
module conv_sel_x (
  input  bit [1:0] s,
  output bit [3:0] y_if, y_case, y_cond, y_agree, y_fn, y_uniq
);
  logic [1:0] xs;
  assign xs = {s[1], 1'bx};
  bit sel;
  assign sel = xs[0];

  always_comb begin
    if (sel) y_if = 4'b1010;
    else y_if = 4'b1110;
  end

  always_comb begin
    case (sel)
      1'b1: y_case = 4'b0110;
      default: y_case = 4'b0101;
    endcase
  end

  assign y_cond = sel ? 4'd9 : 4'd8;
  assign y_agree = sel ? 4'd5 : 4'd5;

  function automatic bit [3:0] pick(bit c);
    case (c)
      1'b1: return 4'd3;
      default: ;
    endcase
    return 4'd7;
  endfunction
  assign y_fn = pick(sel);

  // No item matches for s = 2 or 3: every assigned bit is x, also of a two-state variable.
  always_comb begin
    unique case (s)
      2'b00: y_uniq = 4'd1;
      2'b01: y_uniq = 4'd2;
    endcase
  end
endmodule
