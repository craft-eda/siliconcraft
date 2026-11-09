// A case or an if on a selector that may be x, assigning a two-state variable: the branches merge
// as for any x selector, and the merged value is stored as a two-state value, where an x bit
// stays (the don't care rule; 6.11.2 reads 0). The bits the branches agree on are kept.
module two_state_select_x (
  input  bit [1:0] s,
  input  logic [1:0] t,
  output bit [3:0] y_case, y_if, y_def, y_fn
);
  typedef enum logic [1:0] {A, B, C, D} e_t;
  logic [1:0] xs;
  e_t xe;
  assign xs = {s[1], 1'bx};
  assign xe = e_t'({s[1], 1'bx});

  // s[1] = 0 merges 1010 and 1110 (bit 2 differs), s[1] = 1 merges 0111 and 1111 (bit 3 differs).
  always_comb begin
    case (xs)
      2'b00: y_case = 4'b1010;
      2'b01: y_case = 4'b1110;
      2'b10: y_case = 4'b0111;
      default: y_case = 4'b1111;
    endcase
  end

  // An x condition merges 1010 and 1110.
  always_comb begin
    if (xs[0]) y_if = 4'b1010;
    else y_if = 4'b1110;
  end

  // A defined selector reads the item.
  always_comb begin
    case (t)
      2'b00: y_def = 4'd3;
      2'b01: y_def = 4'd5;
      2'b10: y_def = 4'd9;
      default: y_def = 4'd12;
    endcase
  end

  // The shape of fpnew_pkg::int_width: a function with a unique case on an enum.
  function automatic int unsigned width_of(e_t f);
    unique case (f)
      A: return 12;
      B: return 14;
      C: return 3;
      D: return 7;
      default: return 1;
    endcase
  endfunction
  assign y_fn = 4'(width_of(xe));
endmodule
