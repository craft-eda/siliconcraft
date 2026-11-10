// A two-state variable that holds an x from a conversion selects a merge: x where the branches
// differ, defined where they agree.
module dc_merge (
  input  bit e,
  input  bit [1:0] s,
  output bit [3:0] y_if, y_case, y_cond, y_agree
);
  logic [1:0] xs;
  assign xs = {s[1], e ? 1'bx : s[0]};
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
endmodule
